//! Call video through GStreamer (TD-005, TD-014).
//!
//! Sending: a source (camera, screen, test picture or a blank frame) is
//! scaled to a fixed size at 15 frames per second and encoded as H.264
//! Constrained Baseline; each access unit goes to the core. Receiving: the
//! other side's access units are decoded to RGBA and painted into the
//! [`Stage`], a native layer that sits under the (then transparent) web view.
//! The page draws the call controls over it.

use courier_core::VideoFrame;
use gst::prelude::*;
use gtk::{gdk, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    os::fd::{AsRawFd, OwnedFd},
    rc::Rc,
    time::{Duration, Instant},
};

/// Frames per second sent. The call engine's RTP clock assumes this rate for
/// a plain channel source.
const FPS: u32 = 15;
/// An IDR every two seconds: after a lost frame the other side recovers
/// within that time, because the engine holds dependent frames until one.
const KEYFRAME_EVERY: u32 = FPS * 2;
/// The other side's picture is cleared when no frame arrived for this long.
const REMOTE_STALE: Duration = Duration::from_millis(2500);

/// This side's picture: its size in the corner and its distance from the edges.
const PIP_SIZE: (i32, i32) = (192, 144);
const PIP_MARGIN: i32 = 16;

/// What this side sends.
pub enum Local {
    /// A black frame: keeps the video plane alive while only watching.
    Blank,
    Camera(Camera),
    /// A portal screen cast: the PipeWire connection and the stream's node.
    Screen {
        fd: OwnedFd,
        node: u32,
    },
}

pub enum Camera {
    /// A PipeWire camera node, by name.
    Node(String),
    /// A camera only V4L2 knows.
    V4l2,
    /// A generated picture, for machines without a camera (`COURIER_TEST_CAMERA`).
    Test,
}

/// The first camera, if there is one.
pub fn camera() -> Option<Camera> {
    if std::env::var_os("COURIER_TEST_CAMERA").is_some() {
        return Some(Camera::Test);
    }
    gst::init().ok()?;
    let monitor = gst::DeviceMonitor::new();
    monitor.add_filter(Some("Video/Source"), None);
    monitor.start().ok()?;
    let devices = monitor.devices();
    monitor.stop();
    let node = devices.iter().find_map(|d| {
        // Named in full: both preludes export a `DeviceExt`.
        gst::prelude::DeviceExt::properties(d)
            .and_then(|p| p.get::<String>("node.name").ok())
            .filter(|id| courier_ipc::validate_device(id).is_ok())
    });
    match node {
        Some(name) if has("pipewiresrc") => Some(Camera::Node(name)),
        _ if !devices.is_empty() && has("v4l2src") => Some(Camera::V4l2),
        _ => None,
    }
}

fn has(element: &str) -> bool {
    gst::ElementFactory::find(element).is_some()
}

/// One decoded picture on its way to the GTK thread.
struct Picture {
    width: i32,
    height: i32,
    pixels: glib::Bytes,
}

// ---- The native layer ---------------------------------------------------------

/// Two pictures under the web view: the other side fills the window, this
/// side sits in a corner.
pub struct Stage {
    root: gtk::Overlay,
    remote: gtk::Picture,
    local: gtk::Picture,
    pip: gtk::Frame,
}

impl Stage {
    pub fn new() -> Self {
        let remote = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .build();
        let local = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .can_shrink(true)
            .build();
        let pip = gtk::Frame::builder()
            .child(&local)
            .overflow(gtk::Overflow::Hidden)
            .visible(false)
            .build();
        pip.add_css_class("courier-pip");
        let root = gtk::Overlay::builder().child(&remote).build();
        root.add_css_class("courier-stage");
        root.add_overlay(&pip);
        // A picture asks for its full size, so the corner is placed by hand.
        // The page leaves it free (`.call--video` in call.css).
        root.connect_get_child_position(|root, _| {
            let (w, h) = PIP_SIZE;
            let x = (root.width() - PIP_MARGIN - w).max(0);
            Some(gdk::Rectangle::new(x, PIP_MARGIN, w, h))
        });
        Self {
            root,
            remote,
            local,
            pip,
        }
    }

