//! Native file dialogs and attachment preparation. The page asks; the shell
//! shows the system chooser (portal-aware through GTK) and keeps paths to itself.

use courier_ipc::{MessageKind, PickedFile};
use gtk::{gdk_pixbuf::Pixbuf, gio, glib, prelude::*};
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

/// Files dropped on the window, registered like picked ones.
pub fn dropped(files: &[gio::File]) -> Vec<PickedFile> {
    files
        .iter()
        .filter_map(|f| f.path())
        .take(32)
        .filter_map(|p| media::register(&p))
        .collect()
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
