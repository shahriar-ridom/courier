//! Call audio through GStreamer and PipeWire (TD-005, TD-012).
//!
//! Capture: microphone → WebRTC echo canceller → 16 kHz mono S16 → 960-sample
//! frames into the core. Playout: frames from the core → speaker, passing the
//! echo probe so the canceller hears what we play. Ringtones use the
//! freedesktop sound theme.

use courier_ipc::{AudioDevice, AudioDevices};
use gst::prelude::*;
use gtk::glib;
use std::{
    cell::RefCell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

/// Samples per frame the call engine expects (60 ms at 16 kHz).
const FRAME: usize = 960;
const SOUNDS: &str = "/usr/share/sounds/freedesktop/stereo";

pub struct CallAudio {
    capture: gst::Pipeline,
    playout: gst::Pipeline,
    pump: glib::JoinHandle<()>,
    /// Owned here so the stats timer stops with the call.
    _stats: Arc<[AtomicU64; 4]>,
}

thread_local! {
    static ACTIVE: RefCell<Option<CallAudio>> = const { RefCell::new(None) };
    static RING: RefCell<Option<(gst::Element, Option<gst::bus::BusWatchGuard>)>> = const { RefCell::new(None) };
}

/// Take pipelines to NULL on a worker thread. A NULL transition waits for the
/// streaming threads, and the echo canceller and its probe lock each other
/// while they stop: doing it on the GTK thread froze the window (Phase 5 live
/// test, 2026-11-06). Order matters: the canceller (capture) goes first.
pub(crate) fn shut_down(pipelines: Vec<gst::Element>) {
    shut_down_then(pipelines, || {});
}

/// [`shut_down`], then `after` on the same worker thread: for resources a
/// pipeline uses until it has stopped.
pub(crate) fn shut_down_then(pipelines: Vec<gst::Element>, after: impl FnOnce() + Send + 'static) {
    if pipelines.is_empty() {
        after();
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("courier-media-stop".into())
        .spawn(move || {
            for p in pipelines {
                if p.set_state(gst::State::Null).is_err() {
                    tracing::warn!("a media pipeline did not stop cleanly");
                }
            }
            after();
        });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "could not stop media pipelines");
    }
}

fn has(element: &str) -> bool {
    gst::ElementFactory::find(element).is_some()
}

fn source(device: Option<&str>) -> String {
    match (has("pipewiresrc"), device) {
        (true, Some(d)) => format!("pipewiresrc target-object=\"{d}\""),
        (true, None) => "pipewiresrc".into(),
        _ => "autoaudiosrc".into(),
    }
}

/// Playout goes through the Pulse protocol (pipewire-pulse). A `pipewiresink`
/// that has no data yet blocks every `pipewiresrc` in the same process, so the
/// microphone delivered nothing (Phase 5 live test, 2026-11-06). Pulse sink
/// names are the PipeWire node names, so device choices carry over.
fn sink(device: Option<&str>) -> String {
    match (has("pulsesink"), device) {
        (true, Some(d)) => format!("pulsesink device=\"{d}\""),
        (true, None) => "pulsesink".into(),
        _ => "autoaudiosink".into(),
    }
}

