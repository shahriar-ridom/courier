//! One-to-one voice and video calls (TD-005). The shell supplies the audio
//! as PCM channels (16 kHz mono, 960-sample frames) and the video as encoded
//! H.264 access units; this module drives signalling through whatsapp-rust's
//! VoIP facade and keeps the call history.
//!
//! Video is one plane with two directions. It starts with the call (a video
//! call) or later (either side asks to switch). The library has no
//! receive-only mode: stopping our direction also stops decoding theirs. So
//! "camera off" keeps the plane up and the shell feeds a blank picture; the
//! plane only comes down when neither side sends.
//!
//! One call at a time. A second offer while busy is declined and recorded
//! as missed. Group calls are not offered; their invitations are recorded
//! as missed.

use courier_ipc::{CallInfo, CallOutcome, CallPhase, CallRecord, VideoSource};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tokio::sync::mpsc;
use whatsapp_rust::{
    Client, Jid,
    types::call::{CallAction, IncomingCall},
    voip::{
        AudioCodec, AudioFormat, CallEvent, CallHandle, EncodedAudioFrame, VideoFrame, VideoState,
        VideoUpgradeToken,
        audio::{WaOpusDecoder, WaOpusEncoder},
    },
};

use crate::{CoreError, CoreEvent, Redacted, extract, now, store::Store};

/// Unanswered calls give up after this, both ways.
const RING_TIMEOUT: Duration = Duration::from_secs(60);
/// Placing or answering a call (device lookup, offer, relay) must finish within this.
const SETUP_TIMEOUT: Duration = Duration::from_secs(30);

/// We asked to switch to video; without an answer in this time, give up. The
/// library withdraws its own request after 5 s.
const VIDEO_ANSWER_TIMEOUT: Duration = Duration::from_secs(8);

/// Encoded video endpoints from the shell. `source` yields one complete
/// H.264 Annex-B access unit per item at 15 per second; `sink` receives the
/// other side's access units.
pub struct VideoIo {
    pub source: async_channel::Receiver<Vec<u8>>,
    pub sink: async_channel::Sender<VideoFrame>,
    /// What the shell feeds into `source` right now.
    pub local: VideoSource,
    /// The other side lost part of the picture and asks for a keyframe.
    pub keyframe: async_channel::Sender<()>,
}

/// Call audio is standard Opus, not WhatsApp's MLOW. Once a call carries
/// video, the phone switches MLOW to a low-bitrate mode the library cannot
/// decode (0.7.0: "the 1:1 decoder is 16kHz / low_rate=0 / 60ms only"), and
/// the other side fell silent (live test, 2026-11-12). Without the MLOW
/// capability the phone sends Opus, which libopus decodes in every mode.
const AUDIO_FORMAT: AudioFormat = AudioFormat::OPUS_16KHZ_60MS;

/// Turn the shell's PCM into the Opus the library carries, and back. Each
/// direction is a thread of its own that ends when its channel closes, at the
/// end of the call. The library's mute only affects its PCM mode, so `muted`
/// is applied here.
fn opus_endpoints(
    io: AudioIo,
    muted: Arc<AtomicBool>,
) -> std::io::Result<(
    async_channel::Receiver<bytes::Bytes>,
    async_channel::Sender<EncodedAudioFrame>,
)> {
    let AudioIo { mic, speaker } = io;
    // Three frames (180 ms) of slack either way, as the library uses itself.
    let (encoded_tx, encoded_rx) = async_channel::bounded::<bytes::Bytes>(3);
    let (frames_tx, frames_rx) = async_channel::bounded::<EncodedAudioFrame>(16);
    std::thread::Builder::new()
        .name("courier-opus-enc".into())
        .spawn(move || {
            let mut encoder = match WaOpusEncoder::new() {
                Ok(e) => e,
                Err(e) => {
                    tracing::error!(error = %e, "no Opus encoder: the microphone is not sent");
                    return;
                }
            };
            while let Ok(mut frame) = mic.recv_blocking() {
                if muted.load(Ordering::Relaxed) {
                    frame.fill(0);
                }
                match encoder.encode(&frame) {
                    // Loss tolerant: drop a frame rather than fall behind.
                    Ok(packet) => {
                        if encoded_tx.try_send(packet.into()).is_err() && encoded_tx.is_closed() {
                            break;
                        }
                    }
                    Err(e) => tracing::debug!(error = %e, "a microphone frame was not encoded"),
                }
            }
        })?;
    std::thread::Builder::new()
        .name("courier-opus-dec".into())
        .spawn(move || {
            let mut decoder = match WaOpusDecoder::new() {
                Ok(d) => d,
                Err(e) => {
                    tracing::error!(error = %e, "no Opus decoder: the other side is not played");
                    return;
                }
            };
            let mut skipped = 0u64;
            while let Ok(frame) = frames_rx.recv_blocking() {
                let pcm = match frame.codec {
                    AudioCodec::Opus => decoder.decode(&frame.data),
                    AudioCodec::Mlow => decoder.decode_mlow_escape(&frame.data),
                    _ => continue,
                };
                match pcm {
                    Ok(pcm) => {
                        let _ = speaker.try_send(pcm.to_vec());
                    }
                    Err(e) => {
                        skipped += 1;
                        if skipped.is_power_of_two() {
                            tracing::warn!(error = %e, skipped, codec = ?frame.codec, "audio from the other side not decoded");
                        }
                    }
                }
            }
        })?;
    Ok((encoded_rx, frames_tx))
}

