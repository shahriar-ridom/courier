//! User actions that talk to WhatsApp. Each runs in its own task with a
//! cloned context, so a slow network never blocks the core actor.

use courier_ipc::{ChatMessage, ChatPatch, MessageKind, MessageStatus};
use std::{collections::HashMap, sync::Arc};
use whatsapp_rust::{Client, Jid, send::RevokeType, waproto::whatsapp as wa};

use crate::{
    CoreError, CoreEvent, Redacted, extract, now,
    store::{ME, NewMessage, NewQuote, Store, kind_label},
};

/// WhatsApp's own windows for changing a sent message.
const EDIT_WINDOW_SECS: i64 = 15 * 60;
const REVOKE_WINDOW_SECS: i64 = 2 * 24 * 3600;

#[derive(Clone)]
pub(crate) struct Ctx {
    pub store: Store,
    pub client: Arc<Client>,
    pub events: async_channel::Sender<CoreEvent>,
    /// This account's bare JIDs (phone number first, then LID).
    pub own: Vec<String>,
}

fn internal(e: impl std::fmt::Display) -> CoreError {
    CoreError::Internal(e.to_string())
}

fn invalid(m: &str) -> CoreError {
    CoreError::Invalid(m.into())
}

fn failed(what: &str, chat: &str, e: impl std::fmt::Display) -> CoreError {
    tracing::warn!(error = %e, chat = %Redacted(chat), "{what} failed");
    CoreError::Failed(format!(
        "WhatsApp didn't accept the {what}. Check the connection and try again."
    ))
}

fn parse(chat: &str) -> Result<Jid, CoreError> {
    chat.parse().map_err(|_| invalid("Unknown chat."))
}

impl Ctx {
    fn emit(&self, event: CoreEvent) {
        let _ = self.events.try_send(event);
    }

    async fn emit_chat(&self, chat: &str) {
        if let Ok(chats) = self.store.chats(Some(&[chat.to_owned()])).await {
            self.emit(CoreEvent::ChatsUpdated(chats));
        }
    }

    async fn emit_unread(&self) {
        if let Ok(n) = self.store.total_unread(now()).await {
            self.emit(CoreEvent::Unread(n));
        }
    }

    async fn emit_updated(&self, chat: &str, id: &str) {
        if let Ok(Some(m)) = self.store.message(chat, id).await {
            self.emit(CoreEvent::MessagesUpdated(vec![m]));
        }
    }

    async fn existing(&self, chat: &str, id: &str) -> Result<ChatMessage, CoreError> {
        self.store
            .message(chat, id)
            .await
            .map_err(internal)?
            .ok_or_else(|| invalid("That message is no longer here."))
    }

    /// The participant JID WhatsApp expects for a message key in a group.
    fn participant(&self, chat: &str, m: &ChatMessage) -> Option<String> {
        if !chat.ends_with("@g.us") {
            return None;
        }
        if m.from_me {
            self.own.first().cloned()
        } else {
            Some(m.sender.clone())
        }
    }

    fn key(&self, chat: &str, m: &ChatMessage) -> wa::MessageKey {
        wa::MessageKey {
            remote_jid: Some(chat.to_owned()),
            from_me: Some(m.from_me),
            id: Some(m.id.clone()),
            participant: if m.from_me {
                None
            } else {
                self.participant(chat, m)
            },
        }
    }

    /// Store a message this account just sent and announce it.
    async fn record_sent(
        &self,
        chat: &str,
        id: String,
        text: String,
        quote: Option<NewQuote>,
    ) -> Result<ChatMessage, CoreError> {
        let row = NewMessage {
            chat: chat.to_owned(),
            id,
            sender: ME.to_owned(),
            from_me: true,
            ts: now(),
            kind: MessageKind::Text,
            body: Some(text),
            status: MessageStatus::Sent,
            quote,
            media: None,
        };
        self.store
            .insert_messages(std::slice::from_ref(&row), false)
            .await
            .map_err(internal)?;
        let message = self
            .store
            .message(&row.chat, &row.id)
            .await
            .map_err(internal)?
            .ok_or_else(|| internal("sent message vanished"))?;
        self.emit(CoreEvent::MessagesAdded(vec![message.clone()]));
        self.emit_chat(chat).await;
        Ok(message)
    }
}

