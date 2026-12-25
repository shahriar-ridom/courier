//! Native file dialogs and attachment preparation. The page asks; the shell
//! shows the system chooser (portal-aware through GTK) and keeps paths to itself.

use courier_ipc::{MessageKind, PickedFile};
use gtk::{gdk, gdk_pixbuf::Pixbuf, gio, glib, prelude::*};
use std::path::{Path, PathBuf};

use crate::{media, shell::Shell};

/// Let the user choose files to send.
pub async fn pick(shell: &Shell) -> Vec<PickedFile> {
    let dialog = gtk::FileDialog::builder()
        .title("Attach Files")
        .accept_label("Attach")
        .modal(true)
        .build();
    let Ok(files) = dialog.open_multiple_future(Some(&shell.window)).await else {
        return Vec::new(); // dismissed
    };
    (0..files.n_items())
        .filter_map(|i| files.item(i)?.downcast::<gio::File>().ok()?.path())
        .take(32)
        .filter_map(|p| media::register(&p))
        .collect()
}

/// Whether a clipboard or a drag holds files or a picture.
pub fn holds_files(formats: &gdk::ContentFormats) -> bool {
    let formats = formats.clone().union_deserialize_types();
    formats.contains_type(gdk::FileList::static_type())
        || formats.contains_type(gdk::Texture::static_type())
}

/// What the clipboard holds, registered like picked files. A picture that
/// comes along with text (from an office document, say) loses to the text.
pub async fn paste(clipboard: &gdk::Clipboard) -> Vec<PickedFile> {
    let formats = clipboard.formats().union_deserialize_types();
    if formats.contains_type(gdk::FileList::static_type()) {
        let list = clipboard
            .read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT)
            .await;
        let files = register_list(list.ok());
        if !files.is_empty() {
            return files;
        }
    }
    if !formats.contains_type(gdk::Texture::static_type())
        || formats.contains_type(glib::Type::STRING)
    {
        return Vec::new();
    }
    let picture = clipboard.read_texture_future().await.ok().flatten();
    keep_picture(picture, "Pasted picture.png").await
}

/// What was dropped on the window. Browsers give a picture's web address as a
/// "file" with no path, and the picture itself beside it.
pub async fn dropped(drop: &gdk::Drop) -> Vec<PickedFile> {
    let formats = drop.formats().union_deserialize_types();
    if formats.contains_type(gdk::FileList::static_type()) {
        let list = drop
            .read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT)
            .await;
        let files = register_list(list.ok());
        if !files.is_empty() {
            return files;
        }
    }
    if !formats.contains_type(gdk::Texture::static_type()) {
        return Vec::new();
    }
    let picture = drop
        .read_value_future(gdk::Texture::static_type(), glib::Priority::DEFAULT)
        .await
        .ok()
        .and_then(|v| v.get::<gdk::Texture>().ok());
    keep_picture(picture, "Dropped picture.png").await
}

fn register_list(list: Option<glib::Value>) -> Vec<PickedFile> {
    list.and_then(|v| v.get::<gdk::FileList>().ok())
        .map(|l| l.files())
        .unwrap_or_default()
        .iter()
        .filter_map(|f| f.path())
        .take(32)
        .filter_map(|p| media::register(&p))
        .collect()
}

/// Write a picture that is not a file yet to the private runtime folder. It
/// is deleted once sent or removed, and the folder empties at log-out.
async fn keep_picture(picture: Option<gdk::Texture>, name: &str) -> Vec<PickedFile> {
    let Some(picture) = picture else {
        return Vec::new();
    };
    let dir = glib::user_runtime_dir().join(crate::APP_DIR);
    let path = dir.join(format!(
        "picture-{:08x}{:08x}.png",
        glib::random_int(),
        glib::random_int()
    ));
    let target = path.clone();
    // Encoding a large screenshot takes a while; keep it off the main thread.
    let written = gio::spawn_blocking(move || {
        courier_core::paths::ensure_private_dir(&dir).map_err(|e| e.to_string())?;
        courier_core::paths::write_private(&target, &picture.save_to_png_bytes())
            .map_err(|e| e.to_string())
    })
    .await;
    match written {
        Ok(Ok(())) => media::register_temporary(&path, name).into_iter().collect(),
        Ok(Err(error)) => {
            tracing::warn!(error, "couldn't keep the picture");
            Vec::new()
        }
        Err(_) => Vec::new(),
    }
}

/// Dimensions and a small JPEG preview, computed off the main thread.
pub async fn image_preview(path: PathBuf) -> (Option<u32>, Option<u32>, Option<Vec<u8>>) {
    gio::spawn_blocking(move || {
        let dims = Pixbuf::file_info(&path).map(|(_, w, h)| (w as u32, h as u32));
        let thumb = Pixbuf::from_file_at_scale(&path, 100, 100, true)
            .ok()
            .map(|p| p.apply_embedded_orientation().unwrap_or(p))
            .and_then(|p| p.save_to_bufferv("jpeg", &[("quality", "60")]).ok());
        (dims.map(|d| d.0), dims.map(|d| d.1), thumb)
    })
    .await
    .unwrap_or((None, None, None))
}

