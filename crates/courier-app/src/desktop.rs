//! Desktop integration helpers: autostart entry, external links, data paths.

use gtk::{gio, glib};
use std::{fs, path::PathBuf};

use crate::{APP_DIR, APP_ID};

const ICON: &[u8] =
    include_bytes!("../../../data/icons/hicolor/256x256/apps/io.github.courier.Courier.png");

/// The one-colour icon for the tray; only its transparency is used.
const TRAY_ICON: &[u8] = include_bytes!("../../../data/icons/tray.png");

/// Courier's icon as a file. Other programs, such as the notification server,
/// only find the themed icon once Courier is installed.
pub fn icon_file() -> Option<PathBuf> {
    static FILE: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    FILE.get_or_init(|| {
        let path = private_dir(glib::user_cache_dir(), "icon").join("courier.png");
        if fs::read(&path).is_ok_and(|old| old == ICON) {
            return Some(path);
        }
        fs::write(&path, ICON)
            .inspect_err(|e| tracing::warn!(error = %e, "could not write the icon"))
            .ok()
            .map(|()| path)
    })
    .clone()
}

/// The icon for notifications sent through GNotification.
pub fn notification_icon() -> gio::Icon {
    match icon_file() {
        Some(path) => gio::FileIcon::new(&gio::File::for_path(path)).into(),
        None => gio::ThemedIcon::new(APP_ID).into(),
    }
}

/// The tray icon drawn in one colour: width, height and ARGB bytes, for each
/// size.
pub fn tray_pixels([r, g, b]: [u8; 3]) -> Vec<(i32, i32, Vec<u8>)> {
    let Ok(full) = gtk::gdk_pixbuf::Pixbuf::from_read(TRAY_ICON) else {
        return Vec::new();
    };
    [24, 48, 96]
        .into_iter()
        .filter_map(|size| {
            let p = full.scale_simple(size, size, gtk::gdk_pixbuf::InterpType::Hyper)?;
            let bytes = p.read_pixel_bytes();
            let (stride, width) = (p.rowstride() as usize, size as usize * 4);
            let argb = bytes
                .chunks(stride)
                .flat_map(|row| row[..width].as_chunks::<4>().0)
                .flat_map(|c| [c[3], r, g, b])
                .collect();
            Some((size, size, argb))
        })
        .collect()
}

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
    let exe = crate::update::launch_path().to_string_lossy();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_pixels_are_argb() {
        let icons = tray_pixels([1, 2, 3]);
        assert_eq!(icons.len(), 3);
        for (w, h, data) in icons {
            assert_eq!(data.len(), (w * h * 4) as usize);
            // See-through corner, a solid shape, one colour throughout.
            let pixels = data.as_chunks::<4>().0;
            assert_eq!(pixels[0][0], 0);
            assert!(pixels.iter().any(|p| p[0] == 255));
            assert!(pixels.iter().all(|p| p[1..] == [1, 2, 3]));
        }
    }
}
