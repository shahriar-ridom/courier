//! Turn protocol messages into store operations. Content becomes a row;
//! edits, deletes for everyone and reactions change rows; key distribution
//! and other control messages are ignored.

use courier_ipc::{MessageKind, MessageStatus};
use whatsapp_rust::{
    Jid,
    types::message::MessageInfo,
    wacore::proto_helpers::MessageExt,
    waproto::whatsapp::{
        self as wa, message::protocol_message::Type as ProtocolType, web_message_info::Status,
    },
};

use crate::store::{ME, NewMedia, NewMessage, NewQuote, kind_label};

/// What one inbound protocol message does to the store.
#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    Message(Box<NewMessage>),
    Edit {
        chat: String,
        id: String,
        body: Option<String>,
    },
    Revoke {
        chat: String,
        id: String,
    },
    /// An empty emoji removes the sender's reaction.
    Reaction {
        chat: String,
        target: String,
        sender: String,
        emoji: String,
        ts: i64,
    },
}

/// Kind and display text of a message, or `None` when nothing is shown for it.
pub fn classify(message: &wa::Message) -> Option<(MessageKind, Option<String>)> {
    if let Some(text) = message.text_content() {
        return Some((MessageKind::Text, Some(text.to_owned())));
    }
    let base = message.get_base_message();
    let caption = |c: &Option<String>| c.clone().filter(|c| !c.is_empty());
    if let Some(m) = base.image_message.as_option() {
        return Some((MessageKind::Image, caption(&m.caption)));
    }
    if let Some(m) = base.video_message.as_option() {
        return Some((MessageKind::Video, caption(&m.caption)));
    }
    if base.ptv_message.as_option().is_some() {
        return Some((MessageKind::Video, None));
    }
    if base.audio_message.as_option().is_some() {
        return Some((MessageKind::Audio, None));
    }
    if let Some(m) = base.document_message.as_option() {
        let text = caption(&m.caption).or_else(|| caption(&m.file_name));
        return Some((MessageKind::Document, text));
    }
    if base.sticker_message.as_option().is_some() {
        return Some((MessageKind::Sticker, None));
    }
    if let Some(m) = base.location_message.as_option() {
        return Some((MessageKind::Location, caption(&m.name)));
    }
    if let Some(m) = base.contact_message.as_option() {
        return Some((MessageKind::Contact, caption(&m.display_name)));
    }
    for poll in [
        &base.poll_creation_message,
        &base.poll_creation_message_v2,
        &base.poll_creation_message_v3,
        &base.poll_creation_message_v5,
        &base.poll_creation_message_v6,
    ] {
        if let Some(m) = poll.as_option() {
            return Some((MessageKind::Poll, caption(&m.name)));
        }
    }
    None
}

fn bytes(b: &Option<impl AsRef<[u8]>>) -> Option<Vec<u8>> {
    b.as_ref()
        .map(|b| b.as_ref().to_vec())
        .filter(|b| !b.is_empty())
}

fn text(t: &Option<String>) -> Option<String> {
    t.clone().filter(|t| !t.is_empty())
}

/// Attachment metadata and download parameters of a media message.
pub fn media(message: &wa::Message) -> Option<NewMedia> {
    let base = message.get_base_message();
    macro_rules! common {
        ($m:expr, $kind:literal) => {
            NewMedia {
                media_type: $kind,
                mime: text(&$m.mimetype),
                size: $m.file_length,
                direct_path: text(&$m.direct_path),
                media_key: bytes(&$m.media_key),
                file_sha256: bytes(&$m.file_sha256),
                file_enc_sha256: bytes(&$m.file_enc_sha256),
                ..Default::default()
            }
        };
    }
    if let Some(m) = base.image_message.as_option() {
        return Some(NewMedia {
            width: m.width,
            height: m.height,
            thumb: bytes(&m.jpeg_thumbnail),
            ..common!(m, "image")
        });
    }
    if let Some(m) = base
        .video_message
        .as_option()
        .or(base.ptv_message.as_option())
    {
        return Some(NewMedia {
            width: m.width,
            height: m.height,
            duration: m.seconds,
            thumb: bytes(&m.jpeg_thumbnail),
            ..common!(m, "video")
        });
    }
    if let Some(m) = base.audio_message.as_option() {
        return Some(NewMedia {
            duration: m.seconds,
            voice: m.ptt.unwrap_or(false),
            ..common!(m, "audio")
        });
    }
    if let Some(m) = base.document_message.as_option() {
        return Some(NewMedia {
            file_name: text(&m.file_name),
            thumb: bytes(&m.jpeg_thumbnail),
            ..common!(m, "document")
        });
    }
    if let Some(m) = base.sticker_message.as_option() {
        return Some(NewMedia {
            width: m.width,
            height: m.height,
            ..common!(m, "sticker")
        });
    }
    None
}

/// Short text for a quoted message: its text, or a media word with caption.
fn quote_preview(message: &wa::Message) -> Option<String> {
    let (kind, body) = classify(message)?;
    match (kind_label(kind), body) {
        (None, body) => body,
        (Some(label), Some(caption)) => Some(format!("{label}: {caption}")),
        (Some(label), None) => Some(label.to_owned()),
    }
}