    pub fn widget(&self) -> &gtk::Overlay {
        &self.root
    }

    fn clear(&self) {
        self.remote.set_paintable(gdk::Paintable::NONE);
        self.local.set_paintable(gdk::Paintable::NONE);
        self.pip.set_visible(false);
    }
}

fn texture(p: &Picture) -> gdk::MemoryTexture {
    gdk::MemoryTexture::new(
        p.width,
        p.height,
        gdk::MemoryFormat::R8g8b8a8,
        &p.pixels,
        p.width as usize * 4,
    )
}

/// Deliver an appsink's RGBA frames to `tx`, newest wins.
fn forward_raw(sink: &gst_app::AppSink, tx: async_channel::Sender<Picture>) {
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let size = sample.caps().and_then(|c| {
                    let s = c.structure(0)?;
                    Some((s.get::<i32>("width").ok()?, s.get::<i32>("height").ok()?))
                });
                let (Some((width, height)), Some(buffer)) = (size, sample.buffer()) else {
                    return Ok(gst::FlowSuccess::Ok);
                };
                let map = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                // RGBA rows are never padded, so the stride is width * 4.
                if width > 0 && height > 0 && map.len() >= width as usize * height as usize * 4 {
                    let _ = tx.try_send(Picture {
                        width,
                        height,
                        pixels: glib::Bytes::from(map.as_slice()),
                    });
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
}

fn app_sink(pipeline: &gst::Pipeline, name: &str) -> Result<gst_app::AppSink, String> {
    pipeline
        .by_name(name)
        .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
        .ok_or_else(|| "Couldn't set up call video.".to_owned())
}

fn launch(desc: &str) -> Result<gst::Pipeline, String> {
    gst::parse::launch(desc)
        .map_err(|e| format!("Couldn't set up call video: {e}"))?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "Couldn't set up call video.".to_owned())
}

// ---- Sending --------------------------------------------------------------------

/// The capture half of a pipeline description, and the picture it is sent at:
/// width, height, kbit/s, and whether the corner preview is mirrored.
fn source(local: &Local) -> (String, u32, u32, u32, bool) {
    match local {
        Local::Blank => (
            "videotestsrc is-live=true pattern=black".into(),
            320,
            240,
            40,
            false,
        ),
        Local::Camera(Camera::Test) => (
            format!(
                "videotestsrc is-live=true pattern=smpte ! video/x-raw,width=640,height=480{}",
                if has("clockoverlay") {
                    " ! clockoverlay halignment=center valignment=center font-desc=\"Sans 32\" time-format=\"%H:%M:%S\""
                } else {
                    ""
                }
            ),
            640,
            480,
            600,
            false,
        ),
        Local::Camera(Camera::Node(name)) => (
            format!("pipewiresrc target-object=\"{name}\""),
            640,
            480,
            600,
            true,
        ),
        Local::Camera(Camera::V4l2) => ("v4l2src".into(), 640, 480, 600, true),
        // The compositor only sends a frame when the screen changes;
        // `keepalive-time` repeats the last one so a still screen still flows.
        Local::Screen { fd, node } => (
            format!(
                "pipewiresrc fd={} path={node} do-timestamp=true keepalive-time=100",
                fd.as_raw_fd()
            ),
            1280,
            720,
            1200,
            false,
        ),
    }
}

/// H.264 Constrained Baseline, no B-frames, no lookahead: what WhatsApp
/// decodes, with a frame out for every frame in.
fn encoder(kbps: u32) -> Result<String, String> {
    if has("x264enc") {
        Ok(format!(
            "x264enc name=encoder tune=zerolatency speed-preset=veryfast bitrate={kbps} vbv-buf-capacity=600 \
             key-int-max={KEYFRAME_EVERY} bframes=0 byte-stream=true aud=false \
             ! video/x-h264,profile=constrained-baseline"
        ))
    } else if has("openh264enc") {
        Ok(format!(
            "openh264enc name=encoder bitrate={} gop-size={KEYFRAME_EVERY} rate-control=bitrate complexity=low",
            kbps * 1000
        ))
    } else {
        Err("No H.264 encoder is installed (GStreamer x264 or openh264).".into())
    }
}

