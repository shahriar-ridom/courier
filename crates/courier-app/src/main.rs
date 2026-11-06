//! Courier: native Linux WhatsApp client.
//!
//! GTK/WebKit shell around the GTK-free messaging core (`courier-core`).
//! See ARCHITECTURE.md.

mod bridge;
mod config;
mod desktop;
mod scheme;
mod shell;
mod tray;

use adw::prelude::*;
use gtk::{gio, glib};
use std::{cell::RefCell, rc::Rc};
use webkit::prelude::*;

pub const APP_ID: &str = "io.github.courier.Courier";
pub const APP_DIR: &str = "courier";

const STYLE: &str = include_str!("style.css");

fn init_logging() {
    use tracing_subscriber::{EnvFilter, fmt};
    let filter = EnvFilter::try_from_env("COURIER_LOG")
        .unwrap_or_else(|_| EnvFilter::new("courier=info,warn"));
    fmt().with_env_filter(filter).with_target(false).init();
}

fn main() -> glib::ExitCode {
    init_logging();

    let mut args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version") {
        println!("courier {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }
    let start_hidden = args.iter().any(|a| a == "--background");
    args.retain(|a| a != "--background");

    let app = adw::Application::builder().application_id(APP_ID).build();
    let shell: Rc<RefCell<Option<Rc<shell::Shell>>>> = Rc::default();

    app.connect_startup(|_| {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(STYLE);
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            // Uninstalled runs: find the icon in the source tree.
            let dev_icons = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/icons");
            gtk::IconTheme::for_display(&display).add_search_path(dev_icons);
        }
    });

    let core_thread: Rc<RefCell<Option<courier_core::CoreThread>>> = Rc::default();
    let first_activation = std::cell::Cell::new(true);
    let slot = shell.clone();
    let core_slot = core_thread.clone();
    app.connect_activate(move |app| {
        if let Some(existing) = slot.borrow().as_ref() {
            existing.present();
            return;
        }
        let s = shell::Shell::new(app, config::Config::load());
        install_actions(app, &s);
        *core_slot.borrow_mut() = start_core(&s);
        let has_tray = start_tray(&s);
        if !(first_activation.replace(false) && start_hidden && has_tray) {
            s.present();
        }
        *slot.borrow_mut() = Some(s);
    });

    // Flush the session store before the process exits. Bounded, so quitting
    // never hangs on a dead network.
    app.connect_shutdown(move |_| {
        if let Some(core) = core_thread.borrow_mut().take() {
            core.shutdown(std::time::Duration::from_secs(5));
        }
    });

    app.run_with_args(&args)
}

fn start_core(shell: &Rc<shell::Shell>) -> Option<courier_core::CoreThread> {
    let paths = courier_core::Paths {
        data: glib::user_data_dir().join(APP_DIR),
        runtime: glib::user_runtime_dir().join(APP_DIR),
    };
    let (thread, events) = match courier_core::start(paths) {
        Ok(started) => started,
        Err(e) => {
            tracing::error!(error = %e, "messaging core failed to start");
            return None;
        }
    };
    shell.set_core(thread.handle());
    let weak = Rc::downgrade(shell);
    glib::spawn_future_local(async move {
        while let Ok(event) = events.recv().await {
            let Some(shell) = weak.upgrade() else { break };
            shell.core_event(event);
        }
    });
    Some(thread)
}

fn start_tray(shell: &Rc<shell::Shell>) -> bool {
    let (tx, rx) = async_channel::unbounded();
    let icon_path = if cfg!(debug_assertions) {
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/icons").to_owned()
    } else {
        String::new()
    };
    let handle = tray::spawn(tx, icon_path);
    let available = handle.is_some();
    shell.set_tray(handle);
    if available {
        let weak = Rc::downgrade(shell);
        glib::spawn_future_local(async move {
            while let Ok(cmd) = rx.recv().await {
                let Some(shell) = weak.upgrade() else { break };
                match cmd {
                    tray::TrayCmd::Toggle => shell.toggle_visible(),
                    tray::TrayCmd::Show => shell.present(),
                    tray::TrayCmd::Quit => shell.quit(),
                }
            }
        });
    }
    available
}

fn install_actions(app: &adw::Application, shell: &Rc<shell::Shell>) {
    let add = |name: &str, accels: &[&str], f: Box<dyn Fn(&shell::Shell)>| {
        let action = gio::SimpleAction::new(name, None);
        let weak = Rc::downgrade(shell);
        action.connect_activate(move |_, _| {
            if let Some(shell) = weak.upgrade() {
                f(&shell);
            }
        });
        app.add_action(&action);
        if !accels.is_empty() {
            app.set_accels_for_action(&format!("app.{name}"), accels);
        }
    };
    add("quit", &["<Control>q"], Box::new(|s| s.quit()));
    add(
        "close-window",
        &["<Control>w"],
        Box::new(|s| s.window.close()),
    );
    add(
        "reload",
        &["<Control>r", "F5"],
        Box::new(|s| s.web.load_uri(scheme::HOME)),
    );
    add(
        "zoom-in",
        &["<Control>plus", "<Control>equal", "<Control>KP_Add"],
        Box::new(|s| s.zoom_by(0.1)),
    );
    add(
        "zoom-out",
        &["<Control>minus", "<Control>KP_Subtract"],
        Box::new(|s| s.zoom_by(-0.1)),
    );
    add(
        "zoom-reset",
        &["<Control>0", "<Control>KP_0"],
        Box::new(|s| s.zoom_reset()),
    );
    add(
        "fullscreen",
        &["F11"],
        Box::new(|s| s.window.set_fullscreened(!s.window.is_fullscreen())),
    );
    add(
        "preferences",
        &["<Control>comma"],
        Box::new(|s| {
            s.present();
            s.web.load_uri(&format!("{}#settings", scheme::HOME));
        }),
    );
    add("about", &[], Box::new(show_about));
}

fn show_about(shell: &shell::Shell) {
    let about = adw::AboutDialog::builder()
        .application_name("Courier")
        .application_icon(APP_ID)
        .version(env!("CARGO_PKG_VERSION"))
        .comments("A native Linux client for WhatsApp.\n\nUnofficial. Not affiliated with WhatsApp or Meta.")
        .license_type(gtk::License::MitX11)
        .build();
    about.present(Some(&shell.window));
}