/// PCM endpoints from the shell: microphone frames in, speaker frames out.
pub struct AudioIo {
    pub mic: async_channel::Receiver<Vec<i16>>,
    pub speaker: async_channel::Sender<Vec<i16>>,
}

/// Things that happen to a call outside the actor, reported back to it.
pub(crate) enum Note {
    Relay(String),
    Ended(String),
    Failed(String, &'static str),
    Timeout(String),
    /// The other side's `<video>` signalling for the call `.0`.
    Video(String, VideoState, Option<VideoUpgradeToken>),
    /// Our request `.1` to switch to video went unanswered.
    VideoTimeout(String, u64),
    /// The library finished placing (or answering) the call known locally as `.0`.
    Ready(
        String,
        Result<CallHandle, String>,
        async_channel::Sender<Vec<i16>>,
    ),
}

struct Slot {
    info: CallInfo,
    incoming: Option<IncomingCall>,
    handle: Option<CallHandle>,
    /// Outgoing: the other side said yes. Incoming: we accepted.
    answered: bool,
    relay: bool,
    started: i64,
    /// The other side's pending request to switch to video.
    video_token: Option<VideoUpgradeToken>,
    /// Counts our own requests, so an old timeout cannot cancel a newer one.
    video_epoch: u64,
    /// An outgoing video call before it is answered: the endpoints wait here
    /// and the switch to video is asked for once the call connects.
    wanted_video: Option<VideoIo>,
}

impl Slot {
    fn new(info: CallInfo, incoming: Option<IncomingCall>, started: i64) -> Self {
        Self {
            info,
            incoming,
            handle: None,
            answered: false,
            relay: false,
            started,
            video_token: None,
            video_epoch: 0,
            wanted_video: None,
        }
    }

