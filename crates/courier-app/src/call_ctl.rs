//! Call control shared by the IPC bridge and notification buttons: wires the
//! shell's audio pipelines to the core's call engine.

use courier_ipc::{CallInfo, CallPhase, ErrorCode, Event, IpcError};
use gtk::{gio, prelude::*};
use std::rc::Rc;

use crate::{bridge, call_audio, shell::Shell};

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

pub async fn start(shell: &Rc<Shell>, chat: String) -> Result<CallInfo, IpcError> {
    let core = core(shell)?;
    let (input, output) = shell.audio_devices();
    let (mic, speaker, io) = channels();
    call_audio::start(mic, speaker, input.as_deref(), output.as_deref()).map_err(audio_err)?;
    match core.call_start(chat, io).await {
        Ok(info) => Ok(info),
        Err(e) => {
            call_audio::stop();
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
    core.call_accept(io).await.map_err(|e| {
        call_audio::stop();
        core_err(e)
    })
}

pub async fn decline(shell: &Rc<Shell>) -> Result<(), IpcError> {
    call_audio::stop_ring();
    shell.app.withdraw_notification(NOTIFICATION);
    core(shell)?.call_decline().await.map_err(core_err)
}

pub async fn hangup(shell: &Rc<Shell>) -> Result<(), IpcError> {
    core(shell)?.call_hangup().await.map_err(core_err)
}

/// React to the core's call state: sounds, notification, audio, sleep inhibit.
pub fn changed(shell: &Shell, call: Option<CallInfo>) {
    let phase = call.as_ref().map(|c| c.phase);
    let (_, output) = shell.audio_devices();
    match phase {
        Some(CallPhase::Ringing) => {
            call_audio::ring(true, output.as_deref());
            if let Some(c) = &call {
                let n = gio::Notification::new(&c.name);
                n.set_body(Some("Incoming voice call"));
                n.set_icon(&gio::ThemedIcon::new(crate::APP_ID));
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
    bridge::emit(&shell.web, Event::CallChanged { call });
}
