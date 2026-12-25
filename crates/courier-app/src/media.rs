//! `courier-media://` serves images and files to the page without exposing
//! paths:
//!
//! * `avatar/<16 hex>`: cached profile photos.
//! * `media/<chat>/<message id>/thumb|file`: attachments, through the core,
//!   which downloads the file when it is not cached yet.
//! * `pick/<token>`: preview of a picture chosen for sending.
//!
//! Every part is validated; nothing else resolves.

use courier_ipc::{MessageKind, PickedFile, validate_jid, validate_message_id, validate_token};
use gtk::{gio, glib, prelude::*};
use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use webkit::{URISchemeRequest, URISchemeResponse, soup};

pub const SCHEME: &str = "courier-media";

static AVATAR_DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();
static CORE: OnceLock<courier_core::Core> = OnceLock::new();

/// A file the user picked or dropped, waiting to be sent.
#[derive(Debug, Clone)]
pub struct Picked {
    pub path: PathBuf,
    pub name: String,
    pub mime: String,
    pub kind: MessageKind,
    /// Our own copy of a pasted or dropped picture; deleted once forgotten.
    pub temporary: bool,
}

thread_local! {
    // GTK main thread only: the scheme handler and the bridge both run there.
    static PICKED: RefCell<HashMap<String, Picked>> = RefCell::new(HashMap::new());
}

pub fn set_avatar_dirs(dirs: Vec<PathBuf>) {
    let _ = AVATAR_DIRS.set(dirs);
}

pub fn set_core(core: courier_core::Core) {
    let _ = CORE.set(core);
}

pub fn picked(token: &str) -> Option<Picked> {
    PICKED.with(|p| p.borrow().get(token).cloned())
}

pub fn forget(token: &str) {
    let gone = PICKED.with(|p| p.borrow_mut().remove(token));
    if let Some(file) = gone.filter(|f| f.temporary) {
        let _ = std::fs::remove_file(file.path);
    }
}

