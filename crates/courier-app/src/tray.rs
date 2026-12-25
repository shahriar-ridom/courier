//! StatusNotifierItem tray icon (KDE, GNOME with the AppIndicator extension,
//! wlroots bars). Runs on its own thread; commands reach the GTK main loop
//! over a channel, so the tray never touches GTK objects.

use gtk::{gio, glib, prelude::*};
use ksni::{MenuItem, Status, ToolTip, blocking::TrayMethods, menu::StandardItem};

use crate::APP_ID;

#[derive(Debug, Clone, Copy)]
pub enum TrayCmd {
    Toggle,
    Show,
    Quit,
}

/// The icon's colour on dark and on light bars.
const LIGHT_INK: [u8; 3] = [0xf2, 0xf2, 0xf2];
const DARK_INK: [u8; 3] = [0x22, 0x22, 0x22];

pub struct CourierTray {
    tx: async_channel::Sender<TrayCmd>,
    icon_theme_path: String,
    /// Empty where the host would show the named icon in its own dark grey.
    icon_name: String,
    pixels: Vec<ksni::Icon>,
    unread: u32,
}

/// Show the unread total; hosts may highlight the icon while it is non-zero.
pub fn set_unread(handle: &Handle, unread: u32) {
    handle.update(|tray| tray.unread = unread);
}

/// GNOME and KDE draw `-symbolic` icons in their panel's text colour. Other
/// bars don't, so they get finished pixels instead of a name.
fn recolours_icons(desktop: &str) -> bool {
    desktop.split(':').any(|d| d == "GNOME" || d == "KDE")
}

/// The portal's `color-scheme`: 1 prefers dark, 2 prefers light, 0 is unset.
/// Bars are mostly dark, so only a clear wish for light gets the dark icon.
fn ink(scheme: u32) -> [u8; 3] {
    if scheme == 2 { DARK_INK } else { LIGHT_INK }
}

fn pixels(ink: [u8; 3]) -> Vec<ksni::Icon> {
    crate::desktop::tray_pixels(ink)
        .into_iter()
        .map(|(width, height, data)| ksni::Icon {
            width,
            height,
            data,
        })
        .collect()
}

/// Keep the icon readable when the system switches between light and dark.
/// Courier's own light or dark setting doesn't matter: the bar ignores it.
pub async fn follow_system_style(bus: gio::DBusConnection, handle: Handle) {
    const BUS: &str = "org.freedesktop.portal.Desktop";
    const PATH: &str = "/org/freedesktop/portal/desktop";
    const SETTINGS: &str = "org.freedesktop.portal.Settings";
    const KEY: (&str, &str) = ("org.freedesktop.appearance", "color-scheme");

    let (tx, rx) = async_channel::unbounded();
    let changes = tx.clone();
    let _subscription = bus.subscribe_to_signal(
        Some(BUS),
        Some(SETTINGS),
        Some("SettingChanged"),
        Some(PATH),
        Some(KEY.0),
        gio::DBusSignalFlags::NONE,
        move |signal| {
            if let Some((_, key, value)) =
                signal.parameters.get::<(String, String, glib::Variant)>()
                && key == KEY.1
                && let Some(scheme) = value.get::<u32>()
            {
                let _ = changes.try_send(scheme);
            }
        },
    );
    match bus
        .call_future(
            Some(BUS),
            PATH,
            SETTINGS,
            "ReadOne",
            Some(&KEY.to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
    {
        Ok(reply) => {
            if let Some(scheme) = reply.get::<(glib::Variant,)>().and_then(|(v,)| v.get()) {
                let _ = tx.try_send(scheme);
            }
        }
        Err(e) => tracing::debug!(error = %e, "no system colour scheme for the tray icon"),
    }
    while let Ok(scheme) = rx.recv().await {
        let drawn = pixels(ink(scheme));
        // `None`: the tray has shut down.
        if handle.update(|tray| tray.pixels = drawn).is_none() {
            break;
        }
    }
}

pub type Handle = ksni::blocking::Handle<CourierTray>;

impl CourierTray {
    fn send(&self, cmd: TrayCmd) {
        // The receiver lives as long as the app; a closed channel means we are quitting.
        let _ = self.tx.try_send(cmd);
    }

    fn item(label: &str, cmd: TrayCmd) -> MenuItem<Self> {
        StandardItem {
            label: label.into(),
            activate: Box::new(move |tray: &mut Self| tray.send(cmd)),
            ..Default::default()
        }
        .into()
    }
}

impl ksni::Tray for CourierTray {
    fn id(&self) -> String {
        APP_ID.into()
    }

    fn title(&self) -> String {
        "Courier".into()
    }

    fn icon_name(&self) -> String {
        self.icon_name.clone()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.pixels.clone()
    }

    fn icon_theme_path(&self) -> String {
        self.icon_theme_path.clone()
    }

    fn status(&self) -> Status {
        if self.unread > 0 {
            Status::NeedsAttention
        } else {
            Status::Active
        }
    }

    fn attention_icon_name(&self) -> String {
        self.icon_name.clone()
    }

    fn attention_icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.pixels.clone()
    }

    fn tool_tip(&self) -> ToolTip {
        let description = match self.unread {
            0 => String::new(),
            1 => "1 unread message".into(),
            n => format!("{n} unread messages"),
        };
        ToolTip {
            title: "Courier".into(),
            description,
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayCmd::Toggle);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            Self::item("Show Courier", TrayCmd::Show),
            MenuItem::Separator,
            Self::item("Quit", TrayCmd::Quit),
        ]
    }
}

/// `None` when no StatusNotifier host is running; closing the window then quits.
pub fn spawn(tx: async_channel::Sender<TrayCmd>, icon_theme_path: String) -> Option<Handle> {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let icon_name = if recolours_icons(&desktop) {
        format!("{APP_ID}-symbolic")
    } else {
        String::new()
    };
    match (CourierTray {
        tx,
        icon_theme_path,
        icon_name,
        pixels: pixels(LIGHT_INK),
        unread: 0,
    })
    .spawn()
    {
        Ok(handle) => Some(handle),
        Err(e) => {
            tracing::info!(error = %e, "no tray host; closing the window will quit");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_suits_the_bar() {
        assert!(recolours_icons("ubuntu:GNOME"));
        assert!(recolours_icons("KDE"));
        assert!(!recolours_icons("Hyprland"));
        assert!(!recolours_icons(""));
        assert_eq!(ink(0), LIGHT_INK);
        assert_eq!(ink(1), LIGHT_INK);
        assert_eq!(ink(2), DARK_INK);
    }

    /// Puts the icon in this desktop's real tray for a while, to look at.
    #[test]
    #[ignore = "needs a desktop with a tray"]
    fn shows_in_the_tray() {
        let (tx, _rx) = async_channel::unbounded();
        let handle = spawn(tx, String::new()).expect("a tray host");
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
        let context = glib::MainContext::default();
        let _guard = context.acquire().unwrap();
        context.spawn_local(follow_system_style(bus, handle.clone()));
        context.block_on(glib::timeout_future_seconds(15));
        handle.shutdown().wait();
    }
}
