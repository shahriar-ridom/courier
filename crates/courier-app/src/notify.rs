//! Desktop notifications with a reply field.
//!
//! GNotification has no text input, so where the notification server offers
//! one (the `inline-reply` capability: Plasma, Quickshell and others) Courier
//! speaks `org.freedesktop.Notifications` itself. Elsewhere the caller gets
//! the note back and shows it through GNotification.

use gtk::{gio, glib, prelude::*};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

const BUS: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// Notifications whose buttons still work; older ones have long gone.
const REMEMBERED: usize = 64;

#[derive(Debug, Clone)]
pub struct Note {
    /// A newer note with the same key replaces the older one.
    pub key: String,
    pub chat: String,
    pub title: String,
    pub body: String,
    /// The chat's photo or Courier's icon.
    pub image: Option<PathBuf>,
    /// Offer "Mark as read".
    pub unread: bool,
}

/// What the user did, or what this server cannot show.
#[derive(Debug)]
pub enum Action {
    Open { chat: String, token: Option<String> },
    Reply { chat: String, text: String },
    MarkRead { chat: String },
    Unsupported(Note),
}

enum Job {
    Show(Note),
    Withdraw(String),
}

struct Shown {
    id: u32,
    key: String,
    chat: String,
    open: bool,
}

struct State {
    bus: gio::DBusConnection,
    shown: RefCell<Vec<Shown>>,
    /// Lets the window take the focus on Wayland; sent just before the action.
    token: RefCell<Option<String>>,
    act: Box<dyn Fn(Action)>,
}

pub struct Notifier {
    jobs: async_channel::Sender<Job>,
    _signals: gio::SignalSubscription,
}

impl Notifier {
    pub fn new(bus: gio::DBusConnection, act: impl Fn(Action) + 'static) -> Self {
        let state = Rc::new(State {
            bus: bus.clone(),
            shown: RefCell::default(),
            token: RefCell::default(),
            act: Box::new(act),
        });
        let weak = Rc::downgrade(&state);
        let signals = bus.subscribe_to_signal(
            Some(BUS),
            Some(BUS),
            None,
            Some(PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let Some(state) = weak.upgrade() {
                    state.signal(signal.signal_name, signal.parameters);
                }
            },
        );
        // One at a time: replacing a note needs the id of the one before it.
        let (jobs, queue) = async_channel::unbounded();
        glib::spawn_future_local(async move {
            while let Ok(job) = queue.recv().await {
                match job {
                    Job::Show(note) => state.show(note).await,
                    Job::Withdraw(key) => state.withdraw(&key).await,
                }
            }
        });
        Self {
            jobs,
            _signals: signals,
        }
    }

    pub fn show(&self, note: Note) {
        let _ = self.jobs.try_send(Job::Show(note));
    }

    pub fn withdraw(&self, key: String) {
        let _ = self.jobs.try_send(Job::Withdraw(key));
    }
}

impl State {
    async fn call(
        &self,
        method: &str,
        args: Option<glib::Variant>,
    ) -> Result<glib::Variant, glib::Error> {
        self.bus
            .call_future(
                Some(BUS),
                PATH,
                BUS,
                method,
                args.as_ref(),
                None,
                gio::DBusCallFlags::NONE,
                5000,
            )
            .await
    }

    async fn show(&self, note: Note) {
        // Asked each time: the server can start late or be replaced.
        let can: Vec<String> = self
            .call("GetCapabilities", None)
            .await
            .ok()
            .and_then(|v| v.child_value(0).get())
            .unwrap_or_default();
        let can = |what: &str| can.iter().any(|c| c == what);
        if !can("inline-reply") {
            (self.act)(Action::Unsupported(note));
            return;
        }
        let body = if can("body-markup") {
            glib::markup_escape_text(&note.body).to_string()
        } else {
            note.body.clone()
        };
        let mut actions = vec!["default", "Open", "inline-reply", "Reply"];
        if note.unread {
            actions.extend(["mark-read", "Mark as read"]);
        }
        let hints = glib::VariantDict::new(None);
        hints.insert("desktop-entry", crate::APP_ID);
        hints.insert("category", "im.received");
        hints.insert("x-kde-reply-placeholder-text", "Reply…");
        hints.insert("x-kde-reply-submit-button-text", "Send");
        if let Some(image) = &note.image {
            hints.insert("image-path", image.to_string_lossy().as_ref());
        }
        let replaces = self
            .shown
            .borrow()
            .iter()
            .find(|s| s.key == note.key && s.open)
            .map_or(0u32, |s| s.id);
        let args = glib::Variant::tuple_from_iter([
            "Courier".to_variant(),
            replaces.to_variant(),
            crate::APP_ID.to_variant(),
            note.title.to_variant(),
            body.to_variant(),
            actions.to_variant(),
            hints.end(),
            (-1i32).to_variant(),
        ]);
        let id = match self.call("Notify", Some(args)).await {
            Ok(v) => v.child_value(0).get::<u32>().unwrap_or(0),
            Err(e) => {
                tracing::warn!(error = %e, "notification failed");
                (self.act)(Action::Unsupported(note));
                return;
            }
        };
        let mut shown = self.shown.borrow_mut();
        shown.retain(|s| s.id != id);
        if shown.len() >= REMEMBERED {
            shown.remove(0);
        }
        shown.push(Shown {
            id,
            key: note.key,
            chat: note.chat,
            open: true,
        });
    }