struct Capture {
    pipeline: gst::Pipeline,
    /// The screen cast's PipeWire connection; closed after the pipeline stops.
    fd: Option<OwnedFd>,
    _watch: Option<gst::bus::BusWatchGuard>,
}

/// `on_lost` runs if the source stops by itself: the screen share was ended
/// from the desktop, or the camera was unplugged.
fn start_capture(
    local: Local,
    access_units: async_channel::Sender<Vec<u8>>,
    preview: Option<async_channel::Sender<Picture>>,
    on_lost: Rc<dyn Fn()>,
) -> Result<Capture, String> {
    let (src, width, height, kbps, mirror) = source(&local);
    let view = if preview.is_some() {
        format!(
            "t. ! queue max-size-buffers=1 leaky=downstream {flip} ! videoconvert \
             ! video/x-raw,format=RGBA \
             ! appsink name=view sync=false max-buffers=1 drop=true emit-signals=false",
            flip = if mirror {
                "! videoflip video-direction=horiz"
            } else {
                ""
            }
        )
    } else {
        String::new()
    };
    // `config-interval=-1` repeats SPS and PPS with every IDR, so the other
    // side can start decoding at any keyframe. The library always announces
    // our picture as orientation 0, which receivers show turned by half a
    // turn (see `direction`); it is sent upside down to come out upright.
    let desc = format!(
        "{src} ! videoconvertscale add-borders=true ! videorate \
         ! video/x-raw,format=I420,width={width},height={height},framerate={FPS}/1,pixel-aspect-ratio=1/1 \
         ! tee name=t \
         t. ! queue max-size-buffers=2 leaky=downstream ! videoflip video-direction=180 \
         ! {enc} ! h264parse config-interval=-1 \
         ! video/x-h264,stream-format=byte-stream,alignment=au \
         ! appsink name=enc sync=false max-buffers=4 emit-signals=false \
         {view}",
        enc = encoder(kbps)?,
    );
    let pipeline = launch(&desc)?;
    app_sink(&pipeline, "enc")?.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                if let Some(buffer) = sample.buffer() {
                    let map = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                    // Loss tolerant: the engine resynchronises on the next IDR.
                    let _ = access_units.try_send(map.as_slice().to_vec());
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    if let Some(tx) = preview {
        forward_raw(&app_sink(&pipeline, "view")?, tx);
    }
    let fd = match local {
        Local::Screen { fd, .. } => Some(fd),
        _ => None,
    };
    let watch = pipeline.bus().and_then(|bus| {
        bus.add_watch_local(move |_, msg| match msg.view() {
            gst::MessageView::Error(e) => {
                tracing::warn!(error = %e.error(), "video source stopped");
                on_lost();
                glib::ControlFlow::Break
            }
            gst::MessageView::Eos(_) => {
                tracing::info!("video source ended");
                on_lost();
                glib::ControlFlow::Break
            }
            _ => glib::ControlFlow::Continue,
        })
        .ok()
    });
    if pipeline.set_state(gst::State::Playing).is_err() {
        crate::call_audio::shut_down(vec![pipeline.upcast()]);
        return Err("The video source could not be opened.".into());
    }
    Ok(Capture {
        pipeline,
        fd,
        _watch: watch,
    })
}

fn stop_capture(capture: Capture) {
    let Capture { pipeline, fd, .. } = capture;
    // The descriptor must outlive the pipeline that reads from it.
    crate::call_audio::shut_down_then(vec![pipeline.upcast()], move || drop(fd));
}

// ---- Receiving ------------------------------------------------------------------

fn decoder() -> Result<&'static str, String> {
    if has("avdec_h264") {
        Ok("avdec_h264")
    } else if has("openh264dec") {
        Ok("openh264dec")
    } else {
        Err("No H.264 decoder is installed (GStreamer libav or openh264).".into())
    }
}

/// The sender reports how its picture lies, in quarter turns; turn it back.
/// A phone held upright reports 1, and its frames then need a quarter turn
/// left. A frame that is already upright belongs to 2: the phone showed
/// ours, announced as 0, upside down (live test, 2026-11-12). So the turn
/// is `orientation * 90 + 180` degrees clockwise.
fn direction(orientation: u8) -> &'static str {
    match orientation & 3 {
        0 => "180",
        1 => "90l",
        2 => "identity",
        _ => "90r",
    }
}

