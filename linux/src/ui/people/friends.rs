//! "Bạn bè": everyone by letter, with search.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use olaz_core::messages::{FriendEntry, localized_standard_cmp};

use super::super::parts::{Item, column, item, waiting};
use super::super::places::Place;
use super::super::{Ui, icon_button, rows};
use super::{Page, ago};
use crate::model::fold;

/// A friend and the name to show: my own for them before theirs.
type Named = (FriendEntry, String);

#[derive(Clone, PartialEq)]
enum Line {
    Letter(String),
    Friend(Box<Named>),
}

impl Line {
    fn id(&self) -> &str {
        match self {
            Self::Letter(letter) => letter,
            Self::Friend(friend) => &friend.0.id,
        }
    }
}

pub(super) struct Friends {
    page: Page,
    search: gtk::SearchEntry,
    states: gtk::Stack,
    nothing: adw::StatusPage,
    store: gio::ListStore,
    lines: RefCell<Vec<Line>>,
    /// What `lines` was made of, to sort again only after a change.
    shown: RefCell<Vec<Named>>,
    view: gtk::ListView,
}

impl Friends {
    pub(super) fn new() -> Self {
        let search = gtk::SearchEntry::builder().placeholder_text("Tìm bạn").css_classes(["search"]).build();
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let view = gtk::ListView::builder()
            .model(&gtk::NoSelection::new(Some(store.clone())))
            .single_click_activate(true)
            .css_classes(["friends"])
            .build();
        view.update_property(&[gtk::accessible::Property::Label("Bạn bè")]);
        let loading = column(10);
        loading.set_valign(gtk::Align::Center);
        loading.append(&waiting());
        loading.append(&gtk::Label::builder().label("Đang tải danh sách bạn bè…").css_classes(["dim"]).build());
        let add = gtk::Button::builder().label("Thêm bạn").halign(gtk::Align::Center).css_classes(["pill"]).build();
        add.set_action_name(Some("win.add-friend"));
        let nobody = adw::StatusPage::builder()
            .icon_name("system-users-symbolic")
            .title("Chưa có bạn bè")
            .description("Tìm bạn bằng số điện thoại để gửi lời mời kết bạn.")
            .child(&add)
            .build();
        let nothing = adw::StatusPage::builder().icon_name("edit-find-symbolic").build();
        let states = gtk::Stack::builder().vexpand(true).build();
        states.add_named(&loading, Some("loading"));
        states.add_named(&nobody, Some("nobody"));
        states.add_named(&nothing, Some("nothing"));
        // The list scrolls itself: a scrolled window gives a clamped list view its viewport.
        let clamp = adw::ClampScrollable::builder().maximum_size(720).child(&view).build();
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&clamp).build();
        states.add_named(&scroll, Some("list"));
        let content = column(8);
        let field = adw::Clamp::builder().maximum_size(720).child(&search).css_classes(["search-line"]).build();
        content.append(&field);
        content.append(&states);
        let page = Page::new("Bạn bè", &content);
        for (icon, tip, action) in [
            ("action-unavailable-symbolic", "Tài khoản đã chặn", "win.blocked"),
            ("contact-new-symbolic", "Thêm bạn bằng số điện thoại", "win.add-friend"),
        ] {
            let button = icon_button(icon, tip);
            button.set_action_name(Some(action));
            page.bar.append(&button);
        }
        let (lines, shown) = (RefCell::default(), RefCell::default());
        Self { page, search, states, nothing, store, lines, shown, view }
    }
}

/// By letter, "#" last, and by name within a letter.
fn by_letter(mut friends: Vec<Named>) -> Vec<Line> {
    let section = |f: &Named| if f.0.section.is_empty() { "#".to_owned() } else { f.0.section.clone() };
    friends.sort_by(|a, b| {
        let (x, y) = (section(a), section(b));
        (x == "#", x).cmp(&(y == "#", y)).then_with(|| localized_standard_cmp(&a.0.sort_key, &b.0.sort_key))
    });
    let mut out: Vec<Line> = Vec::with_capacity(friends.len() + 30);
    let mut last = String::new();
    for friend in friends {
        let letter = section(&friend);
        if letter != last {
            out.push(Line::Letter(letter.clone()));
            last = letter;
        }
        out.push(Line::Friend(Box::new(friend)));
    }
    out
}