fn random_token() -> String {
    let mut bytes = [0u8; 16];
    // GLib's generator is fine for an unguessable handle that never leaves the process.
    for chunk in bytes.chunks_mut(4) {
        chunk.copy_from_slice(&glib::random_int().to_le_bytes());
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Classify a file for sending by its content type.
fn kind_for(mime: &str) -> MessageKind {
    match mime {
        "image/jpeg" | "image/png" | "image/webp" => MessageKind::Image,
        "video/mp4" | "video/3gpp" => MessageKind::Video,
        "audio/ogg" | "audio/mpeg" | "audio/mp4" | "audio/aac" | "audio/amr" | "audio/x-m4a" => {
            MessageKind::Audio
        }
        _ => MessageKind::Document,
    }
}

/// Register a local file for sending and describe it to the page.
pub fn register(path: &Path) -> Option<PickedFile> {
    register_as(path, None)
}

/// Register a file Courier made itself, shown as `name`.
pub fn register_temporary(path: &Path, name: &str) -> Option<PickedFile> {
    register_as(path, Some(name))
}

fn register_as(path: &Path, temporary: Option<&str>) -> Option<PickedFile> {
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let name = match temporary {
        Some(name) => name.to_owned(),
        None => path.file_name()?.to_string_lossy().into_owned(),
    };
    let (content_type, _) = gio::content_type_guess(Some(path), None);
    let mime = gio::content_type_get_mime_type(&content_type)
        .map(|m| m.to_string())
        .unwrap_or_else(|| "application/octet-stream".into());
    let kind = kind_for(&mime);
    let token = random_token();
    let preview = (kind == MessageKind::Image).then(|| format!("{SCHEME}://pick/{token}"));
    PICKED.with(|p| {
        p.borrow_mut().insert(
            token.clone(),
            Picked {
                path: path.to_owned(),
                name: name.clone(),
                mime,
                kind,
                temporary: temporary.is_some(),
            },
        )
    });
    Some(PickedFile {
        token,
        name,
        size: meta.len(),
        kind,
        preview,
    })
}

enum Target {
    Avatar(String),
    Media {
        chat: String,
        id: String,
        thumb: bool,
    },
    Pick(String),
}

fn parse(uri: &str) -> Option<Target> {
    let parsed = glib::Uri::parse(uri, glib::UriFlags::NONE).ok()?;
    if parsed.scheme() != SCHEME {
        return None;
    }
    let path = parsed.path();
    let parts: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
    match (parsed.host().as_deref(), parts.as_slice()) {
        (Some("avatar"), [token])
            if token.len() == 16 && token.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            Some(Target::Avatar((*token).to_owned()))
        }
        (Some("media"), [chat, id, part @ ("thumb" | "file")])
            if validate_jid(chat).is_ok() && validate_message_id(id).is_ok() =>
        {
            Some(Target::Media {
                chat: (*chat).to_owned(),
                id: (*id).to_owned(),
                thumb: *part == "thumb",
            })
        }
        (Some("pick"), [token]) if validate_token(token).is_ok() => {
            Some(Target::Pick((*token).to_owned()))
        }
        _ => None,
    }
}

/// Sniffed image type, for bytes whose origin we do not trust.
fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"\x89PNG") {
        Some("image/png")
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Only media types are served as themselves; anything else is opaque bytes,
/// so a hostile MIME label cannot make the page render a document.
fn safe_mime(mime: Option<&str>) -> String {
    let m = mime
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim();
    let ok = m.split_once('/').is_some_and(|(top, sub)| {
        matches!(top, "image" | "video" | "audio")
            && !sub.is_empty()
            && sub
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
            && sub != "svg+xml"
    });
    if ok {
        m.to_owned()
    } else {
        "application/octet-stream".into()
    }
}

/// The cached profile photo of a chat, for notifications.
pub fn avatar_file(jid: &str) -> Option<PathBuf> {
    let name = format!("{}.jpg", courier_core::store::avatar_token(jid));
    AVATAR_DIRS
        .get()?
        .iter()
        .map(|d| d.join(&name))
        .find(|p| p.is_file())
}

fn fail(request: &URISchemeRequest) {
    let mut err = glib::Error::new(gio::IOErrorEnum::NotFound, "not found");
    request.finish_error(&mut err);
}

fn respond(request: &URISchemeRequest, stream: &impl IsA<gio::InputStream>, len: i64, mime: &str) {
    let response = URISchemeResponse::new(stream, len);
    response.set_status(200, None);
    response.set_content_type(mime);
    let headers = soup::MessageHeaders::new(soup::MessageHeadersType::Response);
    headers.append("Content-Type", mime);
    headers.append("X-Content-Type-Options", "nosniff");
    headers.append("Content-Security-Policy", "default-src 'none'");
    headers.append("Cache-Control", "max-age=86400");
    response.set_http_headers(headers);
    request.finish_with_response(&response);
}

fn respond_bytes(request: &URISchemeRequest, bytes: Vec<u8>, mime: &str) {
    let len = bytes.len() as i64;
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
    respond(request, &stream, len, mime);
}

fn respond_file(request: &URISchemeRequest, path: &Path, mime: &str) {
    let file = gio::File::for_path(path);
    let len = std::fs::metadata(path)
        .map(|m| m.len() as i64)
        .unwrap_or(-1);
    match file.read(gio::Cancellable::NONE) {
        Ok(stream) => respond(request, &stream, len, mime),
        Err(_) => fail(request),
    }
}

pub fn handle(request: &URISchemeRequest) {
    let uri = request.uri().map(|u| u.to_string()).unwrap_or_default();
    match parse(&uri) {
        Some(Target::Avatar(token)) => {
            let found = AVATAR_DIRS.get().and_then(|dirs| {
                dirs.iter()
                    .find_map(|d| std::fs::read(d.join(format!("{token}.jpg"))).ok())
            });
            match found.and_then(|b| image_mime(&b).map(|m| (b, m))) {
                Some((bytes, mime)) => respond_bytes(request, bytes, mime),
                None => fail(request),
            }
        }
        Some(Target::Pick(token)) => match picked(&token) {
            Some(p) if p.kind == MessageKind::Image => {
                respond_file(request, &p.path, &safe_mime(Some(&p.mime)))
            }
            _ => fail(request),
        },
        Some(Target::Media { chat, id, thumb }) => {
            let Some(core) = CORE.get().cloned() else {
                fail(request);
                return;
            };
            let request = request.clone();
            glib::spawn_future_local(async move {
                if thumb {
                    match core.media_thumb(chat, id).await {
                        Ok(Some(bytes)) => match image_mime(&bytes) {
                            Some(mime) => respond_bytes(&request, bytes, mime),
                            None => fail(&request),
                        },
                        _ => fail(&request),
                    }
                } else {
                    match core.media_file(chat, id).await {
                        Ok(f) => respond_file(&request, &f.path, &safe_mime(f.mime.as_deref())),
                        Err(e) => {
                            tracing::debug!(error = %e, "attachment not served");
                            fail(&request);
                        }
                    }
                }
            });
        }
        None => fail(request),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_targets_resolve() {
        assert!(matches!(
            parse("courier-media://avatar/0123456789abcdef?v=1"),
            Some(Target::Avatar(_))
        ));
        assert!(matches!(
            parse("courier-media://media/4917@s.whatsapp.net/3EB0AA/file"),
            Some(Target::Media { thumb: false, .. })
        ));
        assert!(matches!(
            parse("courier-media://pick/0af3"),
            Some(Target::Pick(_))
        ));
        for bad in [
            "courier-media://avatar/../../etc/passwd",
            "courier-media://avatar/0123456789abcdeg",
            "courier-media://media/4917@s.whatsapp.net/3EB0AA/raw",
            "courier-media://media/4917@evil.com/3EB0AA/file",
            "courier-media://media/4917@s.whatsapp.net/../file",
            "courier-media://pick/XYZ",
            "courier-media://other/0123456789abcdef",
            "courier-app://avatar/0123456789abcdef",
        ] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn served_types_are_constrained() {
        assert_eq!(safe_mime(Some("audio/ogg; codecs=opus")), "audio/ogg");
        assert_eq!(safe_mime(Some("text/html")), "application/octet-stream");
        assert_eq!(safe_mime(Some("image/svg+xml")), "application/octet-stream");
        assert_eq!(
            safe_mime(Some("video/mp4\"><x")),
            "application/octet-stream"
        );
        assert_eq!(safe_mime(None), "application/octet-stream");
        assert_eq!(image_mime(&[0xff, 0xd8, 0xff, 0]), Some("image/jpeg"));
        assert_eq!(image_mime(b"<svg"), None);
        assert_eq!(kind_for("image/png"), MessageKind::Image);
        assert_eq!(kind_for("image/gif"), MessageKind::Document);
        assert_eq!(kind_for("application/x-desktop"), MessageKind::Document);
        assert_eq!(kind_for("audio/flac"), MessageKind::Document);
        assert_eq!(kind_for("audio/mpeg"), MessageKind::Audio);
    }
}
