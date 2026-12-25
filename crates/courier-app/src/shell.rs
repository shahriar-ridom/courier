//! The application window: an Adwaita frame around a locked-down WebKit view.

use courier_ipc::{Event, Settings, SettingsPatch, validate_external_url};
use gtk::{gdk, gio, glib, prelude::*};
use std::{cell::RefCell, rc::Rc};
use webkit::{
    NavigationPolicyDecision, NavigationType, PolicyDecisionType, WebProcessTerminationReason,
    prelude::*,
};

use crate::{
    bridge,
    config::Config,
    desktop, media,
    notify::{self, Action, Note, Notifier},
    scheme, tray,
};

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
    notifier: RefCell<Option<Notifier>>,
    inhibit: std::cell::Cell<Option<u32>>,
    /// Call video, under the web view.
    pub stage: crate::call_video::Stage,
    pub updater: crate::update::Updater,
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
        if !config.hardware_acceleration {
            // Without it WebKit draws no backdrop blur, and text would show
            // through the glass. tokens.css makes those surfaces solid.
            manager.add_script(&webkit::UserScript::new(
                "document.documentElement.setAttribute('data-solid', '')",
                webkit::UserContentInjectedFrames::TopFrame,
                webkit::UserScriptInjectionTime::Start,
                &[],
                &[],
            ));
        }
        let web = webkit::WebView::builder()
            .web_context(&context)
            .network_session(&session)
            .user_content_manager(&manager)
            .settings(&settings)
            .zoom_level(config.zoom)
            .vexpand(true)
            .hexpand(true)
            .build();

        // The page is see-through. The window paints the wash behind it, so
        // it runs unbroken under the header bar, and there is no white flash
        // while the page loads.
        web.set_background_color(&gdk::RGBA::TRANSPARENT);

        // Call video is painted natively, below the page. During a video
        // call the stage turns opaque and the page leaves the call screen
        // unpainted, so its controls sit over the picture.
        let stage = crate::call_video::Stage::new();
        let layers = gtk::Overlay::builder().child(stage.widget()).build();
        layers.add_overlay(&web);

        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&layers));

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
            notifier: RefCell::default(),
            inhibit: std::cell::Cell::new(None),
            stage,
            updater: Default::default(),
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

    /// Opaque per chat, so a newer message replaces the older notification.
    /// Reactions have their own, or they would push a message away.
    fn notification_ids(chat: &str) -> [String; 2] {
        let token = courier_core::store::avatar_token(chat);
        [format!("chat-{token}"), format!("reaction-{token}")]
    }

    /// Listen for replies and buttons on notifications.
    pub fn connect_notifications(self: &Rc<Self>) {
        let Some(bus) = self.app.dbus_connection() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let notifier = Notifier::new(bus, move |action| {
            let Some(shell) = weak.upgrade() else { return };
            match action {
                Action::Open { chat, token } => {
                    if let Some(token) = token {
                        shell.window.set_startup_id(&token);
                    }
                    shell.open_chat(&chat);
                }
                Action::Reply { chat, text } => shell.reply(chat, text),
                Action::MarkRead { chat } => shell.mark_read(&chat),
                Action::Unsupported(note) => shell.notify_plainly(&note),
            }
        });
        *self.notifier.borrow_mut() = Some(notifier);
    }

    /// A desktop notification for new messages and reactions, unless the
    /// window is in front.
    fn notify(&self, n: &courier_core::Notification) {
        if self.window.is_active() {
            return;
        }
        let previews = self.config.borrow().message_previews;
        let (title, body) = notify::words(n, previews);
        let [message, reaction] = Self::notification_ids(&n.chat);
        let photo = previews.then(|| media::avatar_file(&n.chat)).flatten();
        self.show_note(Note {
            key: if n.reaction.is_some() {
                reaction
            } else {
                message
            },
            chat: n.chat.clone(),
            title,
            body,
            image: photo.or_else(desktop::icon_file),
            unread: n.reaction.is_none(),
        });
    }

    fn show_note(&self, note: Note) {
        match self.notifier.borrow().as_ref() {
            Some(notifier) => notifier.show(note),
            None => self.notify_plainly(&note),
        }
    }

    /// Without a reply field, "Reply" opens the chat with the cursor in place.
    fn notify_plainly(&self, note: &Note) {
        let notification = gio::Notification::new(&note.title);
        notification.set_body(Some(&note.body));
        notification.set_icon(&match &note.image {
            Some(path) => gio::FileIcon::new(&gio::File::for_path(path)).into(),
            None => desktop::notification_icon(),
        });
        let target = note.chat.to_variant();
        notification.set_default_action_and_target_value("app.open-chat", Some(&target));
        notification.add_button_with_target_value("Reply", "app.open-chat", Some(&target));
        if note.unread {
            notification.add_button_with_target_value(
                "Mark as read",
                "app.mark-read",
                Some(&target),
            );
        }
        self.app.send_notification(Some(&note.key), &notification);
    }

    pub fn withdraw_notification(&self, chat: &str) {
        for id in Self::notification_ids(chat) {
            self.app.withdraw_notification(&id);
            if let Some(notifier) = self.notifier.borrow().as_ref() {
                notifier.withdraw(id);
            }
        }
    }

    pub fn mark_read(&self, chat: &str) {
        self.withdraw_notification(chat);
        let (Some(core), chat) = (self.core(), chat.to_owned()) else {
            return;
        };
        glib::spawn_future_local(async move {
            if let Err(e) = core.mark_read(chat).await {
                tracing::warn!(error = %e, "mark as read from notification failed");
            }
        });
    }

    /// Send what was typed into a notification. If that fails, say so and
    /// give the text back.
    fn reply(self: &Rc<Self>, chat: String, text: String) {
        let weak = Rc::downgrade(self);
        let core = self.core();
        glib::spawn_future_local(async move {
            let result = match core {
                _ if text.len() > courier_ipc::MAX_TEXT_BYTES => Err("It is too long.".to_owned()),
                Some(core) => core
                    .send_text(chat.clone(), text.clone(), None)
                    .await
                    .map_err(|e| e.to_string()),
                None => Err("Courier isn't ready.".to_owned()),
            };
            let Some(shell) = weak.upgrade() else { return };
            match result {
                Ok(_) => shell.mark_read(&chat),
                Err(reason) => {
                    let [key, _] = Self::notification_ids(&chat);
                    shell.show_note(Note {
                        key: format!("{key}-failed"),
                        chat,
                        title: "Your reply wasn't sent".into(),
                        body: format!("{reason}\n“{text}”"),
                        image: desktop::icon_file(),
                        unread: false,
                    });
                }
            }
        });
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

    /// Let the call video show through the page, or cover it again.
    pub fn show_stage(&self, on: bool) {
        if on {
            self.stage.widget().add_css_class("live");
        } else {
            self.stage.widget().remove_css_class("live");
        }
    }

    /// Tell the page the effective theme and the desktop's accent color.
    pub fn sync_theme(&self) {
        let style = adw::StyleManager::default();
        let dark = style.is_dark();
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
                accent: hex(&style.accent_color_rgba()),
            },
        );
    }

    /// Tell the page whether the window has the focus; it marks chats read by it.
    pub fn sync_focus(&self) {
        bridge::emit(
            &self.web,
            Event::WindowFocus {
                focused: self.window.is_active(),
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

    /// Files and pictures dropped anywhere on the window become attachments for
    /// the open chat. Text, and drags that start in Courier, stay with WebKit.
    fn install_drop_target(self: &Rc<Self>) {
        let target = gtk::DropTargetAsync::new(None, gdk::DragAction::COPY);
        // Capture phase: WebKit would otherwise take the drop and try to navigate.
        target.set_propagation_phase(gtk::PropagationPhase::Capture);
        target.connect_accept(|_, drop| {
            drop.drag().is_none() && crate::attach::holds_files(&drop.formats())
        });
        let weak = Rc::downgrade(self);
        let dragging = move |over| {
            if let Some(shell) = weak.upgrade() {
                bridge::emit(&shell.web, Event::MediaDragging { over });
            }
        };
        let entered = dragging.clone();
        target.connect_drag_enter(move |_, _, _, _| {
            entered(true);
            gdk::DragAction::COPY
        });
        target.connect_drag_leave(move |_, _| dragging(false));
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, drop, _, _| {
            let Some(shell) = weak.upgrade() else {
                return false;
            };
            let drop = drop.clone();
            glib::spawn_future_local(async move {
                let files = crate::attach::dropped(&drop).await;
                drop.finish(if files.is_empty() {
                    gdk::DragAction::empty()
                } else {
                    gdk::DragAction::COPY
                });
                bridge::emit(&shell.web, Event::MediaDragging { over: false });
                bridge::emit(&shell.web, Event::MediaDropped { files });
            });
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

    /// Sleep is held off for exactly as long as a call lasts.
    pub fn in_call(&self) -> bool {
        self.inhibit.get().is_some()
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
        self.window.connect_is_active_notify(move |_| {
            if let Some(shell) = weak.upgrade() {
                shell.sync_focus();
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
        style.connect_accent_color_rgba_notify(move |_| {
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

fn hex(c: &gdk::RGBA) -> String {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        byte(c.red()),
        byte(c.green()),
        byte(c.blue())
    )
}

fn main_menu_button() -> gtk::MenuButton {
    let view = gio::Menu::new();
    view.append(Some("Zoom in"), Some("app.zoom-in"));
    view.append(Some("Zoom out"), Some("app.zoom-out"));
    view.append(Some("Actual size"), Some("app.zoom-reset"));
    let app = gio::Menu::new();
    app.append(Some("Settings"), Some("app.preferences"));
    app.append(Some("Reload interface"), Some("app.reload"));
    app.append(Some("About Courier"), Some("app.about"));
    app.append(Some("Quit"), Some("app.quit"));
    let menu = gio::Menu::new();
    menu.append_section(None, &view);
    menu.append_section(None, &app);
    gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&menu)
        .primary(true)
        .tooltip_text("Main menu")
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_is_sent_as_hex() {
        assert_eq!(hex(&gdk::RGBA::new(0.0, 0.5, 1.0, 1.0)), "#0080ff");
    }
}
