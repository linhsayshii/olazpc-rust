//! Friends, friend requests, suggestions, strangers, a person's card, my own profile.
//! Wording and behaviour of the Mac's `Contacts*`, `StrangerFolderViews`, `MyProfileSheets`.

mod avatar;
mod card;
mod finder;
mod friends;
mod me;
mod requests;
mod strangers;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use super::parts::{Item, column};
use super::{Ui, rows};

pub(super) struct People {
    friends: friends::Friends,
    requests: requests::Requests,
    pub(super) strangers: strangers::Strangers,
    /// The card of a person on the screen.
    card: RefCell<Option<Rc<card::Card>>>,
    finder: RefCell<Option<Rc<finder::Finder>>>,
    /// The last result of a contacts action that was told.
    notice: Cell<i64>,
    /// Whose suggestions these are: another account may sign in without a restart.
    account: RefCell<String>,
}

impl Default for People {
    fn default() -> Self {
        Self {
            friends: friends::Friends::new(),
            requests: requests::Requests::new(),
            strangers: strangers::Strangers::new(),
            card: RefCell::default(),
            finder: RefCell::default(),
            notice: Cell::new(0),
            account: RefCell::default(),
        }
    }
}

/// A page beside the sidebar: a title with a line under it, and buttons at the end of the bar.
struct Page {
    root: gtk::Box,
    detail: gtk::Label,
    bar: gtk::Box,
}

impl Page {
    fn new(title: &str, content: &impl IsA<gtk::Widget>) -> Self {
        let root = column(0);
        root.add_css_class("chat-pane");
        root.add_css_class("people");
        let bar = gtk::Box::builder().css_classes(["chat-header"]).spacing(8).build();
        let text = column(0);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&rows::label(title, &["title"]));
        let detail = rows::label("", &["subtitle", "dim"]);
        text.append(&detail);
        bar.append(&text);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bar.append(&buttons);
        bar.append(&gtk::WindowControls::new(gtk::PackType::End));
        root.append(&gtk::WindowHandle::builder().child(&bar).build());
        root.append(content);
        Self { root, detail, bar: buttons }
    }
}

/// "5 phút trước", as the Mac's Vietnamese relative dates.
fn ago(at_ms: i64, now_ms: i64) -> String {
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    let seconds = (now_ms - at_ms) / 1000;
    let (count, unit) = match seconds {
        ..MINUTE => return "vừa xong".to_owned(),
        MINUTE..HOUR => (seconds / MINUTE, "phút"),
        HOUR..DAY => (seconds / HOUR, "giờ"),
        _ if seconds < 7 * DAY => (seconds / DAY, "ngày"),
        _ if seconds < 30 * DAY => (seconds / (7 * DAY), "tuần"),
        _ if seconds < 365 * DAY => (seconds / (30 * DAY), "tháng"),
        _ => (seconds / (365 * DAY), "năm"),
    };
    format!("{count} {unit} trước")
}

fn clear(list: &gtk::Box) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

/// Words that may be long, in the middle.
fn centred(text: &str, classes: &[&str]) -> gtk::Label {
    let label = rows::label(text, classes);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_justify(gtk::Justification::Center);
    label.set_xalign(0.5);
    label.set_width_chars(20);
    label.set_max_width_chars(44);
    label
}

/// Shape of what happened only, never a name or a message.
fn note(log: Option<String>) {
    if let Some(log) = log {
        tracing::info!("{log}");
    }
}