/// Start capture and playout for a call. `input`/`output` are PipeWire node
/// names (validated by the IPC layer), `None` for the system default.
pub fn start(
    mic: async_channel::Sender<Vec<i16>>,
    speaker: async_channel::Receiver<Vec<i16>>,
    input: Option<&str>,
    output: Option<&str>,
) -> Result<(), String> {
    stop();
    gst::init().map_err(|e| format!("Audio is unavailable: {e}"))?;
    let aec = has("webrtcdsp") && has("webrtcechoprobe");
    // A probe from a call that is still stopping must not be found by this one.
    let probe = format!("courier-probe-{}", glib::random_int());
    // The canceller works on 10 ms blocks at 48 kHz; the engine wants 16 kHz.
    let capture_desc = format!(
        "{src} ! audioconvert ! audioresample ! audio/x-raw,format=S16LE,rate=48000,channels=1 \
         {dsp} ! audioconvert ! audioresample ! audio/x-raw,format=S16LE,rate=16000,channels=1 \
         ! appsink name=out emit-signals=false sync=false max-buffers=20 drop=true",
        src = source(input),
        dsp = if aec {
            format!(
                "! webrtcdsp echo-cancel=true noise-suppression=true gain-control=true probe={probe}"
            )
        } else {
            String::new()
        },
    );
    let playout_desc = format!(
        "appsrc name=in is-live=true format=time do-timestamp=true \
           caps=audio/x-raw,format=S16LE,rate=16000,channels=1,layout=interleaved \
         ! audioconvert ! audioresample ! audio/x-raw,format=S16LE,rate=48000,channels=1 \
         {probe} ! audioconvert ! {sink}",
        probe = if aec {
            format!("! webrtcechoprobe name={probe}")
        } else {
            String::new()
        },
        sink = sink(output),
    );
    let pipeline = |desc: &str| -> Result<gst::Pipeline, String> {
        gst::parse::launch(desc)
            .map_err(|e| format!("Couldn't set up call audio: {e}"))?
            .downcast::<gst::Pipeline>()
            .map_err(|_| "Couldn't set up call audio.".to_owned())
    };
    // Playout first: the canceller looks its probe up when it starts.
    let playout = pipeline(&playout_desc)?;
    let capture = pipeline(&capture_desc)?;

    let appsink = capture
        .by_name("out")
        .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
        .ok_or("Couldn't set up call audio.")?;
    let pending: Arc<Mutex<Vec<i16>>> = Arc::default();
    // Frame counters for the log: sent to the engine, dropped (engine not
    // reading), played out. Logged every 5 s while the call runs.
    // The fourth is the loudest sample played (0 to 32767): it tells a silent
    // stream from the other side apart from a speaker that stays quiet.
    let stats: Arc<[AtomicU64; 4]> = Arc::new(Default::default());
    let mic_stats = stats.clone();
    appsink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let Some(buffer) = sample.buffer() else {
                    return Ok(gst::FlowSuccess::Ok);
                };
                let map = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                let mut acc = pending.lock().unwrap_or_else(|e| e.into_inner());
                acc.extend(
                    map.as_chunks::<2>()
                        .0
                        .iter()
                        .map(|b| i16::from_le_bytes(*b)),
                );
                while acc.len() >= FRAME {
                    let frame: Vec<i16> = acc.drain(..FRAME).collect();
                    // Loss tolerant: drop a frame rather than block the audio thread.
                    let slot = usize::from(mic.try_send(frame).is_err());
                    mic_stats[slot].fetch_add(1, Ordering::Relaxed);
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );

    let appsrc = playout
        .by_name("in")
        .and_then(|e| e.downcast::<gst_app::AppSrc>().ok())
        .ok_or("Couldn't set up call audio.")?;
    let play_stats = stats.clone();
    let pump = glib::spawn_future_local(async move {
        while let Ok(frame) = speaker.recv().await {
            play_stats[2].fetch_add(1, Ordering::Relaxed);
            let peak = frame.iter().map(|s| u64::from(s.unsigned_abs())).max();
            play_stats[3].fetch_max(peak.unwrap_or(0), Ordering::Relaxed);
            let bytes: Vec<u8> = frame.iter().flat_map(|s| s.to_le_bytes()).collect();
            if appsrc
                .push_buffer(gst::Buffer::from_mut_slice(bytes))
                .is_err()
            {
                break;
            }
        }
    });

    playout
        .set_state(gst::State::Playing)
        .map_err(|_| "No speaker could be opened.".to_owned())?;
    if capture.set_state(gst::State::Playing).is_err() {
        pump.abort();
        shut_down(vec![capture.upcast(), playout.upcast()]);
        return Err("No microphone could be opened.".into());
    }
    if !aec {
        tracing::warn!("webrtcdsp missing: calls run without echo cancellation");
    }
    let weak_stats = Arc::downgrade(&stats);
    glib::timeout_add_seconds_local(5, move || {
        let Some(s) = weak_stats.upgrade() else {
            return glib::ControlFlow::Break;
        };
        tracing::info!(
            mic_sent = s[0].swap(0, Ordering::Relaxed),
            mic_dropped = s[1].swap(0, Ordering::Relaxed),
            played = s[2].swap(0, Ordering::Relaxed),
            played_peak = s[3].swap(0, Ordering::Relaxed),
            "call audio frames in the last 5 s"
        );
        glib::ControlFlow::Continue
    });
    ACTIVE.with(|a| {
        *a.borrow_mut() = Some(CallAudio {
            capture,
            playout,
            pump,
            _stats: stats,
        })
    });
    Ok(())
}

pub fn stop() {
    if let Some(audio) = ACTIVE.with(|a| a.borrow_mut().take()) {
        audio.pump.abort();
        shut_down(vec![audio.capture.upcast(), audio.playout.upcast()]);
    }
}