    async fn withdraw(&self, key: &str) {
        let ids: Vec<u32> = self
            .shown
            .borrow()
            .iter()
            .filter(|s| s.key == key && s.open)
            .map(|s| s.id)
            .collect();
        for id in ids {
            let _ = self
                .call("CloseNotification", Some((id,).to_variant()))
                .await;
        }
    }

    fn signal(&self, name: &str, args: &glib::Variant) {
        // Signals about other apps' notifications arrive here as well.
        let Some(id) = args.try_child_value(0).and_then(|v| v.get::<u32>()) else {
            return;
        };
        let chat = {
            let mut shown = self.shown.borrow_mut();
            let Some(s) = shown.iter_mut().find(|s| s.id == id) else {
                return;
            };
            // Kept after closing: some servers close first and answer after.
            if name == "NotificationClosed" {
                s.open = false;
                return;
            }
            s.chat.clone()
        };
        let text = args.try_child_value(1).and_then(|v| v.get::<String>());
        match (name, text.as_deref()) {
            ("ActivationToken", Some(token)) => {
                *self.token.borrow_mut() = Some(token.to_owned());
            }
            ("NotificationReplied", Some(text)) if !text.trim().is_empty() => {
                (self.act)(Action::Reply {
                    chat,
                    text: text.trim().to_owned(),
                });
            }
            ("ActionInvoked", Some("mark-read")) => (self.act)(Action::MarkRead { chat }),
            ("ActionInvoked", Some("default" | "inline-reply")) => (self.act)(Action::Open {
                chat,
                token: self.token.take(),
            }),
            _ => {}
        }
    }
}

