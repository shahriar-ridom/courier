//! Screen capture through the xdg-desktop-portal ScreenCast interface.
//!
//! The portal shows its own picker (a monitor or a window) and hands back a
//! PipeWire connection restricted to that one stream. Courier never sees
//! the screen without that dialog. Spoken over GDBus directly: four calls
//! and one signal do not justify another dependency.

use gtk::{gio, glib, prelude::*};
use std::os::fd::OwnedFd;

const BUS: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SCREENCAST: &str = "org.freedesktop.portal.ScreenCast";
/// Source types: monitors and windows.
const SOURCES: u32 = 1 | 2;
/// Draw the pointer into the stream.
const CURSOR_EMBEDDED: u32 = 2;

/// One granted screen stream. The PipeWire connection lives as long as `fd`.
pub struct Cast {
    fd: OwnedFd,
    /// PipeWire node of the stream on that connection.
    node: u32,
    session: Session,
}

impl Cast {
    /// The session to close when sharing ends, the PipeWire connection, and
    /// the stream's node on it.
    pub fn into_parts(self) -> (Session, OwnedFd, u32) {
        (self.session, self.fd, self.node)
    }
}

/// The portal's side of a screen share.
pub struct Session {
    path: String,
    bus: gio::DBusConnection,
}

impl Session {
    /// End the session; the compositor stops capturing.
    pub fn close(self) {
        close(&self.bus, &self.path);
    }
}

fn close(bus: &gio::DBusConnection, session: &str) {
    bus.call(
        Some(BUS),
        session,
        "org.freedesktop.portal.Session",
        "Close",
        None,
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
        |_| {},
    );
}

fn token() -> String {
    format!("courier{}", glib::random_int())
}

fn failed(what: &str, e: impl std::fmt::Display) -> String {
    tracing::warn!(error = %e, "screen cast: {what} failed");
    "Screen sharing isn't available on this desktop.".to_owned()
}

/// Call a portal method that answers through a `Request` object. `Ok(None)`
/// means the user dismissed the dialog.
async fn request(
    bus: &gio::DBusConnection,
    method: &str,
    leading: Vec<glib::Variant>,
    options: glib::VariantDict,
) -> Result<Option<glib::VariantDict>, String> {
    let handle = token();
    options.insert("handle_token", handle.as_str());
    // The request path is fixed by the caller's bus name and the token, so
    // the subscription can exist before the call and cannot miss the answer.
    let sender = bus
        .unique_name()
        .map(|n| n.trim_start_matches(':').replace('.', "_"))
        .ok_or_else(|| failed(method, "no bus name"))?;
    let path = format!("{PATH}/request/{sender}/{handle}");
    let (tx, rx) = async_channel::bounded(1);
    let _subscription = bus.subscribe_to_signal(
        Some(BUS),
        Some("org.freedesktop.portal.Request"),
        Some("Response"),
        Some(&path),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let _ = tx.try_send(signal.parameters.clone());
        },
    );
    let mut args = leading;
    args.push(options.end());
    bus.call_future(
        Some(BUS),
        PATH,
        SCREENCAST,
        method,
        Some(&glib::Variant::tuple_from_iter(args)),
        None,
        gio::DBusCallFlags::NONE,
        -1,
    )
    .await
    .map_err(|e| failed(method, e))?;
    let answer = rx.recv().await.map_err(|e| failed(method, e))?;
    let (code, results) = answer
        .get::<(u32, glib::VariantDict)>()
        .ok_or_else(|| failed(method, "unexpected reply"))?;
    match code {
        0 => Ok(Some(results)),
        // 1: the user cancelled. Anything else ended the interaction some other way.
        1 => Ok(None),
        _ => Err(failed(method, "request refused")),
    }
}

/// Ask the user what to share. `Ok(None)` when they cancel.
pub async fn pick() -> Result<Option<Cast>, String> {
    let bus = gio::bus_get_future(gio::BusType::Session)
        .await
        .map_err(|e| failed("bus", e))?;

    let options = glib::VariantDict::new(None);
    options.insert("session_handle_token", token().as_str());
    let Some(created) = request(&bus, "CreateSession", Vec::new(), options).await? else {
        return Ok(None);
    };
    let session = created
        .lookup::<String>("session_handle")
        .ok()
        .flatten()
        .ok_or_else(|| failed("CreateSession", "no session handle"))?;
    let session_path = glib::variant::ObjectPath::try_from(session.clone())
        .map_err(|e| failed("CreateSession", e))?
        .to_variant();

    let cast = async {
        let options = glib::VariantDict::new(None);
        options.insert("types", SOURCES);
        options.insert("multiple", false);
        options.insert("cursor_mode", CURSOR_EMBEDDED);
        if request(&bus, "SelectSources", vec![session_path.clone()], options)
            .await?
            .is_none()
        {
            return Ok(None);
        }
        let Some(started) = request(
            &bus,
            "Start",
            vec![session_path.clone(), "".to_variant()],
            glib::VariantDict::new(None),
        )
        .await?
        else {
            return Ok(None);
        };
        // streams: a(ua{sv}); one entry, because `multiple` is false.
        let node = started
            .lookup_value("streams", None)
            .filter(|s| s.n_children() > 0)
            .and_then(|s| s.child_value(0).child_value(0).get::<u32>())
            .ok_or_else(|| failed("Start", "no stream"))?;

        let (reply, fds) = bus
            .call_with_unix_fd_list_future(
                Some(BUS),
                PATH,
                SCREENCAST,
                "OpenPipeWireRemote",
                Some(&glib::Variant::tuple_from_iter([
                    session_path.clone(),
                    glib::VariantDict::new(None).end(),
                ])),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::UnixFDList::NONE,
            )
            .await
            .map_err(|e| failed("OpenPipeWireRemote", e))?;
        let index = reply
            .try_child_value(0)
            .and_then(|h| h.get::<glib::variant::Handle>())
            .ok_or_else(|| failed("OpenPipeWireRemote", "no handle"))?;
        let fd = fds
            .ok_or_else(|| failed("OpenPipeWireRemote", "no descriptor"))?
            .get(index.0)
            .map_err(|e| failed("OpenPipeWireRemote", e))?;
        Ok(Some((fd, node)))
    }
    .await;

    match cast {
        Ok(Some((fd, node))) => Ok(Some(Cast {
            fd,
            node,
            session: Session { path: session, bus },
        })),
        other => {
            // Cancelled or failed part-way: do not leave the session open.
            close(&bus, &session);
            other.map(|_| None)
        }
    }
}
