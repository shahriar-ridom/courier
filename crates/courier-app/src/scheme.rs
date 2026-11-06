//! `courier-app://app/…` serves the embedded UI from memory.

use gtk::{gio, glib};
use webkit::{URISchemeRequest, URISchemeResponse, soup};

pub const SCHEME: &str = "courier-app";
pub const HOME: &str = "courier-app://app/";

pub struct Asset {
    pub path: &'static str,
    pub mime: &'static str,
    pub bytes: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

/// Mirrors the meta CSP in index.html; the header is authoritative.
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; \
    img-src 'self' data: blob: courier-media:; media-src courier-media:; font-src 'self'; connect-src 'none'; object-src 'none'; \
    base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

pub fn lookup(uri: &str) -> Option<&'static Asset> {
    let parsed = glib::Uri::parse(uri, glib::UriFlags::NONE).ok()?;
    if parsed.scheme() != SCHEME || parsed.host().as_deref() != Some("app") {
        return None;
    }
    let path = parsed.path();
    let path = if path.is_empty() || path == "/" {
        "/index.html"
    } else {
        path.as_str()
    };
    ASSETS.iter().find(|a| a.path == path)
}

pub fn handle(request: &URISchemeRequest) {
    let uri = request.uri().map(|u| u.to_string()).unwrap_or_default();
    let Some(asset) = lookup(&uri) else {
        tracing::debug!(%uri, "asset not found");
        let mut err = glib::Error::new(gio::IOErrorEnum::NotFound, "not found");
        request.finish_error(&mut err);
        return;
    };
    tracing::debug!(path = asset.path, mime = asset.mime, "serving asset");
    let bytes = glib::Bytes::from_static(asset.bytes);
    let stream = gio::MemoryInputStream::from_bytes(&bytes);
    let response = URISchemeResponse::new(&stream, asset.bytes.len() as i64);
    response.set_status(200, None);
    response.set_content_type(asset.mime);
    let headers = soup::MessageHeaders::new(soup::MessageHeadersType::Response);
    // set_http_headers replaces the response headers wholesale, so the
    // content type must be repeated here or nosniff rejects the stylesheet.
    headers.append("Content-Type", asset.mime);
    headers.append("Content-Security-Policy", CSP);
    headers.append("X-Content-Type-Options", "nosniff");
    headers.append("Cross-Origin-Opener-Policy", "same-origin");
    headers.append("Referrer-Policy", "no-referrer");
    response.set_http_headers(headers);
    request.finish_with_response(&response);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_index_and_rejects_foreign() {
        assert_eq!(lookup("courier-app://app/").unwrap().path, "/index.html");
        assert_eq!(
            lookup("courier-app://app/index.html").unwrap().path,
            "/index.html"
        );
        assert!(lookup("courier-app://evil/index.html").is_none());
        assert!(lookup("https://app/index.html").is_none());
        assert!(lookup("courier-app://app/../../etc/passwd").is_none());
    }
}
