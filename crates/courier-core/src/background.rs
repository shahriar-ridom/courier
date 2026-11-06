//! Slow background work while online: names of groups that history sync did
//! not name, and profile photos. Requests are spaced out on purpose: bursts of
//! profile queries are the kind of traffic that gets accounts flagged.

use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use whatsapp_rust::{Client, Jid};

use crate::{
    CoreEvent, now, paths,
    store::{Store, avatar_token},
};

const SPACING: Duration = Duration::from_millis(600);
const IDLE: Duration = Duration::from_secs(15 * 60);
/// Recheck a photo after a week.
const STALE_SECS: i64 = 7 * 24 * 3600;
const MAX_AVATAR_BYTES: u64 = 2 * 1024 * 1024;

pub(crate) async fn run(
    store: Store,
    client: Arc<Client>,
    events: async_channel::Sender<CoreEvent>,
    avatar_dir: PathBuf,
) {
    // Give the first sync a head start; it matters more than photos.
    tokio::time::sleep(Duration::from_secs(5)).await;
    group_names(&store, &client, &events).await;
    if let Err(e) = paths::ensure_private_dir(&avatar_dir) {
        tracing::warn!(error = %e, "avatar cache unavailable");
        return;
    }
    loop {
        let due = match store.avatars_due(now() - STALE_SECS, 25).await {
            Ok(due) => due,
            Err(e) => {
                tracing::warn!(error = %e, "could not list avatars");
                return;
            }
        };
        if due.is_empty() {
            tokio::time::sleep(IDLE).await;
            group_names(&store, &client, &events).await;
            continue;
        }
        for (jid, old) in due {
            tokio::time::sleep(SPACING).await;
            avatar(&store, &client, &events, &avatar_dir, &jid, old.as_deref()).await;
        }
    }
}

async fn group_names(store: &Store, client: &Client, events: &async_channel::Sender<CoreEvent>) {
    let Ok(groups) = store.unnamed_groups(50).await else {
        return;
    };
    for jid in groups {
        tokio::time::sleep(SPACING).await;
        let Ok(parsed) = jid.parse::<Jid>() else {
            continue;
        };
        match client.groups().get_metadata(&parsed).await {
            Ok(meta) => {
                if store
                    .set_chat_name(&jid, &meta.subject)
                    .await
                    .unwrap_or(false)
                    && let Ok(chats) = store.chats(Some(std::slice::from_ref(&jid))).await
                {
                    let _ = events.try_send(CoreEvent::ChatsUpdated(chats));
                }
            }
            // Left or removed groups fail here; stop asking by naming them plainly.
            Err(e) => {
                tracing::debug!(error = %e, "group metadata unavailable");
                let _ = store.set_chat_name(&jid, "Group").await;
            }
        }
    }
}

async fn avatar(
    store: &Store,
    client: &Client,
    events: &async_channel::Sender<CoreEvent>,
    dir: &Path,
    jid: &str,
    old: Option<&str>,
) {
    let Ok(parsed) = jid.parse::<Jid>() else {
        return;
    };
    let file = dir.join(format!("{}.jpg", avatar_token(jid)));
    let picture = match client.contacts().get_profile_picture(&parsed, true).await {
        Ok(p) => p,
        Err(e) => {
            // Keep what we have; try again after the stale window.
            tracing::debug!(error = %e, "profile photo lookup failed");
            let _ = store.set_avatar(jid, old, now()).await;
            return;
        }
    };
    let new_id = match picture {
        Some(pic) if Some(pic.id.as_str()) == old && file.exists() => Some(pic.id),
        Some(pic) => {
            let url = pic.url.clone();
            let dest = file.clone();
            match tokio::task::spawn_blocking(move || download(&url, &dest)).await {
                Ok(Ok(())) => Some(pic.id),
                Ok(Err(e)) => {
                    tracing::debug!(error = %e, "profile photo download failed");
                    old.map(str::to_owned)
                }
                Err(_) => old.map(str::to_owned),
            }
        }
        None => {
            let _ = std::fs::remove_file(&file);
            None
        }
    };
    let changed = new_id.as_deref() != old;
    if store
        .set_avatar(jid, new_id.as_deref(), now())
        .await
        .is_ok()
        && changed
        && let Ok(chats) = store.chats(Some(&[jid.to_owned()])).await
    {
        let _ = events.try_send(CoreEvent::ChatsUpdated(chats));
    }
}

/// Fetch one photo from WhatsApp's CDN. Only https on `*.whatsapp.net`, at most
/// 2 MiB, and only bytes that look like an image are kept.
fn download(url: &str, dest: &Path) -> std::io::Result<()> {
    let host = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .unwrap_or_default();
    if !(host == "whatsapp.net" || host.ends_with(".whatsapp.net")) || host.contains('@') {
        return Err(std::io::Error::other("unexpected photo host"));
    }
    let mut response = ureq::get(url)
        .call()
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_AVATAR_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_AVATAR_BYTES {
        return Err(std::io::Error::other("photo too large"));
    }
    let image = bytes.starts_with(&[0xff, 0xd8, 0xff])
        || bytes.starts_with(b"\x89PNG")
        || (bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP");
    if !image {
        return Err(std::io::Error::other("not an image"));
    }
    let tmp = dest.with_extension("tmp");
    paths::write_private(&tmp, &bytes)?;
    std::fs::rename(tmp, dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_refuses_foreign_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.jpg");
        for url in [
            "http://pps.whatsapp.net/x",
            "https://evil.example/x",
            "https://whatsapp.net.evil.example/x",
            "https://user@pps.whatsapp.net/x",
            "file:///etc/passwd",
        ] {
            assert!(download(url, &dest).is_err(), "{url}");
        }
        assert!(!dest.exists());
    }
}
