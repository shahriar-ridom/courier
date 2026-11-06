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
    Done(ResponseEnvelope),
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
        Ok((id, request)) if request.is_core() => return Step::Core(id, request),
        Ok((id, request)) => match dispatch(shell, request) {
            Ok(response) => ResponseEnvelope::ok(id, response),
            Err(e) => ResponseEnvelope::err(id, e),
        },
        Err(envelope) => *envelope,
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
async fn core_dispatch(shell: &Shell, request: Request) -> Result<Response, IpcError> {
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
        Request::ChatsMarkRead { chat } => done(core.mark_read(chat).await),
        Request::MessagesList {
            chat,
            before,
            limit,
        } => core
            .messages(chat, before, limit)
            .await
            .map(Response::Messages)
            .map_err(core_error),
        Request::MessagesSendText { chat, text } => core
            .send_text(chat, text)
            .await
            .map(Response::Message)
            .map_err(core_error),
        Request::AppInfo
        | Request::SettingsGet
        | Request::SettingsUpdate(_)
        | Request::LinkOpen { .. } => Err(IpcError::new(ErrorCode::Internal, "misrouted request")),
    }
}

/// Requests answered on the spot by the shell.
fn dispatch(shell: &Shell, request: Request) -> Result<Response, IpcError> {
    match request {
        Request::AppInfo => Ok(Response::AppInfo(app_info())),
        Request::SettingsGet => Ok(Response::Settings(shell.settings())),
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
        version: env!("CARGO_PKG_VERSION").into(),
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