// ---- One call's video -----------------------------------------------------------

struct Session {
    access_units: async_channel::Sender<Vec<u8>>,
    preview: async_channel::Sender<Picture>,
    capture: Option<Capture>,
    decode: gst::Pipeline,
    /// The other side's frames; closing it ends the feed thread.
    incoming: async_channel::Receiver<VideoFrame>,
    tasks: Vec<glib::JoinHandle<()>>,
    watchdog: glib::SourceId,
    remote_live: Rc<Cell<bool>>,
    on_lost: Rc<dyn Fn()>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Session>> = const { RefCell::new(None) };
}

/// The channel ends the core needs.
pub struct Endpoints {
    pub source: async_channel::Receiver<Vec<u8>>,
    pub sink: async_channel::Sender<VideoFrame>,
}

pub fn active() -> bool {
    ACTIVE.with(|a| a.borrow().is_some())
}

/// Whether the other side's picture is on screen right now.
pub fn remote_live() -> bool {
    ACTIVE.with(|a| a.borrow().as_ref().is_some_and(|s| s.remote_live.get()))
}

/// Start sending `local` and showing what arrives. `on_remote` reports when
/// the other side's picture appears and disappears; `on_lost`, that the
/// source being sent stopped by itself.
pub fn start(
    stage: &Stage,
    local: Local,
    on_remote: impl Fn(bool) + 'static,
    on_lost: impl Fn() + 'static,
) -> Result<Endpoints, String> {
    stop(stage);
    gst::init().map_err(|e| format!("Video is unavailable: {e}"))?;
    // A second or so either way; beyond that frames are dropped.
    let (au_tx, au_rx) = async_channel::bounded::<Vec<u8>>(8);
    let (frame_tx, frame_rx) = async_channel::bounded::<VideoFrame>(16);
    let (remote_tx, remote_rx) = async_channel::bounded::<Picture>(2);
    let (preview_tx, preview_rx) = async_channel::bounded::<Picture>(2);

    let decode = launch(&format!(
        "appsrc name=in is-live=true format=time do-timestamp=true \
           caps=video/x-h264,stream-format=byte-stream,alignment=au \
         ! h264parse ! {dec} ! videoflip name=turn video-direction={turn} ! videoconvert ! video/x-raw,format=RGBA \
         ! appsink name=out sync=false max-buffers=2 drop=true emit-signals=false",
        dec = decoder()?,
        turn = direction(0),
    ))?;
    forward_raw(&app_sink(&decode, "out")?, remote_tx);
    let appsrc = decode
        .by_name("in")
        .and_then(|e| e.downcast::<gst_app::AppSrc>().ok())
        .ok_or("Couldn't set up call video.")?;
    let turn = decode.by_name("turn");
    if decode.set_state(gst::State::Playing).is_err() {
        crate::call_audio::shut_down(vec![decode.upcast()]);
        return Err("The video decoder could not be started.".into());
    }

    let show_preview = !matches!(local, Local::Blank);
    let on_lost: Rc<dyn Fn()> = Rc::new(on_lost);
    let capture = match start_capture(
        local,
        au_tx.clone(),
        show_preview.then(|| preview_tx.clone()),
        on_lost.clone(),
    ) {
        Ok(c) => c,
        Err(e) => {
            crate::call_audio::shut_down(vec![decode.upcast()]);
            return Err(e);
        }
    };

    // Feed the decoder, starting at a keyframe. On a thread of its own: the
    // library drops frames it cannot hand over at once, and every dropped
    // frame breaks the picture until the next keyframe, so this must not
    // wait for the GTK thread. It ends when `stop` closes the channel.
    let feed_rx = frame_rx.clone();
    let spawned = std::thread::Builder::new()
        .name("courier-video-feed".into())
        .spawn(move || {
            let mut started = false;
            let mut orientation = 0u8;
            while let Ok(frame) = feed_rx.recv_blocking() {
                started |= frame.keyframe;
                if !started {
                    continue;
                }
                if frame.orientation != orientation {
                    orientation = frame.orientation;
                    tracing::info!(
                        orientation,
                        turn = direction(orientation),
                        "the other side's picture turned"
                    );
                    if let Some(turn) = &turn {
                        turn.set_property_from_str("video-direction", direction(orientation));
                    }
                }
                if appsrc
                    .push_buffer(gst::Buffer::from_mut_slice(frame.data))
                    .is_err()
                {
                    break;
                }
            }
        });
    if let Err(e) = spawned {
        stop_capture(capture);
        crate::call_audio::shut_down(vec![decode.upcast()]);
        return Err(format!("Couldn't set up call video: {e}"));
    }

    let remote_live = Rc::new(Cell::new(false));
    let last_frame = Rc::new(Cell::new(Instant::now()));
    let on_remote = Rc::new(on_remote);
    let paint_remote = glib::spawn_future_local({
        let (picture, live, last, on_remote) = (
            stage.remote.clone(),
            remote_live.clone(),
            last_frame.clone(),
            on_remote.clone(),
        );
        async move {
            while let Ok(p) = remote_rx.recv().await {
                picture.set_paintable(Some(&texture(&p)));
                last.set(Instant::now());
                if !live.replace(true) {
                    on_remote(true);
                }
            }
        }
    });
    let paint_local = glib::spawn_future_local({
        let (picture, pip) = (stage.local.clone(), stage.pip.clone());
        async move {
            while let Ok(p) = preview_rx.recv().await {
                picture.set_paintable(Some(&texture(&p)));
                pip.set_visible(true);
            }
        }
    });
    let watchdog = glib::timeout_add_local(Duration::from_millis(500), {
        let (picture, live) = (stage.remote.clone(), remote_live.clone());
        move || {
            if live.get() && last_frame.get().elapsed() > REMOTE_STALE {
                live.set(false);
                picture.set_paintable(gdk::Paintable::NONE);
                on_remote(false);
            }
            glib::ControlFlow::Continue
        }
    });

    ACTIVE.with(|a| {
        *a.borrow_mut() = Some(Session {
            access_units: au_tx,
            preview: preview_tx,
            capture: Some(capture),
            decode,
            incoming: frame_rx,
            tasks: vec![paint_remote, paint_local],
            watchdog,
            remote_live,
            on_lost,
        })
    });
    Ok(Endpoints {
        source: au_rx,
        sink: frame_tx,
    })
}