    /// Back to a voice call.
    fn clear_video(&mut self) {
        self.video_token = None;
        self.wanted_video = None;
        self.info.video = false;
        self.info.local_video = VideoSource::Off;
        self.info.remote_video = false;
        self.info.video_request = false;
        self.info.video_pending = false;
        self.info.video_started_here = false;
    }
}

pub(crate) struct Calls {
    slot: Option<Slot>,
    tx: mpsc::UnboundedSender<Note>,
    pub(crate) rx: mpsc::UnboundedReceiver<Note>,
    /// Where the current call's keyframe requests go (see [`VideoIo`]).
    keyframe: KeyframeSlot,
    /// The current call's microphone is muted.
    muted: Arc<AtomicBool>,
}

type KeyframeSlot = Arc<std::sync::Mutex<Option<async_channel::Sender<()>>>>;

#[derive(Clone)]
pub(crate) struct CallCtx {
    pub client: Arc<Client>,
    pub store: Store,
    pub events: async_channel::Sender<CoreEvent>,
}

impl Calls {
    pub(crate) fn new() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            slot: None,
            tx,
            rx,
            keyframe: Arc::default(),
            muted: Arc::default(),
        }
    }

    pub(crate) fn info(&self) -> Option<CallInfo> {
        self.slot.as_ref().map(|s| s.info.clone())
    }

    fn publish(&self, events: &async_channel::Sender<CoreEvent>) {
        let _ = events.try_send(CoreEvent::Call(self.info()));
    }

    fn set_phase(&mut self, phase: CallPhase, events: &async_channel::Sender<CoreEvent>) {
        let Some(slot) = self.slot.as_mut() else {
            return;
        };
        if slot.info.phase == phase {
            return;
        }
        slot.info.phase = phase;
        if phase == CallPhase::Active && slot.info.since.is_none() {
            slot.info.since = Some(now());
        }
        self.publish(events);
    }

    /// Forward the handle's media events to the actor and play any standard
    /// Opus the peer sends through the PCM path's escape.
    fn watch(&self, handle: CallHandle, speaker: async_channel::Sender<Vec<i16>>) {
        let tx = self.tx.clone();
        let keyframe = self.keyframe.clone();
        let id = handle.call_id().to_owned();
        tokio::spawn(async move {
            let events = handle.events();
            let mut decoder = WaOpusDecoder::new().ok();
            loop {
                tokio::select! {
                    event = events.recv() => match event {
                        Ok(CallEvent::RelayAllocated) => {
                            tracing::info!("call relay allocated");
                            let _ = tx.send(Note::Relay(id.clone()));
                        }
                        Ok(CallEvent::ForeignAudio(packet)) => {
                            if let Some(pcm) = decoder.as_mut().and_then(|d| d.decode(&packet).ok()) {
                                let _ = speaker.try_send(pcm.to_vec());
                            }
                        }
                        Ok(CallEvent::RelayAllocateFailed(_) | CallEvent::RelayAllocateTimedOut) => {
                            let _ = tx.send(Note::Failed(id.clone(), "The call couldn't reach WhatsApp's relay."));
                        }
                        Ok(CallEvent::RelayReconnectTimedOut) => {
                            let _ = tx.send(Note::Failed(id.clone(), "The connection dropped."));
                        }
                        Ok(CallEvent::VideoStateChanged { state, upgrade_token, .. }) => {
                            let _ = tx.send(Note::Video(id.clone(), state, upgrade_token));
                        }
                        // A picture-loss indication (PLI) or full intra request
                        // (FIR): the engine now holds our frames back until a
                        // keyframe, so ask the encoder for one at once.
                        Ok(CallEvent::RtcpReceived { feedback, .. })
                            if feedback
                                .iter()
                                .any(|f| f.packet_type == 206 && matches!(f.fmt, 1 | 4)) =>
                        {
                            tracing::debug!("peer asked for a keyframe");
                            let wanted = keyframe.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            if let Some(wanted) = wanted {
                                let _ = wanted.try_send(());
                            }
                        }
                        Ok(CallEvent::RtcpReceived {
                            report_blocks,
                            feedback,
                            referenced_ssrcs,
                            reports_video,
                            ..
                        }) => {
                            // What the other side says it receives from us: the
                            // highest sequence number and the loss per stream.
                            let blocks: Vec<String> = report_blocks
                                .iter()
                                .map(|b| {
                                    format!(
                                        "{}:seq={},lost={},frac={}",
                                        b.ssrc, b.extended_highest_sequence, b.cumulative_lost, b.fraction_lost
                                    )
                                })
                                .collect();
                            let fb: Vec<String> = feedback
                                .iter()
                                .map(|f| format!("pt{}/fmt{}->{}", f.packet_type, f.fmt, f.media_ssrc))
                                .collect();
                            tracing::debug!(reports_video, ?referenced_ssrcs, ?blocks, ?fb, "rtcp from the other side");
                        }
                        Ok(other) => tracing::debug!(event = ?other, "call event"),
                        Err(_) => break,
                    },
                    () = handle.wait_ended() => {
                        tracing::info!("call media ended");
                        let _ = tx.send(Note::Ended(id.clone()));
                        break;
                    }
                }
            }
        });
    }

    fn arm_timeout(&self, id: String) {
        let tx = self.tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(RING_TIMEOUT).await;
            let _ = tx.send(Note::Timeout(id));
        });
    }

    async fn base_info(
        ctx: &CallCtx,
        id: &str,
        peer: &str,
        incoming: bool,
        video: bool,
        phase: CallPhase,
    ) -> CallInfo {
        let (name, avatar) = ctx
            .store
            .display(peer)
            .await
            .unwrap_or_else(|_| (crate::store::fallback_name(peer), None));
        CallInfo {
            id: id.to_owned(),
            peer: peer.to_owned(),
            name,
            avatar,
            incoming,
            video,
            local_video: VideoSource::Off,
            remote_video: false,
            video_request: false,
            video_pending: false,
            video_started_here: false,
            phase,
            since: None,
            muted: false,
            end_reason: None,
        }
    }

    // ---- Commands ----------------------------------------------------------

    /// Place a call. The slot exists at once ("Calling…"); the library's
    /// setup runs in a task so the core keeps answering meanwhile.
    pub(crate) async fn start(
        &mut self,
        ctx: &CallCtx,
        chat: String,
        io: AudioIo,
        video: Option<VideoIo>,
    ) -> Result<CallInfo, CoreError> {
        if self.slot.is_some() {
            return Err(CoreError::Invalid("A call is already in progress.".into()));
        }
        let peer: Jid = chat
            .parse()
            .map_err(|_| CoreError::Invalid("Unknown chat.".into()))?;
        // A local id until the library assigns the real one.
        let local = format!("local-{:x}", rand::random::<u64>());
        let mut info = Self::base_info(
            ctx,
            &local,
            &chat,
            false,
            video.is_some(),
            CallPhase::Calling,
        )
        .await;
        if let Some(v) = &video {
            info.local_video = v.local;
        }
        tracing::info!(video = video.is_some(), "placing call");
        // A video call goes out as a voice offer and switches to video when
        // it is answered. The library's video offer (0.7.0) reaches the
        // phone but never rings it: it spells the codecs `h264`, where the
        // phone's own offers say `h.264` and `H264` (live test, 2026-11-12).
        let mut slot = Slot::new(info.clone(), None, now());
        slot.wanted_video = video;
        self.slot = Some(slot);
        self.publish(&ctx.events);
        let speaker = io.speaker.clone();
        self.muted = Arc::default();
        let (encoded, frames) = opus_endpoints(io, self.muted.clone()).map_err(internal_io)?;
        let (client, tx) = (ctx.client.clone(), self.tx.clone());
        tokio::spawn(async move {
            let placed = tokio::time::timeout(SETUP_TIMEOUT, async {
                client
                    .voip()
                    .call(&peer)
                    .encoded_audio(AUDIO_FORMAT, encoded, frames)
                    .start()
                    .await
            })
            .await;
            let result = match placed {
                Ok(Ok(handle)) => Ok(handle),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("timed out".to_owned()),
            };
            tracing::info!(ok = result.is_ok(), "offer sent");
            let _ = tx.send(Note::Ready(local, result, speaker));
        });
        Ok(info)
    }

    /// Answer the ringing call; the relay connects in a task. A video offer
    /// answered without `video` becomes a voice call.
    pub(crate) async fn accept(
        &mut self,
        ctx: &CallCtx,
        io: AudioIo,
        video: Option<VideoIo>,
    ) -> Result<(), CoreError> {
        let Some(slot) = self.slot.as_mut() else {
            return Err(CoreError::Invalid("There is no call to answer.".into()));
        };
        let Some(incoming) = slot
            .incoming
            .clone()
            .filter(|_| slot.info.phase == CallPhase::Ringing)
        else {
            return Err(CoreError::Invalid("There is no call to answer.".into()));
        };
        // Video endpoints are only valid for a video offer.
        let video = video.filter(|_| slot.info.video);
        match &video {
            Some(v) => {
                *self.keyframe.lock().unwrap_or_else(|e| e.into_inner()) = Some(v.keyframe.clone());
                slot.info.local_video = v.local;
                // The caller's camera is on from the start.
                slot.info.remote_video = true;
            }
            None => slot.clear_video(),
        }
        slot.answered = true;
        slot.info.phase = CallPhase::Connecting;
        let id = slot.info.id.clone();
        self.publish(&ctx.events);
        let speaker = io.speaker.clone();
        self.muted = Arc::default();
        let (encoded, frames) = opus_endpoints(io, self.muted.clone()).map_err(internal_io)?;
        let (client, tx) = (ctx.client.clone(), self.tx.clone());
        tokio::spawn(async move {
            let answered = tokio::time::timeout(SETUP_TIMEOUT, async {
                let voip = client.voip();
                let call = voip
                    .accept(&incoming)
                    .encoded_audio(AUDIO_FORMAT, encoded, frames);
                match video {
                    Some(v) => call.video(v.source, v.sink).start().await,
                    None => call.start().await,
                }
            })
            .await;
            let result = match answered {
                Ok(Ok(handle)) => Ok(handle),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("timed out".to_owned()),
            };
            let _ = tx.send(Note::Ready(id, result, speaker));
        });
        Ok(())
    }

    pub(crate) async fn decline(&mut self, ctx: &CallCtx) -> Result<(), CoreError> {
        let Some(incoming) = self
            .slot
            .as_ref()
            .filter(|s| s.info.phase == CallPhase::Ringing)
            .and_then(|s| s.incoming.clone())
        else {
            return Err(CoreError::Invalid("There is no call to decline.".into()));
        };
        if let Err(e) = ctx.client.voip().reject(&incoming).await {
            tracing::warn!(error = %e, "call reject failed");
        }
        self.finish(ctx, CallOutcome::Declined, "Declined").await;
        Ok(())
    }

    pub(crate) async fn hangup(&mut self, ctx: &CallCtx) -> Result<(), CoreError> {
        let Some(slot) = self.slot.as_ref() else {
            return Ok(());
        };
        if slot.info.phase == CallPhase::Ringing {
            return self.decline(ctx).await;
        }
        let outcome = if slot.answered || slot.info.since.is_some() {
            CallOutcome::Answered
        } else {
            CallOutcome::Cancelled
        };
        self.terminate(ctx).await;
        self.finish(ctx, outcome, "Call ended").await;
        Ok(())
    }

    /// Tell the other side, then stop the media.
    async fn terminate(&self, ctx: &CallCtx) {
        let Some(slot) = self.slot.as_ref() else {
            return;
        };
        if let Some(handle) = &slot.handle {
            let (peer, creator) = (handle.peer_jid(), handle.call_creator().clone());
            if let Err(e) = ctx
                .client
                .voip()
                .terminate(&slot.info.id, &peer, &creator)
                .await
            {
                tracing::debug!(error = %e, "call terminate not sent");
            }
            handle.hangup().await;
        }
    }

    pub(crate) fn mute(&mut self, muted: bool, events: &async_channel::Sender<CoreEvent>) {
        let Some(slot) = self.slot.as_mut() else {
            return;
        };
        self.muted.store(muted, Ordering::Relaxed);
        slot.info.muted = muted;
        self.publish(events);
    }

    // ---- Video ----------------------------------------------------------------

    fn live_slot(&mut self) -> Result<(&mut Slot, CallHandle), CoreError> {
        let slot = self
            .slot
            .as_mut()
            .filter(|s| matches!(s.info.phase, CallPhase::Connecting | CallPhase::Active))
            .ok_or_else(|| CoreError::Invalid("There is no call in progress.".into()))?;
        let handle = slot
            .handle
            .clone()
            .ok_or_else(|| CoreError::Invalid("The call is still being set up.".into()))?;
        Ok((slot, handle))
    }

    /// Ask the other side to switch this voice call to video.
    pub(crate) async fn video_start(
        &mut self,
        ctx: &CallCtx,
        io: VideoIo,
    ) -> Result<(), CoreError> {
        if self.slot.as_ref().is_some_and(|s| s.info.video) {
            return Err(CoreError::Invalid("Video is already on.".into()));
        }
        self.request_video(ctx, io).await
    }

    /// An outgoing video call connected: ask for the switch to video now.
    async fn upgrade_if_wanted(&mut self, ctx: &CallCtx) {
        let wanted = self
            .slot
            .as_mut()
            .filter(|s| s.info.phase == CallPhase::Active)
            .and_then(|s| s.wanted_video.take());
        if let Some(io) = wanted
            && self.request_video(ctx, io).await.is_err()
        {
            // The call goes on as a voice call.
            if let Some(slot) = self.slot.as_mut() {
                slot.clear_video();
            }
            self.publish(&ctx.events);
        }
    }

    async fn request_video(&mut self, ctx: &CallCtx, io: VideoIo) -> Result<(), CoreError> {
        let tx = self.tx.clone();
        let keyframe = self.keyframe.clone();
        let (slot, handle) = self.live_slot()?;
        handle.start_video(io.source, io.sink).await.map_err(|e| {
            tracing::warn!(error = %e, "video request failed");
            CoreError::Invalid("Video couldn't be started.".into())
        })?;
        tracing::info!("asked to switch to video");
        *keyframe.lock().unwrap_or_else(|e| e.into_inner()) = Some(io.keyframe);
        slot.info.video = true;
        slot.info.local_video = io.local;
        slot.info.video_pending = true;
        slot.info.video_started_here = true;
        slot.info.video_request = false;
        slot.video_token = None;
        slot.video_epoch += 1;
        let (id, epoch) = (slot.info.id.clone(), slot.video_epoch);
        tokio::spawn(async move {
            tokio::time::sleep(VIDEO_ANSWER_TIMEOUT).await;
            let _ = tx.send(Note::VideoTimeout(id, epoch));
        });
        self.publish(&ctx.events);
        Ok(())
    }

    /// Answer the other side's request to switch to video. `None` leaves the
    /// request unanswered; it lapses on their side.
    pub(crate) async fn video_answer(
        &mut self,
        ctx: &CallCtx,
        io: Option<VideoIo>,
    ) -> Result<(), CoreError> {
        let keyframe = self.keyframe.clone();
        let (slot, handle) = self.live_slot()?;
        let token = slot.video_token.take();
        slot.info.video_request = false;
        let result = match (io, token) {
            (None, _) => Ok(()),
            (Some(_), None) => Err(CoreError::Invalid(
                "The request to switch to video is over.".into(),
            )),
            (Some(io), Some(token)) => match handle.accept_video(token, io.source, io.sink).await {
                Ok(()) => {
                    *keyframe.lock().unwrap_or_else(|e| e.into_inner()) = Some(io.keyframe);
                    slot.info.video = true;
                    slot.info.local_video = io.local;
                    slot.info.remote_video = true;
                    Ok(())
                }
                Err(e) => {
                    tracing::warn!(error = %e, "video accept failed");
                    Err(CoreError::Invalid("Video couldn't be started.".into()))
                }
            },
        };
        self.publish(&ctx.events);
        result
    }

    /// The shell changed what it feeds into the video source. With nothing of
    /// ours and nothing of theirs, the call goes back to voice. `watching`:
    /// the shell is receiving the other side's picture, whatever was
    /// signalled (a video call's answer carries no `<video>` state).
    pub(crate) async fn video_source(
        &mut self,
        ctx: &CallCtx,
        source: VideoSource,
        watching: bool,
    ) -> Result<(), CoreError> {
        let (slot, handle) = self.live_slot()?;
        if !slot.info.video {
            return Err(CoreError::Invalid("This call has no video.".into()));
        }
        if let Some(wanted) = slot.wanted_video.as_mut() {
            // Not answered yet: there is no video plane to change.
            wanted.local = source;
            slot.info.local_video = source;
        } else if source == VideoSource::Off && !watching && !slot.info.remote_video {
            if let Err(e) = handle.stop_video().await {
                tracing::debug!(error = %e, "video stop not sent");
            }
            slot.clear_video();
        } else {
            slot.info.local_video = source;
        }
        self.publish(&ctx.events);
        Ok(())
    }

    /// Record the call, show it as ended, then clear it.
    async fn finish(&mut self, ctx: &CallCtx, outcome: CallOutcome, reason: &str) {
        let Some(mut slot) = self.slot.take() else {
            return;
        };
        if let Some(handle) = slot.handle.take() {
            handle.hangup().await;
        }
        let duration = slot
            .info
            .since
            .map(|s| u32::try_from(now() - s).unwrap_or(0))
            .unwrap_or(0);
        let record = CallRecord {
            id: slot.info.id.clone(),
            peer: slot.info.peer.clone(),
            name: slot.info.name.clone(),
            incoming: slot.info.incoming,
            video: slot.info.video,
            ts: slot.started,
            duration,
            outcome,
        };
        if let Err(e) = ctx.store.add_call(&record).await {
            tracing::warn!(error = %e, "could not record call");
        }
        slot.info.phase = CallPhase::Ended;
        slot.info.end_reason = Some(reason.to_owned());
        let _ = ctx.events.try_send(CoreEvent::Call(Some(slot.info)));
        let _ = ctx.events.try_send(CoreEvent::Call(None));
        let _ = ctx.events.try_send(CoreEvent::CallsUpdated);
    }

    async fn record_missed(ctx: &CallCtx, id: &str, peer: &str, video: bool, ts: i64) {
        let record = CallRecord {
            id: id.to_owned(),
            peer: peer.to_owned(),
            name: String::new(),
            incoming: true,
            video,
            ts,
            duration: 0,
            outcome: CallOutcome::Missed,
        };
        if ctx.store.add_call(&record).await.is_ok() {
            let _ = ctx.events.try_send(CoreEvent::CallsUpdated);
        }
    }

    // ---- Signalling and media notes ------------------------------------------

    /// A call stanza for us: a new offer, or the other side answering,
    /// declining or hanging up.
    pub(crate) async fn signal(&mut self, ctx: &CallCtx, ic: &IncomingCall, peer: String) {
        let current = self.slot.as_ref().map(|s| s.info.id.clone());
        match &ic.action {
            CallAction::Offer {
                call_id,
                is_video,
                group_jid,
                ..
            } => {
                let ts = ic.timestamp.timestamp();
                if group_jid.is_some() || ic.offline {
                    Self::record_missed(ctx, call_id, &peer, *is_video, ts).await;
                    return;
                }
                if current.is_some() {
                    // Busy: decline and keep the record.
                    let _ = ctx.client.voip().reject(ic).await;
                    Self::record_missed(ctx, call_id, &peer, *is_video, ts).await;
                    return;
                }
                tracing::info!(peer = %Redacted(&peer), video = is_video, "incoming call");
                let info =
                    Self::base_info(ctx, call_id, &peer, true, *is_video, CallPhase::Ringing).await;
                self.slot = Some(Slot::new(info, Some(ic.clone()), ts));
                self.arm_timeout(call_id.clone());
                self.publish(&ctx.events);
            }
            CallAction::OfferNotice {
                call_id, is_video, ..
            } => {
                Self::record_missed(ctx, call_id, &peer, *is_video, ic.timestamp.timestamp()).await;
            }
            CallAction::Accept { call_id, .. } if current.as_deref() == Some(call_id) => {
                if let Some(slot) = self.slot.as_mut() {
                    slot.answered = true;
                }
                let relay = self.slot.as_ref().is_some_and(|s| s.relay);
                self.set_phase(
                    if relay {
                        CallPhase::Active
                    } else {
                        CallPhase::Connecting
                    },
                    &ctx.events,
                );
                self.upgrade_if_wanted(ctx).await;
            }
            CallAction::Reject { call_id, .. } if current.as_deref() == Some(call_id) => {
                self.finish(ctx, CallOutcome::Declined, "Declined").await;
            }
            CallAction::Terminate { call_id, .. } if current.as_deref() == Some(call_id) => {
                let slot = self.slot.as_ref();
                let outcome = match slot {
                    Some(s) if s.info.incoming && !s.answered => CallOutcome::Missed,
                    Some(s) if s.answered || s.info.since.is_some() => CallOutcome::Answered,
                    _ => CallOutcome::Cancelled,
                };
                let reason = if outcome == CallOutcome::Missed {
                    "Missed call"
                } else {
                    "Call ended"
                };
                self.finish(ctx, outcome, reason).await;
            }
            _ => {}
        }
    }

    /// Answered or declined on another of this account's devices.
    pub(crate) async fn elsewhere(&mut self, ctx: &CallCtx, call_id: &str) {
        if self
            .slot
            .as_ref()
            .is_some_and(|s| s.info.id == call_id && s.handle.is_none())
        {
            self.finish(ctx, CallOutcome::Elsewhere, "Answered on another device")
                .await;
        }
    }

    pub(crate) async fn note(&mut self, ctx: &CallCtx, note: Note) {
        let current = self.slot.as_ref().map(|s| s.info.id.clone());
        match note {
            Note::Ready(id, result, speaker) => {
                if current.as_deref() != Some(&id) {
                    // Cancelled while it was being set up: end it on both sides.
                    if let Ok(handle) = result {
                        let (peer, creator) = (handle.peer_jid(), handle.call_creator().clone());
                        let _ = ctx
                            .client
                            .voip()
                            .terminate(handle.call_id(), &peer, &creator)
                            .await;
                        handle.hangup().await;
                    }
                    return;
                }
                match result {
                    Ok(handle) => {
                        let real = handle.call_id().to_owned();
                        tracing::info!("call set up");
                        self.watch(handle.clone(), speaker);
                        if let Some(slot) = self.slot.as_mut() {
                            slot.info.id = real.clone();
                            slot.handle = Some(handle);
                        }
                        // Outgoing calls ring from now on; incoming ones already timed out of ringing.
                        if self.slot.as_ref().is_some_and(|s| !s.info.incoming) {
                            self.arm_timeout(real);
                        }
                        self.publish(&ctx.events);
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "call setup failed");
                        self.finish(ctx, CallOutcome::Failed, "The call couldn't be set up.")
                            .await;
                    }
                }
            }
            Note::Relay(id) if current.as_deref() == Some(&id) => {
                let answered = self.slot.as_mut().map(|s| {
                    s.relay = true;
                    s.answered
                });
                if answered == Some(true) {
                    self.set_phase(CallPhase::Active, &ctx.events);
                    self.upgrade_if_wanted(ctx).await;
                }
            }
            Note::Ended(id) if current.as_deref() == Some(&id) => {
                let answered = self.slot.as_ref().is_some_and(|s| s.answered);
                let outcome = if answered {
                    CallOutcome::Answered
                } else {
                    CallOutcome::Cancelled
                };
                self.finish(ctx, outcome, "Call ended").await;
            }
            Note::Failed(id, reason) if current.as_deref() == Some(&id) => {
                self.terminate(ctx).await;
                self.finish(ctx, CallOutcome::Failed, reason).await;
            }
            Note::Video(id, state, token) if current.as_deref() == Some(&id) => {
                let Some(slot) = self.slot.as_mut() else {
                    return;
                };
                tracing::info!(?state, "peer video state");
                match state {
                    s if s.is_upgrade_request() => {
                        // Without a token the library already settled it
                        // (both sides asked at once); `Enabled` follows.
                        if let Some(token) = token {
                            slot.video_token = Some(token);
                            slot.info.video_request = true;
                        }
                    }
                    VideoState::UpgradeAccept | VideoState::Enabled => {
                        slot.info.video = true;
                        slot.info.video_pending = false;
                        slot.info.remote_video = true;
                    }
                    VideoState::Stopped | VideoState::Paused => {
                        slot.info.remote_video = false;
                    }
                    // Refused, withdrawn or switched off: the library has
                    // taken the video plane down.
                    VideoState::UpgradeReject
                    | VideoState::UpgradeRejectByTimeout
                    | VideoState::UpgradeCancel
                    | VideoState::UpgradeCancelByTimeout
                    | VideoState::Disabled
                    | VideoState::Error => slot.clear_video(),
                    _ => return,
                }
                self.publish(&ctx.events);
            }
            Note::VideoTimeout(id, epoch) if current.as_deref() == Some(&id) => {
                if let Some(slot) = self.slot.as_mut()
                    && slot.video_epoch == epoch
                    && slot.info.video_pending
                {
                    tracing::info!("video request went unanswered");
                    slot.clear_video();
                    self.publish(&ctx.events);
                }
            }
            Note::Timeout(id) if current.as_deref() == Some(&id) => {
                let Some(slot) = self.slot.as_ref() else {
                    return;
                };
                match slot.info.phase {
                    CallPhase::Ringing => {
                        self.finish(ctx, CallOutcome::Missed, "Missed call").await;
                    }
                    CallPhase::Calling => {
                        self.terminate(ctx).await;
                        self.finish(ctx, CallOutcome::Cancelled, "No answer").await;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Courier is going away: end any call cleanly.
    pub(crate) async fn shutdown(&mut self, ctx: Option<&CallCtx>) {
        if let Some(ctx) = ctx {
            let _ = self.hangup(ctx).await;
        } else if let Some(slot) = self.slot.take()
            && let Some(handle) = slot.handle
        {
            handle.hangup().await;
        }
    }
}

fn internal_io(e: std::io::Error) -> CoreError {
    tracing::error!(error = %e, "could not start the call audio threads");
    CoreError::Invalid("Call audio could not be started.".into())
}

/// The chat JID a call stanza belongs to: the caller for an offer, the other
/// side otherwise.
pub(crate) fn peer_of(ic: &IncomingCall) -> String {
    let creator = match &ic.action {
        CallAction::Offer {
            call_creator,
            caller_pn,
            ..
        } => caller_pn.as_ref().unwrap_or(call_creator).clone(),
        _ => ic.from.clone(),
    };
    extract::bare(&creator)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The microphone path: PCM frames in, one Opus packet out per frame,
    /// and a muted frame encodes to a much smaller packet than speech.
    #[test]
    fn microphone_frames_become_opus_packets() {
        let (mic_tx, mic_rx) = async_channel::bounded(8);
        let (spk_tx, _spk_rx) = async_channel::bounded(8);
        let muted = Arc::new(AtomicBool::new(false));
        let (encoded, _frames) = opus_endpoints(
            AudioIo {
                mic: mic_rx,
                speaker: spk_tx,
            },
            muted.clone(),
        )
        .unwrap();
        let tone: Vec<i16> = (0..960)
            .map(|i| ((i as f32 * 0.25).sin() * 12_000.0) as i16)
            .collect();
        let mut loud = 0;
        for _ in 0..3 {
            mic_tx.send_blocking(tone.clone()).unwrap();
            loud = encoded.recv_blocking().unwrap().len();
        }
        muted.store(true, Ordering::Relaxed);
        let mut quiet = usize::MAX;
        for _ in 0..3 {
            mic_tx.send_blocking(tone.clone()).unwrap();
            quiet = encoded.recv_blocking().unwrap().len();
        }
        assert!(loud > 20, "speech packet of {loud} bytes");
        assert!(quiet < loud / 2, "muted packet {quiet} vs speech {loud}");
        // Every packet decodes back to a 60 ms frame.
        let mut dec = WaOpusDecoder::new().unwrap();
        let mut enc = WaOpusEncoder::new().unwrap();
        assert_eq!(dec.decode(&enc.encode(&tone).unwrap()).unwrap().len(), 960);
    }
}
