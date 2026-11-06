//! On-disk layout. All directories are created with mode 0700 and all files
//! Courier writes itself with mode 0600.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone)]
pub struct Paths {
    /// `$XDG_DATA_HOME/courier`: the saved session.
    pub data: PathBuf,
    /// Per-user tmpfs (`$XDG_RUNTIME_DIR/courier`): ephemeral sessions.
    pub runtime: PathBuf,
    /// `$XDG_CACHE_HOME/courier`: profile photos of the saved session.
    pub cache: PathBuf,
}

/// The files of one store set (saved or ephemeral).
#[derive(Debug, Clone)]
pub struct StoreFiles {
    pub dir: PathBuf,
    pub session_db: PathBuf,
    pub chats_db: PathBuf,
}

impl StoreFiles {
    fn in_dir(dir: PathBuf) -> Self {
        Self {
            session_db: dir.join("session.db"),
            chats_db: dir.join("chats.db"),
            dir,
        }
    }

    pub fn exist(&self) -> bool {
        self.session_db.exists() || self.chats_db.exists()
    }

    /// Delete both databases and their WAL/SHM side files.
    pub fn wipe(&self) {
        for db in [&self.session_db, &self.chats_db] {
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let mut name = db.as_os_str().to_owned();
                name.push(suffix);
                match fs::remove_file(PathBuf::from(name)) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => tracing::warn!(error = %e, "could not delete a store file"),
                }
            }
        }
    }
}

impl Paths {
    pub fn saved(&self) -> StoreFiles {
        StoreFiles::in_dir(self.data.clone())
    }

    pub fn ephemeral(&self) -> StoreFiles {
        StoreFiles::in_dir(self.runtime.clone())
    }

    pub fn salt(&self) -> PathBuf {
        self.data.join("key.salt")
    }

    /// Attachment cache. An ephemeral session keeps its files on tmpfs.
    pub fn media(&self, ephemeral: bool) -> PathBuf {
        if ephemeral {
            self.runtime.join("media")
        } else {
            self.cache.join("media")
        }
    }

    /// Profile photo cache. An ephemeral session keeps its photos on tmpfs.
    pub fn avatars(&self, ephemeral: bool) -> PathBuf {
        if ephemeral {
            self.runtime.join("avatars")
        } else {
            self.cache.join("avatars")
        }
    }
}

pub fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Create (or replace) a file readable only by the owner.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        ensure_private_dir(dir)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Tighten database files SQLite created with the process umask.
pub fn restrict_files(files: &StoreFiles) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for db in [&files.session_db, &files.chats_db] {
            for suffix in ["", "-wal", "-shm"] {
                let mut name = db.as_os_str().to_owned();
                name.push(suffix);
                let _ = fs::set_permissions(PathBuf::from(name), fs::Permissions::from_mode(0o600));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = files;
}
