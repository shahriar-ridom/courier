//! Rust side of the IPC bridge.
//!
//! Inbound: the page posts a JSON string to the `courier` script message
//! handler; we decode it into the closed `Request` enum, validate, dispatch
//! and reply with a JSON string. Outbound: events are passed as an *argument*
//! to a fixed function body, so their content is never parsed as script.

use courier_ipc::{
    AppInfo, ErrorCode, Event, EventEnvelope, IpcError, PROTOCOL_VERSION, Request, Response,
    ResponseEnvelope, decode_request,
};
use gtk::{gio, glib, prelude::*};
use std::rc::Rc;
use webkit::{javascriptcore, prelude::*};

use courier_core::CoreError;

use crate::{scheme, shell::Shell};

pub const HANDLER: &str = "courier";

pub fn install(shell: &Rc<Shell>, manager: &webkit::UserContentManager) {
    if !manager.register_script_message_handler_with_reply(HANDLER, None) {
        tracing::error!("could not register IPC handler; the UI will be inert");
        return;
    }
    let weak = Rc::downgrade(shell);
    manager.connect_script_message_with_reply_received(Some(HANDLER), move |_, value, reply| {
        let Some(shell) = weak.upgrade() else {
            return false;
        };
        let Some(ctx) = value.context() else {
            reply.return_error_message("no JavaScript context");
            return true;
        };
        match handle(&shell, value) {
            Step::Done(envelope) => send(&ctx, reply, &envelope),
            // Core requests answer later; the page's promise stays pending until then.
            Step::Core(id, request) => {
                let reply = reply.clone();
                glib::spawn_future_local(async move {
                    let envelope = match core_dispatch(&shell, request).await {
                        Ok(response) => ResponseEnvelope::ok(id, response),
                        Err(e) => ResponseEnvelope::err(id, e),
                    };
                    send(&ctx, &reply, &envelope);
                });
            }
        }
        true
    });
}

enum Step {
    Done(Box<ResponseEnvelope>),
    Core(u32, Request),
}