pub(crate) async fn send_text(
    ctx: Ctx,
    chat: String,
    text: String,
    reply_to: Option<String>,
) -> Result<ChatMessage, CoreError> {
    let to = parse(&chat)?;
    let (message, quote) = match reply_to {
        Some(id) => {
            let q = ctx.existing(&chat, &id).await?;
            let participant = if q.from_me {
                ctx.own.first().cloned()
            } else {
                Some(q.sender.clone())
            };
            let preview = match (kind_label(q.kind), q.text.clone()) {
                (None, t) => t,
                (Some(label), Some(c)) => Some(format!("{label}: {c}")),
                (Some(label), None) => Some(label.to_owned()),
            };
            let message =
                extract::reply_message(&text, &id, participant.as_deref(), preview.as_deref());
            let quote = NewQuote {
                id,
                sender: Some(if q.from_me { ME.to_owned() } else { q.sender }),
                preview,
            };
            (message, Some(quote))
        }
        None => (
            wa::Message {
                conversation: Some(text.clone()),
                ..Default::default()
            },
            None,
        ),
    };
    let sent = ctx
        .client
        .send_message(to, message)
        .await
        .map_err(|e| failed("message", &chat, e))?;
    ctx.record_sent(&chat, sent.message_id, text, quote).await
}

pub(crate) async fn react(
    ctx: Ctx,
    chat: String,
    id: String,
    emoji: String,
) -> Result<(), CoreError> {
    let m = ctx.existing(&chat, &id).await?;
    if m.revoked {
        return Err(invalid("Deleted messages can't get reactions."));
    }
    ctx.client
        .send_reaction(parse(&chat)?, ctx.key(&chat, &m), &emoji)
        .await
        .map_err(|e| failed("reaction", &chat, e))?;
    if ctx
        .store
        .set_reaction(&chat, &id, ME, &emoji, now())
        .await
        .map_err(internal)?
    {
        ctx.emit_updated(&chat, &id).await;
    }
    Ok(())
}

pub(crate) async fn edit(
    ctx: Ctx,
    chat: String,
    id: String,
    text: String,
) -> Result<(), CoreError> {
    let m = ctx.existing(&chat, &id).await?;
    if !m.from_me || m.kind != MessageKind::Text || m.revoked {
        return Err(invalid("Only your own text messages can be edited."));
    }
    if now() - m.ts > EDIT_WINDOW_SECS {
        return Err(invalid(
            "Messages can be edited for 15 minutes after sending.",
        ));
    }
    let content = wa::Message {
        conversation: Some(text.clone()),
        ..Default::default()
    };
    ctx.client
        .edit_message(parse(&chat)?, id.clone(), content)
        .await
        .map_err(|e| failed("edit", &chat, e))?;
    if ctx
        .store
        .apply_edit(&chat, &id, Some(&text))
        .await
        .map_err(internal)?
    {
        ctx.emit_updated(&chat, &id).await;
        ctx.emit_chat(&chat).await;
    }
    Ok(())
}

pub(crate) async fn delete(
    ctx: Ctx,
    chat: String,
    id: String,
    for_everyone: bool,
) -> Result<(), CoreError> {
    let m = ctx.existing(&chat, &id).await?;
    let jid = parse(&chat)?;
    if for_everyone {
        if !m.from_me || m.revoked {
            return Err(invalid(
                "Only your own messages can be deleted for everyone.",
            ));
        }
        if now() - m.ts > REVOKE_WINDOW_SECS {
            return Err(invalid(
                "Messages can be deleted for everyone for about two days after sending.",
            ));
        }
        ctx.client
            .revoke_message(jid, id.clone(), RevokeType::Sender)
            .await
            .map_err(|e| failed("deletion", &chat, e))?;
        if ctx.store.revoke(&chat, &id).await.map_err(internal)? {
            ctx.emit_updated(&chat, &id).await;
            ctx.emit_chat(&chat).await;
        }
    } else {
        let participant: Option<Jid> = ctx.participant(&chat, &m).and_then(|p| p.parse().ok());
        ctx.client
            .chat_actions()
            .delete_message_for_me(
                &jid,
                participant.as_ref(),
                &id,
                m.from_me,
                false,
                Some(m.ts),
            )
            .await
            .map_err(|e| failed("deletion", &chat, e))?;
        if ctx
            .store
            .delete_message(&chat, &id)
            .await
            .map_err(internal)?
        {
            ctx.emit(CoreEvent::MessagesRemoved {
                chat: chat.clone(),
                ids: vec![id],
            });
            ctx.emit_chat(&chat).await;
        }
    }
    Ok(())
}