/// Title and body for what the core reports. Without previews nothing says
/// who wrote, or what.
pub fn words(n: &courier_core::Notification, previews: bool) -> (String, String) {
    if !previews {
        let body = match (&n.reaction, n.count) {
            (Some(_), _) => "New reaction to your message".to_owned(),
            (None, 1) => "New message".to_owned(),
            (None, c) => format!("{c} new messages"),
        };
        return ("Courier".to_owned(), body);
    }
    if let Some(emoji) = &n.reaction {
        let reacted = match &n.sender_name {
            Some(name) => format!("{name} reacted {emoji}"),
            None => format!("Reacted {emoji}"),
        };
        // Long messages are cut; this only says which one it was.
        let mut quote: String = n.preview.chars().take(80).collect();
        if quote.len() < n.preview.len() {
            quote.push('…');
        }
        let body = if quote.is_empty() {
            format!("{reacted} to your message")
        } else {
            format!("{reacted} to “{quote}”")
        };
        return (n.chat_name.clone(), body);
    }
    let mut body = match &n.sender_name {
        Some(sender) => format!("{sender}: {}", n.preview),
        None => n.preview.clone(),
    };
    if n.count > 1 {
        body.push_str(&format!(" (+{} more)", n.count - 1));
    }
    (n.chat_name.clone(), body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, time::Duration};

    fn note(
        reaction: Option<&str>,
        sender: Option<&str>,
        count: usize,
    ) -> courier_core::Notification {
        courier_core::Notification {
            chat: "1@g.us".into(),
            chat_name: "Climbing".into(),
            is_group: sender.is_some(),
            sender_name: sender.map(Into::into),
            preview: "See you at eight".into(),
            count,
            reaction: reaction.map(Into::into),
        }
    }

    #[test]
    fn wording_follows_the_preview_setting() {
        let body = |r, s, c, p| words(&note(r, s, c), p).1;
        assert_eq!(
            body(None, Some("Ada"), 3, true),
            "Ada: See you at eight (+2 more)"
        );
        assert_eq!(
            body(Some("😂"), None, 1, true),
            "Reacted 😂 to “See you at eight”"
        );
        assert_eq!(
            body(Some("😂"), Some("Ada"), 1, true),
            "Ada reacted 😂 to “See you at eight”"
        );
        for reaction in [None, Some("😂")] {
            let (title, body) = words(&note(reaction, Some("Ada"), 1), false);
            assert_eq!(title, "Courier");
            assert!(!body.contains("Ada") && !body.contains("eight") && !body.contains('😂'));
        }
    }

    const SERVER: &str = r#"<node><interface name="org.freedesktop.Notifications">
        <method name="GetCapabilities"><arg type="as" direction="out"/></method>
        <method name="CloseNotification"><arg type="u" direction="in"/></method>
        <method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/>
        <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
        <arg type="as" direction="in"/><arg type="a{sv}" direction="in"/><arg type="i" direction="in"/>
        <arg type="u" direction="out"/></method></interface></node>"#;

    /// Against a stand-in server, on a bus of its own:
    /// `dbus-run-session cargo test -p courier replies_come -- --ignored`.
    #[test]
    #[ignore = "run it with dbus-run-session"]
    fn replies_come_back_from_the_server() {
        let context = glib::MainContext::default();
        let _guard = context.acquire().unwrap();
        let connect = || {
            let address =
                gio::dbus_address_get_for_bus_sync(gio::BusType::Session, gio::Cancellable::NONE)
                    .unwrap();
            gio::DBusConnection::for_address_sync(
                &address,
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                    | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                None,
                gio::Cancellable::NONE,
            )
            .unwrap()
        };
        let (server, client) = (connect(), connect());
        let calls: Rc<RefCell<Vec<(String, glib::Variant)>>> = Rc::default();
        let inline = Rc::new(Cell::new(true));
        let (log, offers) = (calls.clone(), inline.clone());
        let info = gio::DBusNodeInfo::for_xml(SERVER).unwrap();
        let _object = server
            .register_object(PATH, &info.lookup_interface(BUS).unwrap())
            .method_call(move |_, _, _, _, method, args, call| {
                log.borrow_mut().push((method.to_owned(), args.clone()));
                let answer = match method {
                    "GetCapabilities" if offers.get() => {
                        Some((vec!["body", "body-markup", "inline-reply"],).to_variant())
                    }
                    "GetCapabilities" => Some((vec!["body"],).to_variant()),
                    "Notify" => Some((7u32,).to_variant()),
                    _ => None,
                };
                call.return_value(answer.as_ref());
            })
            .build()
            .unwrap();
        let named = Rc::new(Cell::new(false));
        let flag = named.clone();
        gio::bus_own_name_on_connection(
            &server,
            BUS,
            gio::BusNameOwnerFlags::NONE,
            move |_, _| flag.set(true),
            |_, _| panic!("name lost"),
        );
        let turn = |done: &dyn Fn() -> bool| {
            let late = Rc::new(Cell::new(false));
            let set = late.clone();
            glib::timeout_add_local_once(Duration::from_secs(3), move || set.set(true));
            while !done() {
                assert!(!late.get(), "timed out");
                context.iteration(true);
            }
        };
        turn(&|| named.get());

        let acts: Rc<RefCell<Vec<Action>>> = Rc::default();
        let seen = acts.clone();
        let notifier = Notifier::new(client, move |a| seen.borrow_mut().push(a));
        let sample = Note {
            key: "chat-1".into(),
            chat: "1@g.us".into(),
            title: "Climbing".into(),
            body: "a < b".into(),
            image: Some("/tmp/x.png".into()),
            unread: true,
        };
        let shown = |n: usize| calls.borrow().iter().filter(|c| c.0 == "Notify").count() == n;
        notifier.show(sample.clone());
        notifier.show(sample.clone());
        turn(&|| shown(2));
        {
            let calls = calls.borrow();
            let sent: Vec<_> = calls.iter().filter(|c| c.0 == "Notify").collect();
            assert_eq!(sent[0].1.child_value(4).str(), Some("a &lt; b"));
            let actions: Vec<String> = sent[0].1.child_value(5).get().unwrap();
            assert!(actions.contains(&"inline-reply".to_owned()));
            // The second replaces the first.
            assert_eq!(sent[0].1.child_value(1).get::<u32>(), Some(0));
            assert_eq!(sent[1].1.child_value(1).get::<u32>(), Some(7));
        }

        let emit = |name: &str, id: u32, text: &str| {
            let args = (id, text).to_variant();
            server
                .emit_signal(None, PATH, BUS, name, Some(&args))
                .unwrap();
        };
        emit("NotificationReplied", 99, "someone else's");
        server
            .emit_signal(
                None,
                PATH,
                BUS,
                "NotificationClosed",
                Some(&(7u32, 2u32).to_variant()),
            )
            .unwrap();
        emit("NotificationReplied", 7, " On my way ");
        emit("NotificationReplied", 7, "  ");
        emit("ActionInvoked", 7, "mark-read");
        emit("ActivationToken", 7, "tok");
        emit("ActionInvoked", 7, "default");
        turn(&|| acts.borrow().len() >= 3);
        assert!(matches!(&acts.borrow()[..], [
            Action::Reply { chat, text },
            Action::MarkRead { .. },
            Action::Open { token: Some(token), .. },
        ] if chat == "1@g.us" && text == "On my way" && token == "tok"));

        // A server without a reply field: the note goes to GNotification.
        inline.set(false);
        notifier.show(sample);
        turn(&|| acts.borrow().len() == 4);
        assert!(matches!(acts.borrow()[3], Action::Unsupported(_)));
        assert!(shown(2));
    }
}