/// The reply context of a content message, if it quotes another one.
fn quote(message: &wa::Message, own: &[String]) -> Option<NewQuote> {
    let base = message.get_base_message();
    let contexts = [
        base.extended_text_message
            .as_option()
            .and_then(|m| m.context_info.as_option()),
        base.image_message
            .as_option()
            .and_then(|m| m.context_info.as_option()),
        base.video_message
            .as_option()
            .and_then(|m| m.context_info.as_option()),
        base.audio_message
            .as_option()
            .and_then(|m| m.context_info.as_option()),
        base.document_message
            .as_option()
            .and_then(|m| m.context_info.as_option()),
        base.sticker_message
            .as_option()
            .and_then(|m| m.context_info.as_option()),
        base.location_message
            .as_option()
            .and_then(|m| m.context_info.as_option()),
        base.contact_message
            .as_option()
            .and_then(|m| m.context_info.as_option()),
    ];
    let ctx = contexts.into_iter().flatten().next()?;
    let id = ctx.stanza_id.clone().filter(|s| !s.is_empty())?;
    let sender = ctx
        .participant
        .as_deref()
        .filter(|p| !p.is_empty())
        .map(strip_device)
        .map(|p| if own.contains(&p) { ME.to_owned() } else { p });
    Some(NewQuote {
        id,
        sender,
        preview: ctx.quoted_message.as_option().and_then(quote_preview),
    })
}

/// Chats that never appear in the list: status updates, broadcast lists,
/// newsletters (channels).
pub fn is_hidden_chat(jid: &str) -> bool {
    jid == "status@broadcast" || jid.ends_with("@broadcast") || jid.ends_with("@newsletter")
}

/// The JID without its device suffix, as a string.
pub fn bare(jid: &Jid) -> String {
    jid.to_non_ad().to_string()
}

/// A live or offline message from the event stream. `own` holds this
/// account's bare JIDs, to recognise quotes of our own messages.
pub fn from_live(message: &wa::Message, info: &MessageInfo, own: &[String]) -> Option<Inbound> {
    let chat = bare(&info.source.chat);
    if is_hidden_chat(&chat) {
        return None;
    }
    let from_me = info.source.is_from_me;
    let sender = if from_me {
        ME.to_owned()
    } else {
        bare(&info.source.sender)
    };
    let base = message.get_base_message();

    if let Some(reaction) = base.reaction_message.as_option() {
        let target = reaction.key.as_option()?.id.clone()?;
        return Some(Inbound::Reaction {
            chat,
            target,
            sender,
            emoji: reaction.text.clone().unwrap_or_default(),
            ts: reaction
                .sender_timestamp_ms
                .map(|ms| ms / 1000)
                .unwrap_or_else(|| info.timestamp.timestamp()),
        });
    }
    if let Some(protocol) = base.protocol_message.as_option() {
        let id = protocol.key.as_option()?.id.clone()?;
        return match protocol.r#type {
            Some(ProtocolType::REVOKE) => Some(Inbound::Revoke { chat, id }),
            Some(ProtocolType::MESSAGE_EDIT) => {
                let edited = protocol.edited_message.as_option()?;
                let (_, body) = classify(edited)?;
                Some(Inbound::Edit { chat, id, body })
            }
            _ => None,
        };
    }

    let (kind, body) = classify(message)?;
    Some(Inbound::Message(Box::new(NewMessage {
        chat,
        id: info.id.to_string(),
        sender,
        from_me,
        ts: info.timestamp.timestamp(),
        kind,
        body,
        status: if from_me {
            MessageStatus::Sent
        } else {
            MessageStatus::None
        },
        quote: quote(message, own),
        media: media(message),
    })))
}

/// A message from a history-sync conversation.
pub fn from_history(chat: &str, own: &[String], web: &wa::WebMessageInfo) -> Option<NewMessage> {
    let key = web.key.as_option()?;
    let id = key.id.clone()?;
    let message = web.message.as_option()?;
    let (kind, body) = classify(message)?;
    let from_me = key.from_me.unwrap_or(false);
    let sender = if from_me {
        ME.to_owned()
    } else {
        web.participant
            .clone()
            .or_else(|| key.participant.clone())
            .filter(|p| !p.is_empty())
            .map(|p| strip_device(&p))
            .unwrap_or_else(|| chat.to_owned())
    };
    let status = if !from_me {
        MessageStatus::None
    } else {
        match web.status {
            Some(Status::READ | Status::PLAYED) => MessageStatus::Read,
            Some(Status::DELIVERY_ACK) => MessageStatus::Delivered,
            _ => MessageStatus::Sent,
        }
    };
    Some(NewMessage {
        chat: chat.to_owned(),
        id,
        sender,
        from_me,
        ts: web
            .message_timestamp
            .and_then(|t| i64::try_from(t).ok())
            .unwrap_or(0),
        kind,
        body,
        status,
        quote: quote(message, own),
        media: media(message),
    })
}