impl Ui {
    /// Once, while the window is built: pages, actions, handlers.
    pub(super) fn connect_people(self: &Rc<Self>) {
        self.connect_friends();
        self.connect_requests();
        self.connect_strangers();
        // What has the keyboard in a dialog may go away (a row drawn again): without a focus Escape does nothing.
        self.window.connect_focus_widget_notify(|window| {
            let window = window.downgrade();
            glib::idle_add_local_once(move || {
                if let Some(window) = window.upgrade().filter(|w| RootExt::focus(w).is_none())
                    && let Some(dialog) = window.visible_dialog()
                {
                    dialog.child_focus(gtk::DirectionType::TabForward);
                }
            });
        });
        let person = gio::SimpleAction::new("person", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(self);
        person.connect_activate(move |_, id| {
            if let (Some(ui), Some(id)) = (weak.upgrade(), id.and_then(glib::Variant::get::<String>)) {
                ui.show_person(&id);
            }
        });
        self.window.add_action(&person);
        type Run = fn(&Rc<Ui>);
        let actions: [(&str, Run); 4] = [
            ("add-friend", Self::find_friend),
            ("my-profile", Self::edit_my_profile),
            ("my-qr", Self::show_my_qr),
            ("blocked", Self::show_blocked),
        ];
        for (name, run) in actions {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(ui) = weak.upgrade() {
                    run(&ui);
                }
            });
            self.window.add_action(&action);
        }
    }

    /// After every batch of changes from the core. Compare before drawing: this runs often.
    pub(super) fn refresh_people(self: &Rc<Self>) {
        let (me, notice) = {
            let model = self.model.borrow();
            (model.my_uid(), model.contacts.notice.clone())
        };
        if *self.people.account.borrow() != me {
            self.people.account.replace(me);
            self.people.requests.forget();
            self.people.notice.set(0);
        }
        if let Some(notice) = notice.filter(|n| self.people.notice.replace(n.seq) != n.seq) {
            self.show_toast(&notice.text);
        }
        self.refresh_friends();
        self.refresh_requests();
        self.refresh_blocked();
        self.refresh_card();
        self.refresh_finder();
    }

    /// Opens a menu where the pointer is, or under `at`. It belongs to `page`: a row can be drawn again meanwhile.
    fn popup(
        self: &Rc<Self>,
        page: &gtk::Box,
        at: &impl IsA<gtk::Widget>,
        point: Option<(f64, f64)>,
        items: Vec<Item>,
    ) {
        let (menu, actions) = (gio::Menu::new(), gio::SimpleActionGroup::new());
        for (i, item) in items.into_iter().enumerate() {
            menu.append(Some(&item.title), Some(&format!("menu.{i}")));
            let action = gio::SimpleAction::new(&i.to_string(), None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(ui) = weak.upgrade() {
                    (item.run)(&ui);
                }
            });
            actions.add_action(&action);
        }
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.insert_action_group("menu", Some(&actions));
        popover.set_parent(page);
        popover.set_has_arrow(false);
        let (x, y) = point.unwrap_or((f64::from(at.width()) / 2.0, f64::from(at.height())));
        #[expect(clippy::cast_possible_truncation, reason = "a place on the screen")]
        if let Some(at) = at.compute_point(page, &gtk::graphene::Point::new(x as f32, y as f32)) {
            popover.set_pointing_to(Some(&gdk::Rectangle::new(at.x() as i32, at.y() as i32, 1, 1)));
        }
        popover.connect_closed(|popover| {
            // The chosen action still runs after this signal.
            let popover = popover.clone();
            glib::idle_add_local_once(move || popover.unparent());
        });
        popover.popup();
    }
}

#[cfg(test)]
mod tests {
    use super::ago;

    #[test]
    fn how_long_ago() {
        let now = 1_000 * 86_400_000;
        let told = |seconds: i64| ago(now - seconds * 1000, now);
        assert_eq!(told(59), "vừa xong");
        assert_eq!(told(-500), "vừa xong");
        assert_eq!(told(60), "1 phút trước");
        assert_eq!(told(3 * 3600 + 5), "3 giờ trước");
        assert_eq!(told(86_400), "1 ngày trước");
        assert_eq!(told(8 * 86_400), "1 tuần trước");
        assert_eq!(told(70 * 86_400), "2 tháng trước");
        assert_eq!(told(800 * 86_400), "2 năm trước");
    }
}