impl Ui {
    pub(super) fn connect_friends(self: &Rc<Self>) {
        let friends = &self.people.friends;
        let factory = self.factory(|ui, line: &Line| match line {
            Line::Letter(letter) => rows::label(letter, &["letter", "dim"]).upcast(),
            Line::Friend(friend) => ui.friend_row(friend),
        });
        // A letter is not something to click.
        factory.connect_bind(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let friend = item
                .item()
                .and_downcast::<glib::BoxedAnyObject>()
                .is_some_and(|line| matches!(&*line.borrow::<Line>(), Line::Friend(_)));
            item.set_activatable(friend);
            item.set_focusable(friend);
        });
        friends.view.set_factory(Some(&factory));
        let weak = Rc::downgrade(self);
        friends.view.connect_activate(move |_, at| {
            let Some(ui) = weak.upgrade() else { return };
            let line = usize::try_from(at).ok().and_then(|at| ui.people.friends.lines.borrow().get(at).cloned());
            if let Some(Line::Friend(friend)) = line {
                ui.chat_with(&friend.0.id);
            }
        });
        let weak = Rc::downgrade(self);
        friends.search.connect_search_changed(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.refresh_friends();
            }
        });
        let weak = Rc::downgrade(self);
        self.places.add_page("friends", &friends.page.root, move || {
            if let Some(ui) = weak.upgrade() {
                ui.refresh_friends();
                ui.act(olaz_core::Command::RefreshContacts);
            }
        });
    }

    pub(super) fn refresh_friends(self: &Rc<Self>) {
        let friends = &self.people.friends;
        let model = self.model.borrow();
        // Before the hidden chats are known a hidden friend would show up for a moment.
        let known = model.flags.hidden_known;
        let visible = || model.contacts.friends.iter().filter(|f| known && !model.flags.is_hidden(&f.id));
        let count = visible().count();
        self.places.count(Place::Page("friends"), count);
        if self.places.now() != Place::Page("friends") {
            return;
        }
        friends.page.detail.set_label(&format!("{count} bạn bè"));
        let typed = friends.search.text();
        let query = fold(&typed);
        let shown: Vec<Named> = visible()
            .map(|f| (f.clone(), model.alias(&f.id).unwrap_or(&f.name).to_owned()))
            .filter(|(f, name)| {
                query.is_empty()
                    || f.sort_key.contains(&query)
                    || fold(name).contains(&query)
                    || fold(&f.zalo_name).contains(&query)
            })
            .collect();
        let loaded = known && model.contacts.friends_loaded;
        drop(model);
        friends.nothing.set_title(&format!("Không có kết quả cho “{}”", glib::markup_escape_text(typed.trim())));
        friends.states.set_visible_child_name(match () {
            () if !loaded => "loading",
            () if count == 0 => "nobody",
            () if shown.is_empty() => "nothing",
            () => "list",
        });
        if *friends.shown.borrow() != shown {
            friends.shown.replace(shown.clone());
            self.splice(&friends.store, &friends.lines, by_letter(shown), Line::id);
        }
    }

    fn friend_row(self: &Rc<Self>, (friend, name): &Named) -> gtk::Widget {
        let row = gtk::Box::builder().spacing(10).css_classes(["person"]).build();
        let face = gtk::Overlay::builder()
            .child(&rows::avatar(friend.avatar.as_deref(), name, 38, &self.images))
            .valign(gtk::Align::Center)
            .build();
        if friend.online {
            let dot = gtk::Box::builder().css_classes(["online"]).halign(gtk::Align::End).valign(gtk::Align::End);
            face.add_overlay(&dot.build());
        }
        row.append(&face);
        let text = column(0);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        let label = rows::label(name, &["name"]);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&label);
        if let Some(status) = status(friend) {
            text.append(&rows::label(&status, &["small", if friend.online { "active" } else { "dim" }]));
        }
        row.append(&text);
        let menu = icon_button("view-more-symbolic", &format!("Tùy chọn cho {name}"));
        menu.add_css_class("dots");
        let id = friend.id.clone();
        let weak = Rc::downgrade(self);
        menu.connect_clicked(move |button| {
            if let Some(ui) = weak.upgrade() {
                ui.popup(&ui.people.friends.page.root, button, None, ui.friend_items(&id));
            }
        });
        row.append(&menu);
        let click = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_SECONDARY).build();
        let (weak, id) = (Rc::downgrade(self), friend.id.clone());
        click.connect_pressed(move |click, _, x, y| {
            if let (Some(ui), Some(row)) = (weak.upgrade(), click.widget()) {
                click.set_state(gtk::EventSequenceState::Claimed);
                ui.popup(&ui.people.friends.page.root, &row, Some((x, y)), ui.friend_items(&id));
            }
        });
        row.add_controller(click);
        row.upcast()
    }

    fn friend_items(self: &Rc<Self>, id: &str) -> Vec<Item> {
        let (blocked, can_name) = {
            let model = self.model.borrow();
            (model.is_blocked(id), model.can_name(id))
        };
        let with = |run: fn(&Rc<Self>, &str)| {
            let id = id.to_owned();
            move |ui: &Rc<Self>| run(ui, &id)
        };
        let mut out = vec![item("Nhắn tin", with(|ui, id| ui.chat_with(id)))];
        out.push(item("Xem thông tin", with(|ui, id| ui.show_person(id))));
        if can_name {
            out.push(item("Đặt tên gợi nhớ", with(|ui, id| ui.name_person(id))));
        }
        out.push(item("Gọi thoại", with(|ui, id| ui.call_person(id, false))));
        out.push(item("Gọi video", with(|ui, id| ui.call_person(id, true))));
        out.push(if blocked == Some(true) {
            item("Bỏ chặn", with(|ui, id| ui.block(id, &ui.person_name(id), false)))
        } else {
            item("Chặn tin nhắn", with(|ui, id| ui.block(id, &ui.person_name(id), true)))
        });
        if can_name {
            out.push(item("Xóa bạn", with(|ui, id| ui.unfriend(id))));
        }
        out
    }
}

pub(super) fn status(friend: &FriendEntry) -> Option<String> {
    if friend.online {
        return Some("Đang hoạt động".to_owned());
    }
    friend.last_active_ms.map(|at| format!("Truy cập {}", ago(at, crate::now_ms())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friends_stand_under_their_letters() {
        let friend = |id: &str, name: &str, section: &str| {
            let mut f = crate::demo::people::friend(id, name);
            f.section = section.to_owned();
            (f, name.to_owned())
        };
        let lines = by_letter(vec![
            friend("1", "🌸 Hoa", "#"),
            friend("2", "Đức", "D"),
            friend("3", "Bình", "B"),
            friend("4", "Dũng 10", "D"),
            friend("5", "Dũng 9", "D"),
        ]);
        let ids: Vec<&str> = lines.iter().map(Line::id).collect();
        assert_eq!(ids, ["B", "3", "D", "2", "5", "4", "#", "1"]);
    }
}