/// Loop a theme sound until [`stop_ring`]: incoming ring or outgoing ringback.
pub fn ring(incoming: bool, output: Option<&str>) {
    stop_ring();
    if gst::init().is_err() {
        return;
    }
    let file = if incoming {
        "phone-incoming-call.oga"
    } else {
        "phone-outgoing-calling.oga"
    };
    let path = std::path::Path::new(SOUNDS).join(file);
    if !path.exists() {
        return;
    }
    let Ok(play) = gst::ElementFactory::make("playbin")
        .property(
            "uri",
            glib::filename_to_uri(&path, None)
                .map(|u| u.to_string())
                .unwrap_or_default(),
        )
        .build()
    else {
        return;
    };
    // Same reason as `sink`: never a pipewiresink beside the call's pipewiresrc.
    if has("pulsesink") {
        let mut builder = gst::ElementFactory::make("pulsesink");
        if let Some(dev) = output {
            builder = builder.property("device", dev);
        }
        if let Ok(s) = builder.build() {
            play.set_property("audio-sink", &s);
        }
    }
    let weak = play.downgrade();
    // Loop on end of stream.
    let watch = play.bus().and_then(|bus| {
        bus.add_watch_local(move |_, msg| {
            if let (gst::MessageView::Eos(_), Some(p)) = (msg.view(), weak.upgrade()) {
                let _ = p.seek_simple(gst::SeekFlags::FLUSH, gst::ClockTime::ZERO);
            }
            glib::ControlFlow::Continue
        })
        .ok()
    });
    let _ = play.set_state(gst::State::Playing);
    RING.with(|r| *r.borrow_mut() = Some((play, watch)));
}

pub fn stop_ring() {
    if let Some((play, watch)) = RING.with(|r| r.borrow_mut().take()) {
        drop(watch);
        shut_down(vec![play]);
    }
}

/// Microphones and speakers PipeWire knows, by node name.
pub fn devices(input: Option<String>, output: Option<String>) -> AudioDevices {
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    if gst::init().is_ok() {
        let monitor = gst::DeviceMonitor::new();
        monitor.add_filter(Some("Audio/Source"), None);
        monitor.add_filter(Some("Audio/Sink"), None);
        if monitor.start().is_ok() {
            for device in monitor.devices() {
                let Some(id) = device
                    .properties()
                    .and_then(|p| p.get::<String>("node.name").ok())
                    .filter(|id| courier_ipc::validate_device(id).is_ok())
                else {
                    continue;
                };
                // PipeWire lists the speakers' monitors as sources; they are not microphones.
                if id.ends_with(".monitor") {
                    continue;
                }
                let entry = AudioDevice {
                    id,
                    name: device.display_name().to_string(),
                };
                if device.has_classes("Audio/Source") {
                    inputs.push(entry);
                } else if device.has_classes("Audio/Sink") {
                    outputs.push(entry);
                }
            }
            monitor.stop();
        }
    }
    AudioDevices {
        inputs,
        outputs,
        input,
        output,
    }
}

#[cfg(test)]
mod tests {
    /// Real microphone; run by hand: `cargo test -p courier capture_delivers -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a microphone and PipeWire"]
    fn capture_delivers_frames() {
        let ctx = gtk::glib::MainContext::default();
        let _guard = ctx.acquire().unwrap();
        let (mic_tx, mic_rx) = async_channel::bounded(500);
        let (_spk_tx, spk_rx) = async_channel::bounded(50);
        super::start(mic_tx, spk_rx, None, None).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < end {
            ctx.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let frames = mic_rx.len();
        super::ACTIVE.with(|a| {
            if let Some(audio) = a.borrow().as_ref() {
                for (name, p) in [("capture", &audio.capture), ("playout", &audio.playout)] {
                    use gst::prelude::*;
                    println!("{name}: {:?}", p.state(gst::ClockTime::from_mseconds(100)));
                    if let Some(bus) = p.bus() {
                        while let Some(m) = bus.pop() {
                            match m.view() {
                                gst::MessageView::Error(e) => {
                                    println!("  {name} error: {} {:?}", e.error(), e.debug())
                                }
                                gst::MessageView::Warning(w) => {
                                    println!("  {name} warning: {} {:?}", w.error(), w.debug())
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        });
        super::stop();
        println!("frames in 3 s: {frames}");
        assert!(frames > 30, "capture delivered {frames} frames");
    }
}
