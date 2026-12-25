//! StatusNotifierItem tray icon (KDE, GNOME with the AppIndicator extension,
//! wlroots bars). Runs on its own thread; commands reach the GTK main loop
//! over a channel, so the tray never touches GTK objects.

use ksni::{MenuItem, Status, ToolTip, blocking::TrayMethods, menu::StandardItem};

use crate::APP_ID;

#[derive(Debug, Clone, Copy)]
pub enum TrayCmd {
    Toggle,
    Show,
    Quit,
}

pub struct CourierTray {
    tx: async_channel::Sender<TrayCmd>,
    icon_theme_path: String,
    pixels: Vec<ksni::Icon>,
    unread: u32,
}

/// Show the unread total; hosts may highlight the icon while it is non-zero.
pub fn set_unread(handle: &Handle, unread: u32) {
    handle.update(|tray| tray.unread = unread);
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
        APP_ID.into()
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
        APP_ID.into()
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
    let pixels = crate::desktop::icon_pixels()
        .into_iter()
        .map(|(width, height, data)| ksni::Icon {
            width,
            height,
            data,
        })
        .collect();
    match (CourierTray {
        tx,
        icon_theme_path,
        pixels,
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
