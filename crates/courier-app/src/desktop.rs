//! Desktop integration helpers: autostart entry, external links, data paths.

use gtk::{gio, glib};
use std::{fs, path::PathBuf};

use crate::{APP_DIR, APP_ID};

fn autostart_path() -> PathBuf {
    glib::user_config_dir()
        .join("autostart")
        .join(format!("{APP_ID}.desktop"))
}

/// Write or remove `~/.config/autostart/<app-id>.desktop`.
pub fn set_autostart(enabled: bool) -> std::io::Result<()> {
    let path = autostart_path();
    if !enabled {
        return match fs::remove_file(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        };
    }
    let exe = std::env::current_exe()?;
    let exe = exe.to_string_lossy();
    // Desktop Entry Exec quoting: wrap in quotes, escape `"`, `` ` ``, `$` and `\`.
    let quoted: String = exe
        .chars()
        .flat_map(|c| match c {
            '"' | '`' | '$' | '\\' => vec!['\\', c],
            c => vec![c],
        })
        .collect();
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Courier\nExec=\"{quoted}\" --background\n\
         Icon={APP_ID}\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n"
    );
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, entry)
}

/// Hand a link to the user's default handler (portal-aware). Caller validates.
pub fn open_external(uri: &str, parent: Option<&gtk::Window>) {
    gtk::UriLauncher::new(uri).launch(parent, gio::Cancellable::NONE, |res| {
        if let Err(e) = res {
            tracing::warn!(error = %e, "could not open external link");
        }
    });
}

/// Private per-user directory (mode 0700) for WebKit's own storage.
pub fn private_dir(base: PathBuf, leaf: &str) -> PathBuf {
    let dir = base.join(APP_DIR).join(leaf);
    if let Err(e) = fs::create_dir_all(&dir) {
        tracing::error!(error = %e, dir = %dir.display(), "could not create data dir");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    dir
}

/// Unread badge on the launcher icon (Dash to Dock, Plasma task manager,
/// Plank and others implement the Unity LauncherEntry API).
pub fn set_launcher_count(app: &adw::Application, count: u32) {
    use gtk::prelude::*;
    let Some(connection) = app.dbus_connection() else {
        return;
    };
    let props = glib::VariantDict::new(None);
    props.insert("count", i64::from(count));
    props.insert("count-visible", count > 0);
    let params = glib::Variant::tuple_from_iter([
        format!("application://{APP_ID}.desktop").to_variant(),
        props.end(),
    ]);
    if let Err(e) = connection.emit_signal(
        None,
        "/io/github/courier/Courier/launcher",
        "com.canonical.Unity.LauncherEntry",
        "Update",
        Some(&params),
    ) {
        tracing::debug!(error = %e, "launcher badge update failed");
    }
}