/// Swap what this side sends. The new encoder opens with an IDR, so the
/// other side picks the new picture up at once.
pub fn set_local(stage: &Stage, local: Local) -> Result<(), String> {
    ACTIVE.with(|a| {
        let mut active = a.borrow_mut();
        let session = active.as_mut().ok_or("This call has no video.")?;
        if let Some(old) = session.capture.take() {
            stop_capture(old);
        }
        let show_preview = !matches!(local, Local::Blank);
        if !show_preview {
            stage.pip.set_visible(false);
            stage.local.set_paintable(gdk::Paintable::NONE);
        }
        session.capture = Some(start_capture(
            local,
            session.access_units.clone(),
            show_preview.then(|| session.preview.clone()),
            session.on_lost.clone(),
        )?);
        Ok(())
    })
}

/// Make the next frame sent a keyframe. The other side asks for one when it
/// lost part of the picture; until it comes, the engine holds every frame
/// back, so waiting for the regular one freezes the picture for up to 2 s.
pub fn request_keyframe() {
    // At most one a second: a keyframe is several times a normal frame, and
    // on a lossy link forcing one per request (the phone asked every 440 ms
    // in the live test) feeds the loss that triggers the next request.
    thread_local! {
        static LAST: Cell<Option<Instant>> = const { Cell::new(None) };
    }
    let now = Instant::now();
    if LAST.with(|l| l.get().is_some_and(|t| now - t < Duration::from_secs(1))) {
        return;
    }
    LAST.with(|l| l.set(Some(now)));
    ACTIVE.with(|a| {
        let active = a.borrow();
        let encoder = active
            .as_ref()
            .and_then(|s| s.capture.as_ref())
            .and_then(|c| c.pipeline.by_name("encoder"));
        // An upstream event enters the encoder through its source pad, as
        // if it came from downstream. Sent to the element itself it would
        // travel on upstream, away from the encoder.
        if let Some(pad) = encoder.and_then(|e| e.static_pad("src")) {
            let force = gst::Structure::builder("GstForceKeyUnit")
                .field("all-headers", true)
                .build();
            if !pad.send_event(gst::event::CustomUpstream::new(force)) {
                tracing::debug!("the encoder did not take the keyframe request");
            }
        }
    });
}