fn send(
    ctx: &javascriptcore::Context,
    reply: &webkit::ScriptMessageReply,
    envelope: &ResponseEnvelope,
) {
    let json = serde_json::to_string(envelope).unwrap_or_else(|e| {
        tracing::error!(error = %e, "reply serialization failed");
        format!(r#"{{"v":{PROTOCOL_VERSION},"id":{},"error":{{"code":"internal","message":"reply failed"}}}}"#, envelope.id)
    });
    reply.return_value(&javascriptcore::Value::new_string(ctx, Some(&json)));
}

fn handle(shell: &Shell, value: &javascriptcore::Value) -> Step {
    Step::Done(match check(shell, value) {
        Ok((id, request)) if request.is_async() => return Step::Core(id, request),
        Ok((id, request)) => Box::new(match dispatch(shell, request) {
            Ok(response) => ResponseEnvelope::ok(id, response),
            Err(e) => ResponseEnvelope::err(id, e),
        }),
        Err(envelope) => envelope,
    })
}

fn check(
    shell: &Shell,
    value: &javascriptcore::Value,
) -> Result<(u32, Request), Box<ResponseEnvelope>> {
    // Navigation is locked to our scheme, but check anyway: the handler must
    // never serve a page we did not ship.
    let on_app_page = shell.web.uri().is_some_and(|u| u.starts_with(scheme::HOME));
    if !on_app_page {
        tracing::warn!("IPC message from a foreign page rejected");
        return Err(Box::new(ResponseEnvelope::err(
            0,
            IpcError::new(ErrorCode::Forbidden, "not the Courier interface"),
        )));
    }
    if !value.is_string() {
        return Err(Box::new(ResponseEnvelope::err(
            0,
            IpcError::new(ErrorCode::Malformed, "message must be a JSON string"),
        )));
    }
    match decode_request(&value.to_str()) {
        Ok((id, request)) => {
            tracing::debug!(id, method = request.method(), "ipc request");
            Ok((id, request))
        }
        Err((id, e)) => {
            tracing::debug!(code = ?e.code, "ipc request rejected");
            Err(Box::new(ResponseEnvelope::err(id.unwrap_or(0), e)))
        }
    }
}

fn core_error(e: CoreError) -> IpcError {
    let code = match e {
        CoreError::NotReady(_) => ErrorCode::NotReady,
        CoreError::Invalid(_) => ErrorCode::InvalidArgument,
        CoreError::Failed(_) => ErrorCode::Failed,
        CoreError::Internal(ref m) => {
            tracing::error!(error = %m, "core request failed");
            return IpcError::new(ErrorCode::Internal, "Something went wrong in Courier.");
        }
    };
    IpcError::new(code, e.to_string())
}

/// Requests served by the messaging core, answered asynchronously.
async fn core_dispatch(shell: &Rc<Shell>, request: Request) -> Result<Response, IpcError> {
    // Updates work without the core: a fix for it may be what is waiting.
    match request {
        Request::UpdateGet => return Ok(Response::Update(shell.updater.info())),
        Request::UpdateCheck => {
            crate::update::check(shell, true).await;
            return Ok(Response::Update(shell.updater.info()));
        }
        Request::UpdateInstall => return crate::update::install(shell).map(|()| Response::Done),
        Request::UpdateRestart => return crate::update::restart(shell).map(|()| Response::Done),
        _ => {}
    }
    let Some(core) = shell.core() else {
        return Err(IpcError::new(
            ErrorCode::NotReady,
            "The messaging core is not running.",
        ));
    };
    let done = |r: Result<(), CoreError>| r.map(|()| Response::Done).map_err(core_error);
    match request {
        Request::SessionGet => core
            .session()
            .await
            .map(Response::Session)
            .map_err(core_error),
        Request::SessionCreatePassphrase { passphrase } => {
            done(core.create_passphrase(passphrase).await)
        }
        Request::SessionUnlock { passphrase } => done(core.unlock(passphrase).await),
        Request::SessionUseEphemeral => done(core.use_ephemeral().await),
        Request::SessionPairWithPhone { phone } => done(core.pair_with_phone(phone).await),
        Request::SessionRetry => done(core.retry().await),
        Request::SessionLogout => done(core.logout().await),
        Request::SessionReset => done(core.reset().await),
        Request::ChatsList => core.chats().await.map(Response::Chats).map_err(core_error),
        Request::ChatsMarkRead { chat } => {
            shell.withdraw_notification(&chat);
            done(core.mark_read(chat).await)
        }
        Request::MessagesList {
            chat,
            before,
            limit,
        } => core
            .messages(chat, before, limit)
            .await
            .map(Response::Messages)
            .map_err(core_error),
        Request::MessagesSendText {
            chat,
            text,
            reply_to,
        } => core
            .send_text(chat, text, reply_to)
            .await
            .map(|m| Response::Message(Box::new(m)))
            .map_err(core_error),
        Request::MessagesReact { chat, id, emoji } => done(core.react(chat, id, emoji).await),
        Request::MessagesEdit { chat, id, text } => done(core.edit(chat, id, text).await),
        Request::MessagesDelete {
            chat,
            id,
            for_everyone,
        } => done(core.delete(chat, id, for_everyone).await),
        Request::MessagesForward { chat, id, to } => done(core.forward(chat, id, to).await),
        Request::ChatsSetTyping { chat, composing } => {
            core.set_typing(chat, composing);
            Ok(Response::Done)
        }
        Request::ChatsUpdate(patch) => done(core.update_chat(patch).await),
        Request::SearchMessages { query, limit } => core
            .search(query, limit)
            .await
            .map(Response::Search)
            .map_err(core_error),
        Request::ContactsList => core
            .contacts()
            .await
            .map(Response::Contacts)
            .map_err(core_error),
        Request::MediaDownload { chat, id } => core
            .media_file(chat, id)
            .await
            .map(|_| Response::Done)
            .map_err(core_error),
        Request::MediaSave { chat, id } => {
            let file = core.media_file(chat, id).await.map_err(core_error)?;
            match crate::attach::save(shell, file).await {
                Ok(true) => {
                    shell.notice("Saved.");
                    Ok(Response::Done)
                }
                Ok(false) => Ok(Response::Done),
                Err(e) => Err(IpcError::new(ErrorCode::Failed, e)),
            }
        }
        Request::MediaOpen { chat, id } => {
            let file = core.media_file(chat, id).await.map_err(core_error)?;
            crate::attach::open(shell, file)
                .await
                .map(|()| Response::Done)
                .map_err(|e| IpcError::new(ErrorCode::Failed, e))
        }
        Request::MediaPick => Ok(Response::Picked(crate::attach::pick(shell).await)),
        Request::MediaPaste => Ok(Response::Picked(
            crate::attach::paste(&shell.web.clipboard()).await,
        )),
        Request::MediaDiscard { tokens } => {
            tokens.iter().for_each(|t| crate::media::forget(t));
            Ok(Response::Done)
        }
        Request::MediaSend {
            chat,
            token,
            caption,
            as_document,
        } => {
            let Some(picked) = crate::media::picked(&token) else {
                return Err(IpcError::new(
                    ErrorCode::InvalidArgument,
                    "That file is no longer selected.",
                ));
            };
            let req = crate::attach::send_request(chat, picked, caption, as_document).await;
            let sent = core.send_media(req).await.map_err(core_error)?;
            crate::media::forget(&token);
            Ok(Response::Message(Box::new(sent)))
        }
        Request::MediaCacheInfo => core
            .cache_info()
            .await
            .map(Response::Cache)
            .map_err(core_error),
        Request::MediaClearCache => done(core.clear_cache().await),
        Request::VoiceStart { chat } => {
            let dir = glib::user_runtime_dir().join(crate::APP_DIR);
            crate::voice::start(shell, chat, dir)
                .map(|()| Response::Done)
                .map_err(|e| IpcError::new(ErrorCode::Failed, e))
        }
        Request::CallGet => core.call().await.map(Response::Call).map_err(core_error),
        Request::CallStart { chat, video } => crate::call_ctl::start(shell, chat, video)
            .await
            .map(|info| Response::Call(Some(info))),
        Request::CallVideo { source } => crate::call_ctl::set_video(shell, source)
            .await
            .map(|()| Response::Done),
        Request::CallVideoAnswer { accept } => crate::call_ctl::video_answer(shell, accept)
            .await
            .map(|()| Response::Done),
        Request::CallAccept => crate::call_ctl::accept(shell)
            .await
            .map(|()| Response::Done),
        Request::CallDecline => crate::call_ctl::decline(shell)
            .await
            .map(|()| Response::Done),
        Request::CallHangup => crate::call_ctl::hangup(shell)
            .await
            .map(|()| Response::Done),
        Request::CallMute { muted } => {
            core.call_mute(muted);
            Ok(Response::Done)
        }
        Request::CallsList { limit } => core
            .calls(limit)
            .await
            .map(Response::Calls)
            .map_err(core_error),
        Request::AudioDevices => {
            let (input, output) = shell.audio_devices();
            Ok(Response::Devices(crate::call_audio::devices(input, output)))
        }
        Request::AudioSelect { input, output } => {
            shell.select_audio(input, output);
            let (input, output) = shell.audio_devices();
            Ok(Response::Devices(crate::call_audio::devices(input, output)))
        }
        Request::VoiceStop { cancel } => crate::voice::stop(shell, cancel)
            .await
            .map(|()| Response::Done)
            .map_err(|e| IpcError::new(ErrorCode::Failed, e)),
        Request::AppInfo
        | Request::SettingsGet
        | Request::SettingsUpdate(_)
        | Request::LinkOpen { .. }
        | Request::UpdateGet
        | Request::UpdateCheck
        | Request::UpdateInstall
        | Request::UpdateRestart => Err(IpcError::new(ErrorCode::Internal, "misrouted request")),
    }
}

/// Requests answered on the spot by the shell.
fn dispatch(shell: &Shell, request: Request) -> Result<Response, IpcError> {
    match request {
        Request::AppInfo => Ok(Response::AppInfo(app_info())),
        Request::SettingsGet => {
            // The page asks this first, with its listeners in place. Events
            // sent when the load finishes can come before its script runs.
            shell.sync_theme();
            shell.sync_focus();
            Ok(Response::Settings(shell.settings()))
        }
        Request::SettingsUpdate(patch) => Ok(Response::Settings(shell.update_settings(&patch))),
        Request::LinkOpen { url } => {
            crate::desktop::open_external(&url, Some(shell.window.upcast_ref()));
            Ok(Response::Done)
        }
        _ => Err(IpcError::new(ErrorCode::Internal, "misrouted request")),
    }
}

fn app_info() -> AppInfo {
    AppInfo {
        version: crate::update::VERSION.into(),
        gtk: format!(
            "{}.{}.{}",
            gtk::major_version(),
            gtk::minor_version(),
            gtk::micro_version()
        ),
        adwaita: format!(
            "{}.{}.{}",
            adw::major_version(),
            adw::minor_version(),
            adw::micro_version()
        ),
        webkit: format!(
            "{}.{}.{}",
            webkit::functions::major_version(),
            webkit::functions::minor_version(),
            webkit::functions::micro_version()
        ),
        protocol: PROTOCOL_VERSION,
    }
}

/// Push an event to the page. Dropped silently if no page is loaded yet;
/// the page pulls current state on boot.
pub fn emit(web: &webkit::WebView, event: Event) {
    let json = match serde_json::to_string(&EventEnvelope::from(event)) {
        Ok(json) => json,
        Err(e) => {
            tracing::error!(error = %e, "event serialization failed");
            return;
        }
    };
    let args = glib::VariantDict::new(None);
    args.insert("e", json);
    web.call_async_javascript_function(
        "window.__courier && window.__courier.emit(e);",
        Some(&args.end()),
        None,
        None,
        gio::Cancellable::NONE,
        |result| {
            if let Err(e) = result {
                tracing::debug!(error = %e, "event not delivered");
            }
        },
    );
}
