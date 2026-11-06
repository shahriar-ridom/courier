//! One-to-one voice calls (TD-005). The shell supplies the audio as PCM
//! channels (16 kHz mono, 960-sample frames); this module drives signalling
//! through whatsapp-rust's VoIP facade and keeps the call history.
//!
//! One call at a time. A second offer while busy is declined and recorded
//! as missed. Group calls are not offered; their invitations are recorded
//! as missed.

use courier_ipc::{CallInfo, CallOutcome, CallPhase, CallRecord};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use whatsapp_rust::{
    Client, Jid,
    types::call::{CallAction, IncomingCall},
    voip::{CallEvent, CallHandle, audio::WaOpusDecoder},
};

use crate::{CoreError, CoreEvent, Redacted, extract, now, store::Store};

/// Unanswered calls give up after this, both ways.
const RING_TIMEOUT: Duration = Duration::from_secs(60);
/// Placing or answering a call (device lookup, offer, relay) must finish within this.
const SETUP_TIMEOUT: Duration = Duration::from_secs(30);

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
}

pub(crate) struct Calls {
    slot: Option<Slot>,
    tx: mpsc::UnboundedSender<Note>,
    pub(crate) rx: mpsc::UnboundedReceiver<Note>,
}

#[derive(Clone)]
pub(crate) struct CallCtx {
    pub client: Arc<Client>,
    pub store: Store,
    pub events: async_channel::Sender<CoreEvent>,
}

impl Calls {
    pub(crate) fn new() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self { slot: None, tx, rx }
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
        let id = handle.call_id().to_owned();
        tokio::spawn(async move {
            let events = handle.events();
            let mut decoder = WaOpusDecoder::new().ok();
            loop {
                tokio::select! {
                    event = events.recv() => match event {
                        Ok(CallEvent::RelayAllocated) => {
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
                        Ok(_) => {}
                        Err(_) => break,
                    },
                    () = handle.wait_ended() => {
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
    ) -> Result<CallInfo, CoreError> {
        if self.slot.is_some() {
            return Err(CoreError::Invalid("A call is already in progress.".into()));
        }
        let peer: Jid = chat
            .parse()
            .map_err(|_| CoreError::Invalid("Unknown chat.".into()))?;
        // A local id until the library assigns the real one.
        let local = format!("local-{:x}", rand::random::<u64>());
        let info = Self::base_info(ctx, &local, &chat, false, false, CallPhase::Calling).await;
        self.slot = Some(Slot {
            info: info.clone(),
            incoming: None,
            handle: None,
            answered: false,
            relay: false,
            started: now(),
        });
        self.publish(&ctx.events);
        let (client, tx, speaker) = (ctx.client.clone(), self.tx.clone(), io.speaker.clone());
        tokio::spawn(async move {
            let placed = tokio::time::timeout(SETUP_TIMEOUT, async {
                client
                    .voip()
                    .call(&peer)
                    .audio(io.mic, io.speaker)
                    .start()
                    .await
            })
            .await;
            let result = match placed {
                Ok(Ok(handle)) => Ok(handle),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("timed out".to_owned()),
            };
            let _ = tx.send(Note::Ready(local, result, speaker));
        });
        Ok(info)
    }

    /// Answer the ringing call; the relay connects in a task.
    pub(crate) async fn accept(&mut self, ctx: &CallCtx, io: AudioIo) -> Result<(), CoreError> {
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
        slot.answered = true;
        slot.info.phase = CallPhase::Connecting;
        let id = slot.info.id.clone();
        self.publish(&ctx.events);
        let (client, tx, speaker) = (ctx.client.clone(), self.tx.clone(), io.speaker.clone());
        tokio::spawn(async move {
            let answered = tokio::time::timeout(SETUP_TIMEOUT, async {
                client
                    .voip()
                    .accept(&incoming)
                    .audio(io.mic, io.speaker)
                    .start()
                    .await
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
        if let Some(handle) = &slot.handle {
            handle.set_muted(muted);
        }
        slot.info.muted = muted;
        self.publish(events);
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
                // Video offers ring as voice until video lands: the peer sees audio only.
                let info =
                    Self::base_info(ctx, call_id, &peer, true, false, CallPhase::Ringing).await;
                self.slot = Some(Slot {
                    info,
                    incoming: Some(ic.clone()),
                    handle: None,
                    answered: false,
                    relay: false,
                    started: ts,
                });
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