/// Reactions carried on a history-sync message, as store operations.
pub fn history_reactions(chat: &str, web: &wa::WebMessageInfo) -> Vec<Inbound> {
    let Some(target) = web.key.as_option().and_then(|k| k.id.clone()) else {
        return Vec::new();
    };
    web.reactions
        .iter()
        .filter_map(|r| {
            let key = r.key.as_option()?;
            let sender = if key.from_me.unwrap_or(false) {
                ME.to_owned()
            } else {
                key.participant
                    .as_deref()
                    .or(key.remote_jid.as_deref())
                    .map(strip_device)?
            };
            Some(Inbound::Reaction {
                chat: chat.to_owned(),
                target: target.clone(),
                sender,
                emoji: r.text.clone().unwrap_or_default(),
                ts: r.sender_timestamp_ms.map(|ms| ms / 1000).unwrap_or(0),
            })
        })
        .collect()
}

/// `123:4@s.whatsapp.net` to `123@s.whatsapp.net`.
pub fn strip_device(jid: &str) -> String {
    match jid.split_once('@') {
        Some((user, server)) => {
            let user = user.split(':').next().unwrap_or(user);
            format!("{user}@{server}")
        }
        None => jid.to_owned(),
    }
}

/// A reply to `quoted`: extended text with a context pointing at it.
/// The quoted body is rebuilt from stored text, so media quotes show their label.
pub fn reply_message(
    text: &str,
    quoted_id: &str,
    quoted_sender: Option<&str>,
    quoted_text: Option<&str>,
) -> wa::Message {
    use whatsapp_rust::waproto::buffa::MessageField;
    wa::Message {
        extended_text_message: MessageField::some(wa::message::ExtendedTextMessage {
            text: Some(text.to_owned()),
            context_info: MessageField::some(wa::ContextInfo {
                stanza_id: Some(quoted_id.to_owned()),
                participant: quoted_sender.map(str::to_owned),
                quoted_message: MessageField::some(wa::Message {
                    conversation: Some(quoted_text.unwrap_or_default().to_owned()),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Text marked as forwarded, as the phone shows it.
pub fn forwarded_text(text: &str) -> wa::Message {
    use whatsapp_rust::waproto::buffa::MessageField;
    wa::Message {
        extended_text_message: MessageField::some(wa::message::ExtendedTextMessage {
            text: Some(text.to_owned()),
            context_info: MessageField::some(wa::ContextInfo {
                is_forwarded: Some(true),
                forwarding_score: Some(1),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::waproto::buffa::MessageField;

    #[test]
    fn classifies_text_media_and_control() {
        let text = wa::Message {
            conversation: Some("hello".into()),
            ..Default::default()
        };
        assert_eq!(
            classify(&text),
            Some((MessageKind::Text, Some("hello".into())))
        );

        let image = wa::Message {
            image_message: MessageField::some(wa::message::ImageMessage {
                caption: Some(String::new()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(classify(&image), Some((MessageKind::Image, None)));

        let reaction = wa::Message {
            reaction_message: MessageField::some(Default::default()),
            ..Default::default()
        };
        assert_eq!(classify(&reaction), None);
    }

    #[test]
    fn media_metadata() {
        let msg = wa::Message {
            audio_message: MessageField::some(wa::message::AudioMessage {
                mimetype: Some("audio/ogg; codecs=opus".into()),
                seconds: Some(7),
                ptt: Some(true),
                direct_path: Some("/v/x".into()),
                media_key: Some(vec![9; 32]),
                file_length: Some(4000),
                ..Default::default()
            }),
            ..Default::default()
        };
        let m = media(&msg).unwrap();
        assert_eq!(m.media_type, "audio");
        assert!(m.voice);
        assert_eq!((m.duration, m.size), (Some(7), Some(4000)));
        assert_eq!(m.media_key.as_deref(), Some(&[9u8; 32][..]));
        assert!(
            media(&wa::Message {
                conversation: Some("x".into()),
                ..Default::default()
            })
            .is_none()
        );
    }

    #[test]
    fn reply_round_trip() {
        let own = vec!["4911@s.whatsapp.net".to_owned()];
        let msg = reply_message("yes", "Q1", Some("4911:2@s.whatsapp.net"), Some("lunch?"));
        let q = quote(&msg, &own).unwrap();
        assert_eq!(q.id, "Q1");
        assert_eq!(q.sender.as_deref(), Some(ME));
        assert_eq!(q.preview.as_deref(), Some("lunch?"));
        assert_eq!(
            classify(&msg),
            Some((MessageKind::Text, Some("yes".into())))
        );
        assert!(quote(&forwarded_text("x"), &own).is_none());
    }

    #[test]
    fn hidden_chats_and_devices() {
        assert!(is_hidden_chat("status@broadcast"));
        assert!(is_hidden_chat("1203@newsletter"));
        assert!(!is_hidden_chat("1203@g.us"));
        assert_eq!(strip_device("491:12@s.whatsapp.net"), "491@s.whatsapp.net");
        assert_eq!(strip_device("88@lid"), "88@lid");
    }
}
