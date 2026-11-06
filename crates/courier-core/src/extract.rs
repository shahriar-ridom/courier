//! Turn protocol messages into store rows. Only user-visible content is kept;
//! protocol, reaction, key-distribution and other control messages return `None`.

use courier_ipc::{MessageKind, MessageStatus};
use whatsapp_rust::{
    Jid,
    wacore::proto_helpers::MessageExt,
    waproto::whatsapp::{self as wa, web_message_info::Status},
};

use crate::store::NewMessage;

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

/// Chats that never appear in the list: status updates, broadcast lists,
/// newsletters (channels).
pub fn is_hidden_chat(jid: &str) -> bool {
    jid == "status@broadcast" || jid.ends_with("@broadcast") || jid.ends_with("@newsletter")
}

/// The JID without its device suffix, as a string.
pub fn bare(jid: &Jid) -> String {
    jid.to_non_ad().to_string()
}

/// A live or offline message from the event stream.
pub fn from_live(
    message: &wa::Message,
    info: &whatsapp_rust::types::message::MessageInfo,
) -> Option<NewMessage> {
    let chat = bare(&info.source.chat);
    if is_hidden_chat(&chat) {
        return None;
    }
    let (kind, body) = classify(message)?;
    Some(NewMessage {
        chat,
        id: info.id.to_string(),
        sender: bare(&info.source.sender),
        from_me: info.source.is_from_me,
        ts: info.timestamp.timestamp(),
        kind,
        body,
        status: if info.source.is_from_me {
            MessageStatus::Sent
        } else {
            MessageStatus::None
        },
    })
}

/// A message from a history-sync conversation.
pub fn from_history(chat: &str, own: Option<&str>, web: &wa::WebMessageInfo) -> Option<NewMessage> {
    let key = web.key.as_option()?;
    let id = key.id.clone()?;
    let message = web.message.as_option()?;
    let (kind, body) = classify(message)?;
    let from_me = key.from_me.unwrap_or(false);
    let sender = if from_me {
        own.unwrap_or("me").to_owned()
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
    })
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
    fn hidden_chats_and_devices() {
        assert!(is_hidden_chat("status@broadcast"));
        assert!(is_hidden_chat("1203@newsletter"));
        assert!(!is_hidden_chat("1203@g.us"));
        assert_eq!(strip_device("491:12@s.whatsapp.net"), "491@s.whatsapp.net");
        assert_eq!(strip_device("88@lid"), "88@lid");
    }
}