/// Build the core's send request for a picked file.
pub async fn send_request(
    chat: String,
    picked: media::Picked,
    caption: Option<String>,
    as_document: bool,
) -> courier_core::SendMedia {
    let kind = if as_document {
        MessageKind::Document
    } else {
        picked.kind
    };
    let (width, height, thumb) = if picked.kind == MessageKind::Image {
        image_preview(picked.path.clone()).await
    } else {
        (None, None, None)
    };
    courier_core::SendMedia {
        chat,
        path: picked.path,
        file_name: picked.name,
        mime: picked.mime,
        kind,
        caption,
        thumb,
        width: if kind == MessageKind::Image {
            width
        } else {
            None
        },
        height: if kind == MessageKind::Image {
            height
        } else {
            None
        },
        duration: None,
        voice: false,
    }
}

fn suggested_name(file: &courier_core::MediaFile) -> String {
    if let Some(name) = file.file_name.as_deref().filter(|n| !n.is_empty()) {
        // A sender-chosen name must not carry directories.
        return Path::new(name)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "attachment".into());
    }
    let ext = file
        .path
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .filter(|e| e != "bin")
        .unwrap_or_else(|| "dat".into());
    let stamp = glib::DateTime::now_local()
        .and_then(|d| d.format("%Y-%m-%d %H.%M.%S"))
        .map(|s| s.to_string())
        .unwrap_or_else(|_| "attachment".into());
    format!("Courier {stamp}.{ext}")
}

/// Save a copy through the system chooser, starting in Downloads.
pub async fn save(shell: &Shell, file: courier_core::MediaFile) -> Result<bool, String> {
    let dialog = gtk::FileDialog::builder()
        .title("Save Attachment")
        .accept_label("Save")
        .initial_name(suggested_name(&file))
        .modal(true)
        .build();
    if let Some(downloads) = glib::user_special_dir(glib::UserDirectory::Downloads) {
        dialog.set_initial_folder(Some(&gio::File::for_path(downloads)));
    }
    let Ok(dest) = dialog.save_future(Some(&shell.window)).await else {
        return Ok(false); // dismissed
    };
    gio::File::for_path(&file.path)
        .copy_future(
            &dest,
            gio::FileCopyFlags::OVERWRITE,
            glib::Priority::DEFAULT,
        )
        .0
        .await
        .map(|()| true)
        .map_err(|e| format!("Couldn't save the file: {e}"))
}

/// Open in the default application; unknown types ask which app to use.
pub async fn open(shell: &Shell, file: courier_core::MediaFile) -> Result<(), String> {
    let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&file.path)));
    if file.path.extension().is_none_or(|e| e == "bin") {
        launcher.set_always_ask(true);
    }
    launcher
        .launch_future(Some(&shell.window))
        .await
        .map_err(|e| format!("Couldn't open the file: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a display: `xvfb-run cargo test -p courier pictures_are -- --ignored`.
    #[test]
    #[ignore = "needs a display"]
    fn pictures_are_kept_until_forgotten() {
        gtk::init().unwrap();
        let pixels = glib::Bytes::from_owned(vec![200u8; 4 * 3 * 4]);
        let texture = gdk::MemoryTexture::new(4, 3, gdk::MemoryFormat::R8g8b8a8, &pixels, 16);
        assert!(holds_files(&gdk::ContentFormats::new(&["image/png"])));
        assert!(holds_files(&gdk::ContentFormats::new(&["text/uri-list"])));
        assert!(!holds_files(&gdk::ContentFormats::new(&["text/plain"])));

        let clipboard = gdk::Display::default().unwrap().clipboard();
        let paste = || glib::MainContext::default().block_on(paste(&clipboard));
        clipboard.set_text("just text");
        assert!(paste().is_empty());
        // Office documents offer a picture of the copied text as well.
        clipboard
            .set_content(Some(&gdk::ContentProvider::new_union(&[
                gdk::ContentProvider::for_value(&"text".to_value()),
                gdk::ContentProvider::for_value(&texture.to_value()),
            ])))
            .unwrap();
        assert!(paste().is_empty());

        clipboard.set_texture(&texture);
        let files = paste();
        let [file] = files.as_slice() else {
            panic!("one picture expected");
        };
        assert_eq!(file.name, "Pasted picture.png");
        assert_eq!(file.kind, MessageKind::Image);
        let kept = media::picked(&file.token).unwrap();
        assert_eq!(kept.mime, "image/png");
        assert!(kept.path.exists());
        media::forget(&file.token);
        assert!(!kept.path.exists());

        // A file of the user's own, copied in the file manager, is only
        // forgotten.
        let own = std::env::temp_dir().join(format!("courier-own-{}.txt", std::process::id()));
        std::fs::write(&own, "x").unwrap();
        let list = gdk::FileList::from_array(&[gio::File::for_path(&own)]);
        clipboard
            .set_content(Some(&gdk::ContentProvider::for_value(&list.to_value())))
            .unwrap();
        let files = paste();
        assert_eq!(files.len(), 1);
        media::forget(&files[0].token);
        assert!(own.exists());
        std::fs::remove_file(own).unwrap();
    }

    #[test]
    fn suggested_names_stay_in_the_folder() {
        let f = |name: &str| courier_core::MediaFile {
            path: "/c/abc.pdf".into(),
            mime: None,
            file_name: Some(name.into()),
        };
        assert_eq!(suggested_name(&f("../../.bashrc")), ".bashrc");
        assert_eq!(suggested_name(&f("/etc/passwd")), "passwd");
        assert_eq!(suggested_name(&f("Report.pdf")), "Report.pdf");
        let anon = courier_core::MediaFile {
            path: "/c/abc.jpg".into(),
            mime: None,
            file_name: None,
        };
        assert!(suggested_name(&anon).ends_with(".jpg"));
    }
}
