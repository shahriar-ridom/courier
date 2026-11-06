//! Voice notes: record Opus in Ogg from the default microphone through
//! GStreamer (PipeWire when available), then hand the file to the core.
//! TD-005 keeps all audio capture in Rust; the page only shows the controls.

use courier_ipc::{Event, MessageKind};
use gst::prelude::*;
use gtk::glib;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use crate::{bridge, shell::Shell};

/// WhatsApp accepts long notes, but a forgotten recording should not run for hours.
const MAX_SECS: u64 = 15 * 60;

struct Recorder {
    pipeline: gst::Pipeline,
    path: PathBuf,
    chat: String,
    started: Instant,
    _watch: gst::bus::BusWatchGuard,
    ticker: glib::SourceId,
}

thread_local! {
    static RECORDER: RefCell<Option<Recorder>> = const { RefCell::new(None) };
}

fn emit(shell: &Shell, recording: bool, seconds: u32, level: f32) {
    bridge::emit(
        &shell.web,
        Event::VoiceState {
            recording,
            seconds,
            level,
        },
    );
}

pub fn is_recording() -> bool {
    RECORDER.with(|r| r.borrow().is_some())
}

/// Start recording for `chat`. Fails if GStreamer or a microphone is missing.
pub fn start(shell: &Rc<Shell>, chat: String, dir: PathBuf) -> Result<(), String> {
    if is_recording() {
        return Err("A voice note is already recording.".into());
    }
    gst::init().map_err(|e| format!("Audio is unavailable: {e}"))?;
    courier_core::paths::ensure_private_dir(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("voice-{}.ogg", glib::random_int()));
    let source = if gst::ElementFactory::find("pipewiresrc").is_some() {
        "pipewiresrc"
    } else {
        "autoaudiosrc"
    };
    // Mono 48 kHz Opus at voice bitrate, like the phone records.
    let description = format!(
        "{source} ! audioconvert ! audioresample ! audio/x-raw,rate=48000,channels=1 \
         ! level interval=100000000 post-messages=true \
         ! opusenc bitrate=32000 audio-type=voice ! oggmux ! filesink name=sink"
    );
    let pipeline = gst::parse::launch(&description)
        .map_err(|e| format!("Couldn't set up recording: {e}"))?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "Couldn't set up recording.".to_owned())?;
    let sink = pipeline
        .by_name("sink")
        .ok_or_else(|| "Couldn't set up recording.".to_owned())?;
    sink.set_property("location", path.to_string_lossy().as_ref());

    let level = Rc::new(Cell::new(0.0f32));
    let bus = pipeline
        .bus()
        .ok_or_else(|| "Couldn't set up recording.".to_owned())?;
    let weak: Weak<Shell> = Rc::downgrade(shell);
    let level_in = level.clone();
    let watch = bus
        .add_watch_local(move |_, message| {
            match message.view() {
                gst::MessageView::Element(e) => {
                    // RMS in dB per channel; map -60..0 dB onto 0..1 for the meter.
                    if let Some(s) = e.structure()
                        && s.name() == "level"
                        && let Ok(rms) = s.get::<glib::ValueArray>("rms")
                        && let Some(db) = rms.first().and_then(|v| v.get::<f64>().ok())
                    {
                        level_in.set(((db + 60.0) / 60.0).clamp(0.0, 1.0) as f32);
                    }
                }
                gst::MessageView::Error(err) => {
                    tracing::warn!(error = %err.error(), "voice recording failed");
                    if let Some(shell) = weak.upgrade() {
                        cancel_now();
                        emit(&shell, false, 0, 0.0);
                        shell.notice("Recording stopped: no microphone was available.");
                    }
                }
                _ => {}
            }
            glib::ControlFlow::Continue
        })
        .map_err(|e| format!("Couldn't set up recording: {e}"))?;

    pipeline
        .set_state(gst::State::Playing)
        .map_err(|_| "No microphone could be opened.".to_owned())?;

    let started = Instant::now();
    let weak: Weak<Shell> = Rc::downgrade(shell);
    let level_tick = level.clone();
    let ticker = glib::timeout_add_local(Duration::from_millis(200), move || {
        let Some(shell) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let secs = started.elapsed().as_secs();
        if secs >= MAX_SECS {
            let shell = shell.clone();
            glib::spawn_future_local(async move {
                let _ = stop(&shell, false).await;
            });
            return glib::ControlFlow::Break;
        }
        emit(&shell, true, secs as u32, level_tick.get());
        glib::ControlFlow::Continue
    });

    RECORDER.with(|r| {
        *r.borrow_mut() = Some(Recorder {
            pipeline,
            path,
            chat,
            started,
            _watch: watch,
            ticker,
        })
    });
    emit(shell, true, 0, 0.0);
    Ok(())
}

/// Drop the recording without sending it.
fn cancel_now() {
    if let Some(rec) = RECORDER.with(|r| r.borrow_mut().take()) {
        rec.ticker.remove();
        let (pipeline, path) = (rec.pipeline, rec.path);
        // NULL waits for streaming threads; never on the GTK thread.
        std::thread::spawn(move || {
            let _ = pipeline.set_state(gst::State::Null);
            let _ = std::fs::remove_file(path);
        });
    }
}

/// Stop recording; unless `cancel`, send the note to the chat it was started in.
pub async fn stop(shell: &Rc<Shell>, cancel: bool) -> Result<(), String> {
    let Some(rec) = RECORDER.with(|r| r.borrow_mut().take()) else {
        return Ok(());
    };
    rec.ticker.remove();
    let secs = rec.started.elapsed().as_secs_f64();
    // End of stream lets oggmux write its final page, so the file is complete.
    rec.pipeline.send_event(gst::event::Eos::new());
    let bus = rec.pipeline.bus();
    drop(rec._watch);
    let finished = gio_wait_eos(bus).await;
    // After EOS the file is complete; the NULL transition can finish elsewhere.
    let pipeline = rec.pipeline.clone();
    std::thread::spawn(move || {
        let _ = pipeline.set_state(gst::State::Null);
    });
    emit(shell, false, 0, 0.0);
    if cancel || !finished || secs < 1.0 {
        let _ = std::fs::remove_file(&rec.path);
        return if cancel || secs < 1.0 {
            Ok(())
        } else {
            Err("The recording couldn't be finished.".into())
        };
    }
    let Some(core) = shell.core() else {
        let _ = std::fs::remove_file(&rec.path);
        return Err("The messaging core is not running.".into());
    };
    let req = courier_core::SendMedia {
        chat: rec.chat.clone(),
        path: rec.path.clone(),
        file_name: "voice-note.ogg".into(),
        mime: "audio/ogg; codecs=opus".into(),
        kind: MessageKind::Audio,
        caption: None,
        thumb: None,
        width: None,
        height: None,
        duration: Some(secs.round() as u32),
        voice: true,
    };
    let result = core.send_media(req).await;
    let _ = std::fs::remove_file(&rec.path);
    result.map(|_| ()).map_err(|e| e.to_string())
}

/// Wait (without blocking the main loop) for end of stream or an error.
async fn gio_wait_eos(bus: Option<gst::Bus>) -> bool {
    let Some(bus) = bus else { return false };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(msg) = bus.pop_filtered(&[gst::MessageType::Eos, gst::MessageType::Error]) {
            return matches!(msg.view(), gst::MessageView::Eos(_));
        }
        if Instant::now() >= deadline {
            return false;
        }
        glib::timeout_future(Duration::from_millis(30)).await;
    }
}
