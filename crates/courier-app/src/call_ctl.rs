//! Call control shared by the IPC bridge and notification buttons: wires the
//! shell's audio and video pipelines to the core's call engine.

use courier_core::VideoIo;
use courier_ipc::{CallInfo, CallPhase, ErrorCode, Event, IpcError, VideoSource};
use gtk::{gio, prelude::*};
use std::{cell::RefCell, rc::Rc};

use crate::{
    bridge, call_audio,
    call_video::{self, Local},
    screencast,
    shell::Shell,
};

thread_local! {
    /// The call as the core last described it, to repeat to the page when
    /// only the picture's liveness changed.
    static LAST: RefCell<Option<CallInfo>> = const { RefCell::new(None) };
    /// The portal session behind a screen share.
    static CAST: RefCell<Option<screencast::Session>> = const { RefCell::new(None) };
    /// Video pipelines are up and the core is still being told. A call
    /// update from before that must not take them down again.
    static OPENING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

const NOTIFICATION: &str = "call";

fn core_err(e: courier_core::CoreError) -> IpcError {
    let code = match e {
        courier_core::CoreError::NotReady(_) => ErrorCode::NotReady,
        courier_core::CoreError::Invalid(_) => ErrorCode::InvalidArgument,
        _ => ErrorCode::Failed,
    };
    IpcError::new(code, e.to_string())
}

fn audio_err(e: String) -> IpcError {
    IpcError::new(ErrorCode::Failed, e)
}

/// Fresh PCM channels: the shell keeps one end of each, the core the other.
fn channels() -> (
    async_channel::Sender<Vec<i16>>,
    async_channel::Receiver<Vec<i16>>,
    courier_core::AudioIo,
) {
    // About three seconds of audio either way; beyond that frames are dropped.
    let (mic_tx, mic_rx) = async_channel::bounded(50);
    let (spk_tx, spk_rx) = async_channel::bounded(50);
    (
        mic_tx,
        spk_rx,
        courier_core::AudioIo {
            mic: mic_rx,
            speaker: spk_tx,
        },
    )
}

fn core(shell: &Shell) -> Result<courier_core::Core, IpcError> {
    shell
        .core()
        .ok_or_else(|| IpcError::new(ErrorCode::NotReady, "The messaging core is not running."))
}

// ---- Video ----------------------------------------------------------------------

/// Send the page the call again, with the picture's real state: the other
/// side counts as visible when its frames arrive, whatever was signalled.
fn publish(web: &webkit::WebView) {
    let call = LAST.with(|l| l.borrow().clone()).map(|mut c| {
        c.remote_video = c.video && call_video::remote_live();
        c
    });
    bridge::emit(web, Event::CallChanged { call });
}

/// End the screen share's portal session. Not at once: the capture pipeline
/// still reading its stream stops on a worker thread, and closing the
/// session under it made PipeWire report "target not found" (live test,
/// 2026-11-12).
fn end_cast() {
    if let Some(session) = CAST.with(|c| c.borrow_mut().take()) {
        gtk::glib::timeout_add_seconds_local_once(2, move || session.close());
    }
}

/// The camera when there is one; otherwise watch only.
fn default_local() -> (Local, VideoSource) {
    match call_video::camera() {
        Some(camera) => (Local::Camera(camera), VideoSource::Camera),
        None => (Local::Blank, VideoSource::Off),
    }
}

/// Turn the page's choice into a source. `Ok(None)`: the user closed the
/// screen picker.
async fn resolve(source: VideoSource) -> Result<Option<Local>, IpcError> {
    match source {
        VideoSource::Off => Ok(Some(Local::Blank)),
        VideoSource::Camera => call_video::camera()
            .map(|c| Some(Local::Camera(c)))
            .ok_or_else(|| IpcError::new(ErrorCode::Failed, "No camera was found.")),
        VideoSource::Screen => {
            let Some(cast) = screencast::pick().await.map_err(audio_err)? else {
                tracing::info!("screen picker closed without a choice");
                return Ok(None);
            };
            let (session, fd, node) = cast.into_parts();
            tracing::info!(node, "screen chosen");
            end_cast();
            CAST.with(|c| *c.borrow_mut() = Some(session));
            Ok(Some(Local::Screen { fd, node }))
        }
    }
}

/// Start the video pipelines and hand back the core's ends of them.
fn open_video(shell: &Rc<Shell>, local: Local, source: VideoSource) -> Result<VideoIo, IpcError> {
    let web = shell.web.clone();
    let weak = Rc::downgrade(shell);
    let io = call_video::start(
        &shell.stage,
        local,
        move |live| {
            tracing::info!(live, "the other side's picture");
            publish(&web);
        },
        // The screen share was ended from the desktop, or the camera went
        // away: carry on without a picture of ours.
        move || {
            let Some(shell) = weak.upgrade() else { return };
            gtk::glib::spawn_future_local(async move {
                if let Err(e) = set_video(&shell, VideoSource::Off).await {
                    tracing::debug!(error = %e.message, "could not drop the lost video source");
                }
            });
        },
    )
    .map_err(audio_err)?;
    // The other side lost part of the picture: send a keyframe now. The
    // task ends with the call, when the core drops its end.
    let (keyframe, wanted) = async_channel::bounded::<()>(1);
    gtk::glib::spawn_future_local(async move {
        while wanted.recv().await.is_ok() {
            call_video::request_keyframe();
        }
    });
    Ok(VideoIo {
        source: io.source,
        sink: io.sink,
        local: source,
        keyframe,
    })
}

fn close_video(shell: &Shell) {
    call_video::stop(&shell.stage);
    end_cast();
}

/// Choose what this side sends. On a voice call this asks the other side to
/// switch to video.
pub async fn set_video(shell: &Rc<Shell>, source: VideoSource) -> Result<(), IpcError> {
    tracing::info!(?source, "video source requested");
    let result = set_video_inner(shell, source).await;
    if let Err(e) = &result {
        tracing::warn!(?source, error = %e.message, "video source not changed");
    }
    result
}

async fn set_video_inner(shell: &Rc<Shell>, source: VideoSource) -> Result<(), IpcError> {
    #[cfg(debug_assertions)]
    if selftest::running() {
        return selftest::set_video(shell, source).await;
    }
    let core = core(shell)?;
    let call = core
        .call()
        .await
        .map_err(core_err)?
        .ok_or_else(|| IpcError::new(ErrorCode::InvalidArgument, "There is no call."))?;
    if call.video && call_video::active() {
        let Some(local) = resolve(source).await? else {
            return Ok(());
        };
        call_video::set_local(&shell.stage, local).map_err(audio_err)?;
        if source != VideoSource::Screen {
            end_cast();
        }
        return core
            .call_video_source(source, call_video::remote_live())
            .await
            .map_err(core_err);
    }
    if source == VideoSource::Off {
        return Ok(());
    }
    let Some(local) = resolve(source).await? else {
        return Ok(());
    };
    let io = open_video(shell, local, source)?;
    OPENING.set(true);
    let asked = core.call_video_start(io).await;
    OPENING.set(false);
    asked.map_err(|e| {
        close_video(shell);
        core_err(e)
    })
}

/// Answer the other side's request to switch to video.
pub async fn video_answer(shell: &Rc<Shell>, accept: bool) -> Result<(), IpcError> {
    let core = core(shell)?;
    if !accept {
        return core.call_video_answer(None).await.map_err(core_err);
    }
    let (local, source) = default_local();
    let io = open_video(shell, local, source)?;
    OPENING.set(true);
    let answered = core.call_video_answer(Some(io)).await;
    OPENING.set(false);
    answered.map_err(|e| {
        close_video(shell);
        core_err(e)
    })
}

// ---- Calls ----------------------------------------------------------------------

pub async fn start(shell: &Rc<Shell>, chat: String, video: bool) -> Result<CallInfo, IpcError> {
    let core = core(shell)?;
    let (input, output) = shell.audio_devices();
    let (mic, speaker, io) = channels();
    call_audio::start(mic, speaker, input.as_deref(), output.as_deref()).map_err(audio_err)?;
    let video = if video {
        let (local, source) = default_local();
        match open_video(shell, local, source) {
            Ok(io) => Some(io),
            Err(e) => {
                call_audio::stop();
                return Err(e);
            }
        }
    } else {
        None
    };
    match core.call_start(chat, io, video).await {
        Ok(info) => Ok(info),
        Err(e) => {
            call_audio::stop();
            close_video(shell);
            Err(core_err(e))
        }
    }
}

pub async fn accept(shell: &Rc<Shell>) -> Result<(), IpcError> {
    let core = core(shell)?;
    call_audio::stop_ring();
    shell.app.withdraw_notification(NOTIFICATION);
    let (input, output) = shell.audio_devices();
    let (mic, speaker, io) = channels();
    call_audio::start(mic, speaker, input.as_deref(), output.as_deref()).map_err(audio_err)?;
    // A video offer is answered with video; if the pipelines cannot start,
    // as a voice call rather than not at all.
    let offered = core.call().await.ok().flatten().is_some_and(|c| c.video);
    let video = if offered {
        let (local, source) = default_local();
        open_video(shell, local, source)
            .inspect_err(|e| tracing::warn!(error = %e.message, "answering without video"))
            .ok()
    } else {
        None
    };
    core.call_accept(io, video).await.map_err(|e| {
        call_audio::stop();
        close_video(shell);
        core_err(e)
    })
}

pub async fn decline(shell: &Rc<Shell>) -> Result<(), IpcError> {
    call_audio::stop_ring();
    shell.app.withdraw_notification(NOTIFICATION);
    core(shell)?.call_decline().await.map_err(core_err)
}

pub async fn hangup(shell: &Rc<Shell>) -> Result<(), IpcError> {
    #[cfg(debug_assertions)]
    if selftest::running() {
        selftest::stop(shell);
        return Ok(());
    }
    core(shell)?.call_hangup().await.map_err(core_err)
}

/// React to the core's call state: sounds, notification, media, sleep inhibit.
pub fn changed(shell: &Shell, call: Option<CallInfo>) {
    #[cfg(debug_assertions)]
    if selftest::running() {
        return;
    }
    let phase = call.as_ref().map(|c| c.phase);
    let (_, output) = shell.audio_devices();
    match phase {
        Some(CallPhase::Ringing) => {
            call_audio::ring(true, output.as_deref());
            if let Some(c) = &call {
                let n = gio::Notification::new(&c.name);
                n.set_body(Some(if c.video {
                    "Incoming video call"
                } else {
                    "Incoming voice call"
                }));
                n.set_icon(&crate::desktop::notification_icon());
                n.set_priority(gio::NotificationPriority::Urgent);
                n.set_default_action("app.present");
                n.add_button("Decline", "app.call-decline");
                n.add_button("Answer", "app.call-accept");
                shell.app.send_notification(Some(NOTIFICATION), &n);
            }
            shell.inhibit_sleep(true);
        }
        Some(CallPhase::Calling) => {
            call_audio::ring(false, output.as_deref());
            shell.inhibit_sleep(true);
        }
        Some(CallPhase::Connecting | CallPhase::Active) => {
            call_audio::stop_ring();
            shell.app.withdraw_notification(NOTIFICATION);
        }
        Some(CallPhase::Ended) | None => {
            call_audio::stop_ring();
            call_audio::stop();
            shell.app.withdraw_notification(NOTIFICATION);
            shell.inhibit_sleep(false);
        }
    }
    // The video plane follows the call: gone when the call is, and when a
    // request to switch was refused or the other side went back to voice.
    let video = call
        .as_ref()
        .is_some_and(|c| c.video && c.phase != CallPhase::Ended);
    if !video && !OPENING.get() {
        close_video(shell);
    }
    shell.show_stage(video);
    LAST.with(|l| *l.borrow_mut() = call);
    publish(&shell.web);
}

/// A call with no one on the other end, for looking at the video path:
/// what this side sends comes straight back as the other side's picture.
/// Debug builds only, started with `COURIER_VIDEO_SELFTEST=1` (DEVELOPMENT.md).
#[cfg(debug_assertions)]
pub mod selftest {
    use super::*;
    use gtk::glib;

    thread_local! {
        static LOOP: RefCell<Option<glib::JoinHandle<()>>> = const { RefCell::new(None) };
    }

    pub fn running() -> bool {
        LOOP.with(|l| l.borrow().is_some())
    }

    pub fn start(shell: &Rc<Shell>) {
        // The same media steps as answering a call, in the same order.
        tracing::info!("selftest: ring");
        call_audio::ring(true, None);
        call_audio::stop_ring();
        let (mic, speaker, audio) = channels();
        tracing::info!("selftest: audio");
        if let Err(e) = call_audio::start(mic, speaker, None, None) {
            shell.notice(&e);
        }
        // Keep the core's ends open, as a call would.
        std::mem::forget(audio);
        tracing::info!("selftest: camera probe");
        let (local, source) = default_local();
        tracing::info!("selftest: video");
        let io = match open_video(shell, local, source) {
            Ok(io) => io,
            Err(e) => {
                shell.notice(&e.message);
                return;
            }
        };
        let turn = std::env::var("COURIER_SELFTEST_TURN")
            .ok()
            .and_then(|t| t.parse::<u8>().ok())
            .unwrap_or(0);
        let relay = glib::spawn_future_local(async move {
            while let Ok(unit) = io.source.recv().await {
                let mut frame = courier_core::VideoFrame::new(unit);
                // `COURIER_SELFTEST_TURN=1..3`: as a phone held sideways reports it.
                frame.orientation = turn;
                let _ = io.sink.try_send(frame);
            }
        });
        LOOP.with(|l| *l.borrow_mut() = Some(relay));
        let since = glib::DateTime::now_utc().map(|t| t.to_unix()).ok();
        LAST.with(|l| {
            *l.borrow_mut() = Some(CallInfo {
                id: "selftest".into(),
                peer: "0@s.whatsapp.net".into(),
                name: "Video self-test".into(),
                avatar: None,
                incoming: false,
                video: true,
                local_video: source,
                remote_video: false,
                video_request: false,
                video_pending: false,
                video_started_here: false,
                phase: CallPhase::Active,
                since,
                muted: false,
                end_reason: None,
            })
        });
        shell.show_stage(true);
        publish(&shell.web);
    }

    pub async fn set_video(shell: &Rc<Shell>, source: VideoSource) -> Result<(), IpcError> {
        let Some(local) = resolve(source).await? else {
            return Ok(());
        };
        call_video::set_local(&shell.stage, local).map_err(audio_err)?;
        if source != VideoSource::Screen {
            end_cast();
        }
        LAST.with(|l| {
            if let Some(c) = l.borrow_mut().as_mut() {
                c.local_video = source;
            }
        });
        publish(&shell.web);
        Ok(())
    }

    pub fn stop(shell: &Shell) {
        if let Some(relay) = LOOP.with(|l| l.borrow_mut().take()) {
            relay.abort();
        }
        close_video(shell);
        shell.show_stage(false);
        LAST.with(|l| *l.borrow_mut() = None);
        publish(&shell.web);
    }
}
