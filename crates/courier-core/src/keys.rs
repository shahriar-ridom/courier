//! Database keys (TD-007).
//!
//! Both SQLite files are SQLCipher databases keyed with one 256-bit raw key.
//! The key comes from one of three places:
//!
//! * Secret Service (`oo7`): a random key stored as item `courier/db-key`.
//! * Passphrase: Argon2id over the passphrase and a random salt kept next to
//!   the databases. Used when no Secret Service exists and the user opts in.
//! * Ephemeral: a random key that lives only in memory.
//!
//! There is no plaintext fallback (SECURITY.md rule 5).

use rand::RngCore;
use std::{collections::HashMap, path::Path, time::Duration};
use zeroize::{Zeroize, Zeroizing};

const KEY_LEN: usize = 32;
const SALT_LEN: usize = 16;
/// Salt file layout: one version byte, then the salt.
const SALT_VERSION: u8 = 1;
/// Argon2id parameters: 64 MiB, 3 passes, 1 lane (OWASP 2023 minimum is 19 MiB, t=2).
const ARGON_M_KIB: u32 = 64 * 1024;
const ARGON_T: u32 = 3;
const ARGON_P: u32 = 1;

const KEYRING_TIMEOUT: Duration = Duration::from_secs(10);
const LABEL: &str = "Courier database key";

fn attributes() -> HashMap<&'static str, &'static str> {
    HashMap::from([
        ("application", "io.github.courier.Courier"),
        ("purpose", "db-key"),
    ])
}

/// A raw database key. Zeroed on drop; never printed.
pub struct DbKey(Zeroizing<[u8; KEY_LEN]>);

impl DbKey {
    pub fn random() -> Self {
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        rand::rng().fill_bytes(key.as_mut());
        Self(key)
    }

    fn from_slice(bytes: &[u8]) -> Option<Self> {
        let array: [u8; KEY_LEN] = bytes.try_into().ok()?;
        Some(Self(Zeroizing::new(array)))
    }

    /// SQLCipher raw-key literal, `"x'<64 hex>'"`, ready for `PRAGMA key = ...`.
    /// The raw form skips SQLCipher's own PBKDF2: the key is already uniform.
    pub fn pragma_value(&self) -> Zeroizing<String> {
        let mut out = Zeroizing::new(String::with_capacity(KEY_LEN * 2 + 5));
        out.push_str("\"x'");
        for b in self.0.iter() {
            out.push(char::from_digit(u32::from(b >> 4), 16).unwrap_or('0'));
            out.push(char::from_digit(u32::from(b & 0xf), 16).unwrap_or('0'));
        }
        out.push_str("'\"");
        out
    }
}

impl std::fmt::Debug for DbKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DbKey(..)")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum KeyringError {
    #[error("no Secret Service is available")]
    Unavailable,
    #[error("the Secret Service refused the request: {0}")]
    Refused(String),
}

/// Open the default collection, bounded so a hung D-Bus activation cannot
/// stall startup.
async fn keyring() -> Result<oo7::Keyring, KeyringError> {
    match tokio::time::timeout(KEYRING_TIMEOUT, oo7::Keyring::new()).await {
        Ok(Ok(keyring)) => {
            // Locked collections prompt the user here (KWallet / GNOME Keyring).
            if let Err(e) = keyring.unlock().await {
                return Err(KeyringError::Refused(e.to_string()));
            }
            Ok(keyring)
        }
        Ok(Err(e)) => {
            tracing::info!(error = %e, "Secret Service not available");
            Err(KeyringError::Unavailable)
        }
        Err(_) => {
            tracing::warn!("Secret Service did not answer within 10 s");
            Err(KeyringError::Unavailable)
        }
    }
}

/// Look up the stored key. `Ok(None)` means the keyring works but holds no key.
pub async fn keyring_load() -> Result<Option<DbKey>, KeyringError> {
    let keyring = keyring().await?;
    let items = keyring
        .search_items(&attributes())
        .await
        .map_err(|e| KeyringError::Refused(e.to_string()))?;
    for item in items {
        let secret = item
            .secret()
            .await
            .map_err(|e| KeyringError::Refused(e.to_string()))?;
        if let Some(key) = DbKey::from_slice(&secret) {
            return Ok(Some(key));
        }
        tracing::warn!("ignoring keyring item with an unexpected length");
    }
    Ok(None)
}

/// Generate a key and store it, replacing any previous one.
pub async fn keyring_create() -> Result<DbKey, KeyringError> {
    let keyring = keyring().await?;
    let key = DbKey::random();
    keyring
        .create_item(LABEL, &attributes(), key.0.to_vec(), true)
        .await
        .map_err(|e| KeyringError::Refused(e.to_string()))?;
    Ok(key)
}

pub async fn keyring_delete() {
    if let Ok(keyring) = keyring().await
        && let Err(e) = keyring.delete(&attributes()).await
    {
        tracing::warn!(error = %e, "could not delete the keyring item");
    }
}

// ---- Passphrase ----------------------------------------------------------

pub fn salt_exists(path: &Path) -> bool {
    path.exists()
}

/// Create a fresh salt file (mode 0600) and derive the key.
pub fn passphrase_create(salt_path: &Path, passphrase: &str) -> std::io::Result<DbKey> {
    let mut salt = [0u8; SALT_LEN];
    rand::rng().fill_bytes(&mut salt);
    let mut file = Vec::with_capacity(SALT_LEN + 1);
    file.push(SALT_VERSION);
    file.extend_from_slice(&salt);
    crate::paths::write_private(salt_path, &file)?;
    derive(passphrase, &salt)
}

/// Derive the key from the stored salt. A wrong passphrase yields a wrong key;
/// opening the database is what detects it.
pub fn passphrase_derive(salt_path: &Path, passphrase: &str) -> std::io::Result<DbKey> {
    let file = std::fs::read(salt_path)?;
    match file.split_first() {
        Some((&SALT_VERSION, salt)) if salt.len() == SALT_LEN => derive(passphrase, salt),
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unrecognised salt file",
        )),
    }
}

fn derive(passphrase: &str, salt: &[u8]) -> std::io::Result<DbKey> {
    let params = argon2::Params::new(ARGON_M_KIB, ARGON_T, ARGON_P, Some(KEY_LEN))
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = [0u8; KEY_LEN];
    let result = argon
        .hash_password_into(passphrase.as_bytes(), salt, &mut out)
        .map_err(|e| std::io::Error::other(e.to_string()));
    let key = DbKey(Zeroizing::new(out));
    out.zeroize();
    result.map(|()| key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pragma_literal_shape() {
        let key = DbKey::from_slice(&[0xab; KEY_LEN]).unwrap();
        let v = key.pragma_value();
        assert_eq!(v.len(), 69);
        assert!(v.starts_with("\"x'abab") && v.ends_with("'\""));
        assert_eq!(format!("{key:?}"), "DbKey(..)");
    }

    #[test]
    fn passphrase_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let salt = dir.path().join("key.salt");
        let a = passphrase_create(&salt, "correct horse").unwrap();
        let b = passphrase_derive(&salt, "correct horse").unwrap();
        let c = passphrase_derive(&salt, "wrong horse").unwrap();
        assert_eq!(*a.0, *b.0);
        assert_ne!(*a.0, *c.0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&salt).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