pub(crate) async fn forward(
    ctx: Ctx,
    chat: String,
    id: String,
    to: Vec<String>,
) -> Result<(), CoreError> {
    let m = ctx.existing(&chat, &id).await?;
    let text = match (m.kind, m.text, m.revoked) {
        (MessageKind::Text, Some(text), false) => text,
        _ => return Err(invalid("Only text messages can be forwarded for now.")),
    };
    for target in to {
        let sent = ctx
            .client
            .send_message(parse(&target)?, extract::forwarded_text(&text))
            .await
            .map_err(|e| failed("forward", &target, e))?;
        ctx.record_sent(&target, sent.message_id, text.clone(), None)
            .await?;
    }
    Ok(())
}

pub(crate) async fn set_typing(client: Arc<Client>, chat: String, composing: bool) {
    let Ok(jid) = chat.parse::<Jid>() else { return };
    let result = if composing {
        client.chatstate().send_composing(&jid).await
    } else {
        client.chatstate().send_paused(&jid).await
    };
    if let Err(e) = result {
        tracing::debug!(error = %e, "typing state not sent");
    }
}

pub(crate) async fn update_chat(ctx: Ctx, patch: ChatPatch) -> Result<(), CoreError> {
    let chat = patch.chat.clone();
    let jid = parse(&chat)?;
    let actions = ctx.client.chat_actions();
    if let Some(archived) = patch.archived {
        let r = if archived {
            actions.archive_chat(&jid, None).await
        } else {
            actions.unarchive_chat(&jid, None).await
        };
        r.map_err(|e| failed("archive change", &chat, e))?;
    }
    if let Some(pinned) = patch.pinned {
        let r = if pinned {
            actions.pin_chat(&jid).await
        } else {
            actions.unpin_chat(&jid).await
        };
        r.map_err(|e| failed("pin change", &chat, e))?;
    }
    let muted_until = match patch.mute_for {
        None => None,
        Some(0) => {
            actions
                .unmute_chat(&jid)
                .await
                .map_err(|e| failed("mute change", &chat, e))?;
            Some(0)
        }
        Some(-1) => {
            actions
                .mute_chat(&jid)
                .await
                .map_err(|e| failed("mute change", &chat, e))?;
            Some(-1)
        }
        Some(secs) => {
            let until = now() + secs;
            actions
                .mute_chat_until(&jid, until * 1000)
                .await
                .map_err(|e| failed("mute change", &chat, e))?;
            Some(until)
        }
    };
    ctx.store
        .set_chat_flags(&chat, patch.archived, patch.pinned, muted_until)
        .await
        .map_err(internal)?;
    ctx.emit_chat(&chat).await;
    ctx.emit_unread().await;
    Ok(())
}

pub(crate) async fn mark_read(
    store: Store,
    client: Option<Arc<Client>>,
    events: async_channel::Sender<CoreEvent>,
    chat: String,
) -> Result<(), CoreError> {
    let unread = store.take_unread(&chat).await.map_err(internal)?;
    if let Ok(chats) = store.chats(Some(std::slice::from_ref(&chat))).await {
        let _ = events.try_send(CoreEvent::ChatsUpdated(chats));
    }
    if let Ok(n) = store.total_unread(now()).await {
        let _ = events.try_send(CoreEvent::Unread(n));
    }
    let (Some(client), false) = (client, unread.is_empty()) else {
        return Ok(());
    };
    let chat_jid = parse(&chat)?;
    let is_group = chat.ends_with("@g.us");
    let mut by_sender: HashMap<String, Vec<String>> = HashMap::new();
    for (id, sender) in unread {
        let key = if is_group { sender } else { String::new() };
        by_sender.entry(key).or_default().push(id);
    }
    for (sender, ids) in by_sender {
        let sender_jid: Option<Jid> = if sender.is_empty() {
            None
        } else {
            sender.parse().ok()
        };
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        if let Err(e) = client
            .mark_as_read(&chat_jid, sender_jid.as_ref(), &refs)
            .await
        {
            // Local state is already cleared; the phone catches up later.
            tracing::warn!(error = %e, chat = %Redacted(&chat), "read receipt failed");
        }
    }
    Ok(())
}