pub fn stop(stage: &Stage) {
    if let Some(session) = ACTIVE.with(|a| a.borrow_mut().take()) {
        for task in &session.tasks {
            task.abort();
        }
        session.incoming.close();
        session.watchdog.remove();
        if let Some(capture) = session.capture {
            stop_capture(capture);
        }
        crate::call_audio::shut_down(vec![session.decode.upcast()]);
    }
    stage.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole local path without a call: test picture, H.264 encode, the
    /// access units fed back as if the other side had sent them, decode, and
    /// frames on the stage. Skipped where the codecs are not installed.
    #[test]
    fn test_picture_survives_encode_and_decode() {
        if gtk::init().is_err() || gst::init().is_err() {
            eprintln!("skipped: no display");
            return;
        }
        if encoder(600).is_err() || decoder().is_err() {
            eprintln!("skipped: no H.264 codec");
            return;
        }
        let ctx = glib::MainContext::default();
        let _guard = ctx.acquire().unwrap();
        let stage = Stage::new();
        let seen = Rc::new(Cell::new(false));
        let flag = seen.clone();
        let io = start(
            &stage,
            Local::Camera(Camera::Test),
            move |on| flag.set(flag.get() || on),
            || panic!("the test picture never ends"),
        )
        .unwrap();

        let (units, keyframes) = (Rc::new(Cell::new(0u32)), Rc::new(Cell::new(0u32)));
        let (u, k) = (units.clone(), keyframes.clone());
        let begin = Instant::now();
        let key_times: Rc<RefCell<Vec<Duration>>> = Rc::default();
        let times = key_times.clone();
        let relay = glib::spawn_future_local(async move {
            while let Ok(unit) = io.source.recv().await {
                assert_eq!(&unit[..4], &[0, 0, 0, 1], "Annex-B start code");
                let frame = VideoFrame::new(unit);
                u.set(u.get() + 1);
                k.set(k.get() + u32::from(frame.keyframe));
                if frame.keyframe {
                    times.borrow_mut().push(begin.elapsed());
                }
                let _ = io.sink.try_send(frame);
            }
        });
        // Halfway between the regular keyframes (0 s and 2 s), ask for one.
        let mut asked = false;
        let end = begin + Duration::from_secs(4);
        while Instant::now() < end {
            if !asked && begin.elapsed() >= Duration::from_millis(1000) {
                request_keyframe();
                asked = true;
            }
            ctx.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
        let forced = key_times
            .borrow()
            .iter()
            .any(|t| (Duration::from_millis(1000)..Duration::from_millis(1600)).contains(t));
        assert!(
            forced,
            "no keyframe after the request: {:?}",
            key_times.borrow()
        );
        relay.abort();
        let remote = stage
            .remote
            .paintable()
            .map(|p| (p.intrinsic_width(), p.intrinsic_height()));
        let local = stage.local.paintable().is_some();
        stop(&stage);
        println!(
            "access units: {}, keyframes: {}, remote picture: {remote:?}",
            units.get(),
            keyframes.get()
        );
        assert!(units.get() > 30, "encoder delivered {} units", units.get());
        assert!(keyframes.get() >= 2, "an IDR at least every two seconds");
        assert!(seen.get(), "the remote picture never went live");
        assert_eq!(remote, Some((640, 480)));
        assert!(local, "no corner preview");
        assert!(!active());
    }

    #[test]
    fn blank_source_has_no_preview() {
        let (_, w, h, kbps, mirror) = source(&Local::Blank);
        assert_eq!((w, h, mirror), (320, 240, false));
        assert!(kbps < 100);
        // A phone held upright reports 1; an upright frame is 2.
        assert_eq!(direction(1), "90l");
        assert_eq!(direction(2), "identity");
        assert_eq!(direction(0), "180");
    }
}
