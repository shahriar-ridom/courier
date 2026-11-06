//! The application window: an Adwaita frame around a locked-down WebKit view.

use courier_ipc::{Event, Settings, SettingsPatch, validate_external_url};
use gtk::{gdk, gio, glib, prelude::*};
use std::{cell::RefCell, rc::Rc};
use webkit::{
    NavigationPolicyDecision, NavigationType, PolicyDecisionType, WebProcessTerminationReason,
    prelude::*,
};

use crate::{bridge, config::Config, desktop, media, scheme, tray};

pub struct Shell {
    pub app: adw::Application,
    pub window: adw::ApplicationWindow,
    pub web: webkit::WebView,
    context: webkit::WebContext,
    toasts: adw::ToastOverlay,
    config: RefCell<Config>,
    tray: RefCell<Option<tray::Handle>>,
    core: RefCell<Option<courier_core::Core>>,
    unread: std::cell::Cell<u32>,
    inhibit: std::cell::Cell<Option<u32>>,
}

impl Shell {
    pub fn new(app: &adw::Application, config: Config) -> Rc<Self> {
        let context = webkit::WebContext::new();
        context.register_uri_scheme(scheme::SCHEME, scheme::handle);
        context.register_uri_scheme(media::SCHEME, media::handle);
        if let Some(security) = context.security_manager() {
            security.register_uri_scheme_as_secure(scheme::SCHEME);
            security.register_uri_scheme_as_secure(media::SCHEME);
        }
        context.set_cache_model(webkit::CacheModel::DocumentViewer);

        let session = webkit::NetworkSession::new(
            Some(&desktop::private_dir(glib::user_data_dir(), "webkit").to_string_lossy()),
            Some(&desktop::private_dir(glib::user_cache_dir(), "webkit").to_string_lossy()),
        );

        let settings = webkit::Settings::new();
        settings.set_enable_developer_extras(
            cfg!(debug_assertions) && std::env::var_os("COURIER_DEVTOOLS").is_some(),
        );
        settings.set_javascript_can_open_windows_automatically(false);
        settings.set_enable_back_forward_navigation_gestures(false);
        settings.set_enable_page_cache(false);
        // Not needed until media and calls land; less surface meanwhile.
        settings.set_enable_webrtc(false);
        settings.set_enable_media_stream(false);
        if !config.hardware_acceleration {
            settings.set_hardware_acceleration_policy(webkit::HardwareAccelerationPolicy::Never);
        }

        let manager = webkit::UserContentManager::new();
        let web = webkit::WebView::builder()
            .web_context(&context)
            .network_session(&session)
            .user_content_manager(&manager)
            .settings(&settings)
            .zoom_level(config.zoom)
            .vexpand(true)
            .hexpand(true)
            .build();

        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&web));

        let header = adw::HeaderBar::new();
        header.add_css_class("courier-header");
        header.pack_end(&main_menu_button());

        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&toasts));

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Courier")
            .icon_name(crate::APP_ID)
            .default_width(config.window_width)
            .default_height(config.window_height)
            .maximized(config.maximized)
            .width_request(360)
            .height_request(400)
            .content(&view)
            .build();
        window.add_css_class("courier");

        let shell = Rc::new(Self {
            app: app.clone(),
            window,
            web,
            context,
            toasts,
            config: RefCell::new(config),
            tray: RefCell::new(None),
            core: RefCell::new(None),
            unread: std::cell::Cell::new(0),
            inhibit: std::cell::Cell::new(None),
        });

        bridge::install(&shell, &manager);
        shell.install_drop_target();
        shell.connect_web_signals();
        shell.connect_window_signals();
        shell.apply_appearance();
        shell.apply_spellcheck();
        shell.web.load_uri(scheme::HOME);
        shell
    }

    // ---- Settings -------------------------------------------------------

    pub fn settings(&self) -> Settings {
        self.config
            .borrow()
            .to_settings(self.tray.borrow().is_some())
    }

    pub fn update_settings(&self, patch: &SettingsPatch) -> Settings {
        let changed = self.config.borrow_mut().apply(patch);
        if !changed {
            return self.settings();
        }
        if patch.start_at_login.is_some() {
            let enabled = self.config.borrow().start_at_login;
            if let Err(e) = desktop::set_autostart(enabled) {
                tracing::error!(error = %e, "autostart update failed");
                self.config.borrow_mut().start_at_login = !enabled;
                self.toast(
                    "Couldn't change the login item. Check that ~/.config/autostart is writable.",
                );
            }
        }
        if patch.color_scheme.is_some() {
            self.apply_appearance();
        }
        if patch.zoom.is_some() {
            self.web.set_zoom_level(self.config.borrow().zoom);
        }
        if patch.spell_check.is_some() {
            self.apply_spellcheck();
        }
        self.config.borrow().save();
        let settings = self.settings();
        bridge::emit(&self.web, Event::SettingsChanged(settings.clone()));
        settings
    }

    // ---- Messaging core --------------------------------------------------

    pub fn set_core(&self, core: courier_core::Core) {
        *self.core.borrow_mut() = Some(core);
    }

    pub fn core(&self) -> Option<courier_core::Core> {
        self.core.borrow().clone()
    }

    /// Forward a core event to the page, the tray and the launcher.
    pub fn core_event(&self, event: courier_core::CoreEvent) {
        use courier_core::CoreEvent as C;
        let event = match event {
            C::Session(state) => Event::SessionChanged(state),
            C::ChatsUpdated(chats) => Event::ChatsUpdated { chats },
            C::ChatsReset => Event::ChatsReset,
            C::MessagesAdded(messages) => Event::MessagesAdded { messages },
            C::MessagesStatus { chat, ids, status } => Event::MessagesStatus { chat, ids, status },
            C::Unread(count) => {
                self.set_unread(count);
                return;
            }
            C::MessagesUpdated(messages) => Event::MessagesUpdated { messages },
            C::MessagesRemoved { chat, ids } => Event::MessagesRemoved { chat, ids },
            C::Typing {
                chat,
                sender,
                sender_name,
                composing,
            } => Event::ChatTyping {
                chat,
                sender,
                sender_name,
                composing,
            },
            C::Notify(n) => {
                self.notify(&n);
                return;
            }
            C::Call(call) => {
                crate::call_ctl::changed(self, call);
                return;
            }
            C::CallsUpdated => Event::CallsUpdated,
        };
        bridge::emit(&self.web, event);
    }

    fn notification_id(chat: &str) -> String {
        // Opaque per chat, so a newer message replaces the older notification.
        format!("chat-{}", courier_core::store::avatar_token(chat))
    }

    /// A desktop notification for new messages, unless the window is in front.
    fn notify(&self, n: &courier_core::Notification) {
        if self.window.is_active() {
            return;
        }
        let previews = self.config.borrow().message_previews;
        let body = if !previews {
            match n.count {
                1 => "New message".to_owned(),
                c => format!("{c} new messages"),
            }
        } else {
            match (&n.sender_name, n.count) {
                (Some(sender), 1) => format!("{sender}: {}", n.preview),
                (Some(sender), c) => format!("{sender}: {} (+{} more)", n.preview, c - 1),
                (None, 1) => n.preview.clone(),
                (None, c) => format!("{} (+{} more)", n.preview, c - 1),
            }
        };
        let title = if previews {
            n.chat_name.as_str()
        } else {
            "Courier"
        };
        let notification = gio::Notification::new(title);
        notification.set_body(Some(&body));
        notification.set_icon(&gio::ThemedIcon::new(crate::APP_ID));
        let target = n.chat.to_variant();
        notification.set_default_action_and_target_value("app.open-chat", Some(&target));
        notification.add_button_with_target_value("Reply", "app.open-chat", Some(&target));
        notification.add_button_with_target_value("Mark as Read", "app.mark-read", Some(&target));
        self.app
            .send_notification(Some(&Self::notification_id(&n.chat)), &notification);
    }

    pub fn withdraw_notification(&self, chat: &str) {
        self.app.withdraw_notification(&Self::notification_id(chat));
    }

    /// Bring the window up on a chat (notification click).
    pub fn open_chat(&self, chat: &str) {
        self.withdraw_notification(chat);
        self.present();
        bridge::emit(
            &self.web,
            Event::ChatOpen {
                chat: chat.to_owned(),
            },
        );
    }

    fn set_unread(&self, count: u32) {
        if self.unread.replace(count) == count {
            return;
        }
        if let Some(handle) = self.tray.borrow().as_ref() {
            tray::set_unread(handle, count);
        }
        desktop::set_launcher_count(&self.app, count);
    }

    pub fn set_tray(&self, handle: Option<tray::Handle>) {
        if let Some(handle) = &handle {
            tray::set_unread(handle, self.unread.get());
        }
        *self.tray.borrow_mut() = handle;
        bridge::emit(&self.web, Event::SettingsChanged(self.settings()));
    }

    pub fn zoom_by(&self, delta: f64) {
        let zoom = ((self.config.borrow().zoom + delta) * 10.0).round() / 10.0;
        self.update_settings(&SettingsPatch {
            zoom: Some(zoom),
            ..Default::default()
        });
    }

    pub fn zoom_reset(&self) {
        self.update_settings(&SettingsPatch {
            zoom: Some(1.0),
            ..Default::default()
        });
    }

    fn apply_appearance(&self) {
        adw::StyleManager::default().set_color_scheme(self.config.borrow().color_scheme_adw());
        self.sync_theme();
    }

    fn apply_spellcheck(&self) {
        let enabled = self.config.borrow().spell_check;
        self.context.set_spell_checking_enabled(enabled);
        if enabled {
            let langs: Vec<String> = glib::language_names()
                .iter()
                .map(|l| l.to_string())
                .filter(|l| {
                    l.len() >= 2 && l != "C" && l != "POSIX" && !l.contains('.') && !l.contains('@')
                })
                .take(3)
                .collect();
            let refs: Vec<&str> = langs.iter().map(String::as_str).collect();
            self.context.set_spell_checking_languages(&refs);
        }
    }

    /// Tell the page the effective theme and match the view's base color, so
    /// there is no white flash behind the page in dark mode.
    pub fn sync_theme(&self) {
        let style = adw::StyleManager::default();
        let dark = style.is_dark();
        let bg = if dark { "#1b1f1e" } else { "#f6f8f8" };
        if let Ok(rgba) = gdk::RGBA::parse(bg) {
            self.web.set_background_color(&rgba);
        }
        // GTK's `prefers-color-scheme` media query follows the system, not a
        // scheme forced through AdwStyleManager, so style.css keys the dark
        // chrome off this class instead.
        if dark {
            self.window.add_css_class("dark");
        } else {
            self.window.remove_css_class("dark");
        }
        bridge::emit(
            &self.web,
            Event::ThemeChanged {
                dark,
                high_contrast: style.is_high_contrast(),
            },
        );
    }

    // ---- Window lifecycle -------------------------------------------------

    pub fn present(&self) {
        self.window.present();
    }

    pub fn toggle_visible(&self) {
        if self.window.is_visible() && self.window.is_active() {
            self.window.set_visible(false);
        } else {
            self.window.present();
        }
    }

    pub fn quit(&self) {
        self.save_window_state();
        if let Some(handle) = self.tray.borrow_mut().take() {
            handle.shutdown();
        }
        self.app.quit();
    }

    fn save_window_state(&self) {
        let mut config = self.config.borrow_mut();
        config.maximized = self.window.is_maximized();
        if !config.maximized {
            let (w, h) = self.window.default_size();
            config.window_width = w;
            config.window_height = h;
        }
        config.save();
    }

    /// Files dropped anywhere on the window become attachments for the open chat.
    fn install_drop_target(self: &Rc<Self>) {
        let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        // Capture phase: WebKit would otherwise take the drop and try to navigate.
        target.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, value, _, _| {
            let (Some(shell), Ok(list)) = (weak.upgrade(), value.get::<gdk::FileList>()) else {
                return false;
            };
            let files = crate::attach::dropped(&list.files());
            if files.is_empty() {
                return false;
            }
            bridge::emit(&shell.web, Event::MediaDropped { files });
            true
        });
        self.toasts.add_controller(target);
    }

    /// Chosen call devices (microphone, speaker); `None` is the system default.
    pub fn audio_devices(&self) -> (Option<String>, Option<String>) {
        let c = self.config.borrow();
        (c.audio_input.clone(), c.audio_output.clone())
    }

    /// Empty strings return to the default; `None` leaves a choice as it is.
    pub fn select_audio(&self, input: Option<String>, output: Option<String>) {
        let mut c = self.config.borrow_mut();
        if let Some(i) = input {
            c.audio_input = (!i.is_empty()).then_some(i);
        }
        if let Some(o) = output {
            c.audio_output = (!o.is_empty()).then_some(o);
        }
        c.save();
    }

    /// Keep the session from idling or suspending during a call.
    pub fn inhibit_sleep(&self, on: bool) {
        match (on, self.inhibit.get()) {
            (true, None) => {
                let cookie = self.app.inhibit(
                    Some(&self.window),
                    gtk::ApplicationInhibitFlags::SUSPEND | gtk::ApplicationInhibitFlags::IDLE,
                    Some("Call in progress"),
                );
                self.inhibit.set((cookie != 0).then_some(cookie));
            }
            (false, Some(cookie)) => {
                self.app.uninhibit(cookie);
                self.inhibit.set(None);
            }
            _ => {}
        }
    }

    /// A short message over the window (errors from native dialogs, recording).
    pub fn notice(&self, title: &str) {
        self.toast(title);
    }

    fn toast(&self, title: &str) {
        self.toasts.add_toast(adw::Toast::new(title));
    }

    fn connect_window_signals(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.window.connect_close_request(move |window| {
            let Some(shell) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let background =
                shell.config.borrow().run_in_background && shell.tray.borrow().is_some();
            if background {
                shell.save_window_state();
                window.set_visible(false);
                glib::Propagation::Stop
            } else {
                shell.quit();
                glib::Propagation::Proceed
            }
        });

        let weak = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |window| {
            if let Some(shell) = weak.upgrade() {
                bridge::emit(
                    &shell.web,
                    Event::WindowFocus {
                        focused: window.is_active(),
                    },
                );
            }
        });

        let style = adw::StyleManager::default();
        let weak = Rc::downgrade(self);
        style.connect_dark_notify(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.sync_theme();
            }
        });
        let weak = Rc::downgrade(self);
        style.connect_high_contrast_notify(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.sync_theme();
            }
        });
    }

    fn connect_web_signals(self: &Rc<Self>) {
        // Navigation lock: only our own scheme may load in the view. User link
        // clicks to the web go to the system browser; everything else is dropped.
        let weak = Rc::downgrade(self);
        self.web.connect_decide_policy(move |_, decision, kind| {
            let Some(shell) = weak.upgrade() else {
                return false;
            };
            if kind == PolicyDecisionType::Response {
                return false;
            }
            let Some(action) = decision
                .downcast_ref::<NavigationPolicyDecision>()
                .and_then(|d| d.navigation_action())
            else {
                decision.ignore();
                return true;
            };
            let uri = action
                .request()
                .and_then(|r| r.uri())
                .map(|u| u.to_string())
                .unwrap_or_default();
            if kind == PolicyDecisionType::NavigationAction && uri.starts_with(scheme::HOME) {
                decision.use_();
                return true;
            }
            decision.ignore();
            let clicked =
                action.navigation_type() == NavigationType::LinkClicked && action.is_user_gesture();
            if clicked && validate_external_url(&uri).is_ok() {
                desktop::open_external(&uri, Some(shell.window.upcast_ref()));
            } else {
                tracing::warn!(kind = ?kind, "blocked navigation away from the app");
            }
            true
        });

        // New windows are never created; links already go through decide-policy.
        self.web.connect_create(|_, _| None);

        let weak = Rc::downgrade(self);
        self.web.connect_load_changed(move |_, event| {
            if event == webkit::LoadEvent::Finished
                && let Some(shell) = weak.upgrade()
            {
                shell.sync_theme();
                bridge::emit(&shell.web, Event::SettingsChanged(shell.settings()));
                // Keyboard input goes to the page, not the header bar buttons.
                shell.web.grab_focus();
            }
        });

        // A crashed web process never takes the app (or, later, the WhatsApp
        // session) with it: reload the interface and say what happened.
        let weak = Rc::downgrade(self);
        self.web.connect_web_process_terminated(move |web, reason| {
            let Some(shell) = weak.upgrade() else { return };
            tracing::error!(?reason, "web process terminated; reloading interface");
            if reason != WebProcessTerminationReason::TerminatedByApi {
                shell.toast("The interface stopped unexpectedly and was reloaded.");
                web.load_uri(scheme::HOME);
            }
        });

        // No permission is granted to the UI in Phase 1.
        self.web.connect_permission_request(|_, request| {
            request.deny();
            true
        });
    }
}

impl Config {
    fn color_scheme_adw(&self) -> adw::ColorScheme {
        match self.color_scheme {
            courier_ipc::ColorScheme::System => adw::ColorScheme::Default,
            courier_ipc::ColorScheme::Light => adw::ColorScheme::ForceLight,
            courier_ipc::ColorScheme::Dark => adw::ColorScheme::ForceDark,
        }
    }
}

fn main_menu_button() -> gtk::MenuButton {
    let view = gio::Menu::new();
    view.append(Some("Zoom In"), Some("app.zoom-in"));
    view.append(Some("Zoom Out"), Some("app.zoom-out"));
    view.append(Some("Actual Size"), Some("app.zoom-reset"));
    let app = gio::Menu::new();
    app.append(Some("Settings"), Some("app.preferences"));
    app.append(Some("Reload Interface"), Some("app.reload"));
    app.append(Some("About Courier"), Some("app.about"));
    app.append(Some("Quit"), Some("app.quit"));
    let menu = gio::Menu::new();
    menu.append_section(None, &view);
    menu.append_section(None, &app);
    gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&menu)
        .primary(true)
        .tooltip_text("Main Menu")
        .build()
}
