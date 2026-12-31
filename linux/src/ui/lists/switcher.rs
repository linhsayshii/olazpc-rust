//! Ctrl+T: jump to a chat, someone in the contacts, or a command. Hidden chats never appear.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use olaz_core::MentionCandidate;
use olaz_core::conversations::ConversationSummary;

use super::super::parts::column;
use super::super::places::Place;
use super::super::{Ui, icon_button, rows};
use super::entries::MY_CLOUD;
use crate::model::{Mailbox, Model, fold};

const CHATS: usize = 8;
const PEOPLE: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Order {
    Go(Place),
    /// An action of the window that another part adds; not offered while it is missing.
    Run(&'static str),
}

/// Icon, title, keys.
const ORDERS: [(&str, &str, &str, Order); 6] = [
    ("chat-message-new-symbolic", "Đi tới Tin nhắn", "Ctrl+Alt+1", Order::Go(Place::Mail(Mailbox::Inbox))),
    ("mail-unread-symbolic", "Đi tới Chưa đọc", "Ctrl+Alt+3", Order::Go(Place::Mail(Mailbox::Unread))),
    ("system-users-symbolic", "Đi tới Danh bạ", "Ctrl+Alt+5", Order::Go(Place::Page("friends"))),
    ("drive-harddisk-symbolic", "Đi tới zCloud", "Ctrl+Alt+6", Order::Go(Place::Page("zcloud"))),
    ("emblem-system-symbolic", "Mở Cài đặt…", "Ctrl+,", Order::Run("settings")),
    ("dialog-question-symbolic", "Hướng dẫn sử dụng Olaz", "", Order::Run("tour")),
];

enum Goal {
    Chat(ConversationSummary),
    /// Someone or some group of the contacts, perhaps without a chat yet.
    Contact(ConversationSummary),
    Order(usize),
}

/// The headings and what is under them. `offers` tells whether the window has an action.
fn find(model: &Model, query: &str, offers: impl Fn(&str) -> bool) -> Vec<(&'static str, Vec<Goal>)> {
    let query = fold(query);
    let mine = model.self_chat();
    let name = |c: &ConversationSummary| if mine == Some(&c.id) { fold(MY_CLOUD) } else { fold(&c.name) };
    let mut chats: Vec<_> = model.visible().filter(|c| query.is_empty() || name(c).contains(&query)).collect();
    chats.sort_by_key(|c| std::cmp::Reverse(c.preview.as_ref().and_then(|p| p.date_ms)));
    chats.truncate(CHATS);
    let listed: Vec<&str> = chats.iter().map(|c| c.id.as_str()).collect();
    let mut out = Vec::new();
    if !chats.is_empty() {
        let title = if query.is_empty() { "Gần đây" } else { "Cuộc trò chuyện" };
        out.push((title, chats.iter().map(|c| Goal::Chat((*c).clone())).collect()));
    }
    if !query.is_empty() && model.flags.hidden_known {
        let of = |id: &str, name: &str, avatar: &Option<String>, is_group, members| ConversationSummary {
            id: id.to_owned(),
            is_group,
            name: name.to_owned(),
            avatar: avatar.clone(),
            pinned: false,
            members,
            unread: 0,
            preview: None,
        };
        let friends = model.contacts.friends.iter().map(|f| of(&f.id, &f.name, &f.avatar, false, 0));
        let groups = model.contacts.groups.iter().map(|g| of(&g.id, &g.name, &g.avatar, true, g.members));
        let wanted = |c: &ConversationSummary| {
            !listed.contains(&c.id.as_str()) && !model.flags.is_hidden(&c.id) && fold(&c.name).contains(&query)
        };
        let found: Vec<_> = friends.chain(groups).filter(wanted).take(PEOPLE).map(Goal::Contact).collect();
        if !found.is_empty() {
            out.push(("Danh bạ", found));
        }
    }
    let offered = |order: Order| match order {
        Order::Go(_) => true,
        Order::Run(action) => offers(action),
    };
    let orders = ORDERS.iter().enumerate().filter(|(_, o)| offered(o.3) && fold(o.1).contains(&query));
    let orders: Vec<_> = orders.map(|(at, _)| Goal::Order(at)).collect();
    if !orders.is_empty() {
        out.push(("Lệnh", orders));
    }
    out
}

impl Ui {
    pub(super) fn connect_switcher(self: &Rc<Self>) {
        let action = gio::SimpleAction::new("quick-switch", None);
        let weak = Rc::downgrade(self);
        let open: Rc<Cell<bool>> = Rc::default();
        action.connect_activate(move |_, _| {
            if let Some(ui) = weak.upgrade().filter(|_| !open.replace(true)) {
                let open = Rc::clone(&open);
                ui.open_switcher().connect_closed(move |_| open.set(false));
            }
        });
        self.window.add_action(&action);
        if let Some(app) = self.window.application() {
            app.set_accels_for_action("win.quick-switch", &["<Control>t"]);
        }
    }

    fn open_switcher(self: &Rc<Self>) -> adw::Dialog {
        let content = column(0);
        content.add_css_class("olaz");
        content.add_css_class("switcher");
        let field = gtk::Entry::builder().placeholder_text("Đi tới cuộc trò chuyện, người hoặc lệnh").hexpand(true);
        let field = field.build();
        field.update_property(&[gtk::accessible::Property::Label("Đi tới")]);
        let clear = icon_button("edit-clear-symbolic", "Xóa");
        clear.set_visible(false);
        let top = gtk::Box::builder().spacing(10).css_classes(["top"]).build();
        top.append(&gtk::Image::from_icon_name("edit-find-symbolic"));
        top.append(&field);
        top.append(&clear);
        content.append(&top);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Browse).build();
        list.set_activate_on_single_click(true);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&list);
        content.append(&scroll.propagate_natural_height(true).max_content_height(400).vexpand(true).build());
        let foot = rows::label("↑↓  Chọn      ↩  Mở      Esc  Đóng", &["foot", "small", "dim"]);
        content.append(&foot);
        let dialog = adw::Dialog::builder().title("Đi tới").child(&content).content_width(560).build();
        dialog.set_presentation_mode(adw::DialogPresentationMode::Floating);

        let goals: Rc<RefCell<Vec<Option<Goal>>>> = Rc::default();
        let (weak, shown, view, button) = (Rc::downgrade(self), Rc::clone(&goals), list.downgrade(), clear.downgrade());
        let fill = move |query: &str| {
            let (Some(ui), Some(list), Some(clear)) = (weak.upgrade(), view.upgrade(), button.upgrade()) else {
                return;
            };
            clear.set_visible(!query.is_empty());
            ui.fill_switcher(&list, query, &mut shown.borrow_mut());
        };
        fill("");
        field.connect_changed(move |field| fill(&field.text()));
        let text = field.downgrade();
        clear.connect_clicked(move |_| {
            if let Some(field) = text.upgrade() {
                field.set_text("");
                field.grab_focus();
            }
        });
        // The caret stays in the field while the arrows move the choice.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let view = list.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            let step = match key {
                gdk::Key::Down | gdk::Key::KP_Down => 1,
                gdk::Key::Up | gdk::Key::KP_Up => -1,
                _ => return glib::Propagation::Proceed,
            };
            if let Some(list) = view.upgrade() {
                move_choice(&list, step);
            }
            glib::Propagation::Stop
        });
        field.add_controller(keys);
        let view = list.downgrade();
        field.connect_activate(move |_| {
            if let Some(row) = view.upgrade().and_then(|l| l.selected_row()) {
                row.activate();
            }
        });
        let (weak, closing) = (Rc::downgrade(self), dialog.downgrade());
        list.connect_row_activated(move |_, row| {
            let (Some(ui), Some(dialog)) = (weak.upgrade(), closing.upgrade()) else { return };
            let goal = usize::try_from(row.index()).ok().and_then(|at| goals.borrow_mut().get_mut(at)?.take());
            dialog.close();
            if let Some(goal) = goal {
                // After the dialog gave the focus back.
                glib::idle_add_local_once(move || ui.reach(goal));
            }
        });
        dialog.present(Some(&self.window));
        field.grab_focus();
        dialog
    }

    fn fill_switcher(self: &Rc<Self>, list: &gtk::ListBox, query: &str, goals: &mut Vec<Option<Goal>>) {
        list.remove_all();
        goals.clear();
        let model = self.model.borrow();
        let found = find(&model, query, |action| self.window.lookup_action(action).is_some());
        for (title, group) in found {
            let heading = rows::label(title, &["small", "dim", "heading"]);
            list.append(&gtk::ListBoxRow::builder().child(&heading).selectable(false).activatable(false).build());
            goals.push(None);
            for goal in group {
                list.append(&self.switcher_line(&model, &goal));
                goals.push(Some(goal));
            }
        }
        if goals.is_empty() {
            let text = match query.trim() {
                _ if !model.flags.hidden_known => "Đang đồng bộ hội thoại…".to_owned(),
                "" => "Chưa có cuộc trò chuyện".to_owned(),
                query => format!("Không có kết quả cho “{query}”"),
            };
            let none = gtk::Label::builder().label(text).wrap(true).css_classes(["dim", "none"]).build();
            list.append(&gtk::ListBoxRow::builder().child(&none).selectable(false).activatable(false).build());
        }
        move_choice(list, 1);
    }

    fn switcher_line(self: &Rc<Self>, model: &Model, goal: &Goal) -> gtk::ListBoxRow {
        let line = gtk::Box::builder().spacing(10).build();
        let (title, under, unread, keys) = match goal {
            Goal::Order(at) => {
                let (icon, title, keys, _) = ORDERS[*at];
                line.append(&gtk::Image::builder().icon_name(icon).css_classes(["order"]).build());
                (title.to_owned(), String::new(), 0, keys)
            }
            Goal::Chat(c) | Goal::Contact(c) => {
                let mine = model.self_chat() == Some(&c.id);
                line.append(&self.face(c, mine, 28));
                let under = match &c.preview {
                    Some(p) if !p.text.is_empty() => format!("{}{}", if p.from_me { "Bạn: " } else { "" }, p.text),
                    _ if c.is_group && c.members > 0 => format!("{} thành viên", c.members),
                    _ if matches!(goal, Goal::Contact(_)) => if c.is_group { "Nhóm" } else { "Bạn bè" }.to_owned(),
                    _ => String::new(),
                };
                (if mine { MY_CLOUD.to_owned() } else { c.name.clone() }, under, c.unread, "")
            }
        };
        let words = column(0);
        words.set_hexpand(true);
        words.set_valign(gtk::Align::Center);
        for (text, classes) in [(&title, &["name"][..]), (&under, &["small", "dim"])] {
            if !text.is_empty() {
                let label = rows::label(&text.replace('\n', " "), classes);
                label.set_ellipsize(pango::EllipsizeMode::End);
                words.append(&label);
            }
        }
        line.append(&words);
        if unread > 0 {
            line.append(&rows::unread_badge(unread, false));
        }
        if !keys.is_empty() {
            line.append(&rows::label(keys, &["small", "dim"]));
        }
        let row = gtk::ListBoxRow::builder().child(&line).build();
        row.update_property(&[gtk::accessible::Property::Label(&title)]);
        row
    }

    fn reach(self: &Rc<Self>, goal: Goal) {
        match goal {
            Goal::Chat(c) => self.select(&c.id),
            Goal::Contact(c) if c.is_group => {
                if self.model.borrow().conversation(&c.id).is_none() {
                    self.model.borrow_mut().newcomer = Some(c.clone());
                }
                self.select(&c.id);
            }
            Goal::Contact(c) => {
                self.open_person(&MentionCandidate { id: c.id, name: c.name, avatar: c.avatar, is_all: false });
            }
            Goal::Order(at) => match ORDERS[at].3 {
                Order::Go(place) => self.places.go(place),
                Order::Run(action) => gtk::gio::prelude::ActionGroupExt::activate_action(&self.window, action, None),
            },
        }
    }
}

/// To the next row that can be chosen; stays at either end.
fn move_choice(list: &gtk::ListBox, step: i32) {
    let mut at = list.selected_row().map_or(-1, |r| r.index());
    while let Some(row) = list.row_at_index(at + step).filter(|_| at + step >= 0) {
        at += step;
        if row.is_selectable() {
            list.select_row(Some(&row));
            // The list follows only the focus, which stays in the field.
            if let (Some(bar), Some(place)) = (list.adjustment(), row.compute_bounds(list)) {
                let (top, height) = (f64::from(place.y()), f64::from(place.height()));
                bar.clamp_page(top, top + height);
            }
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olaz_core::conversations::ConversationPreview;

    #[test]
    fn newest_chats_then_contacts_then_commands() {
        let mut model = Model::default();
        let chat = |id: &str, name: &str, at: i64| ConversationSummary {
            id: id.into(),
            is_group: false,
            name: name.into(),
            avatar: None,
            pinned: false,
            members: 0,
            unread: 0,
            preview: Some(ConversationPreview { text: "x".into(), date_ms: Some(at), from_me: false }),
        };
        model.conversations = vec![chat("5", "Đi chơi", 1), chat("6", "Đi học", 2), chat("7", "Đi kín", 3)];
        model.flags.hidden_ids.insert("7".into());
        let ids = |model: &Model, query: &str| -> Vec<(&'static str, Vec<String>)> {
            let id = |g: &Goal| match g {
                Goal::Chat(c) | Goal::Contact(c) => c.id.clone(),
                Goal::Order(at) => ORDERS[*at].1.to_owned(),
            };
            let found = find(model, query, |action| action == "settings");
            found.into_iter().map(|(title, goals)| (title, goals.iter().map(id).collect())).collect()
        };
        assert_eq!(ids(&model, "di choi"), []);
        model.flags.hidden_known = true;
        assert_eq!(ids(&model, "di choi"), [("Cuộc trò chuyện", vec!["5".to_owned()])]);
        assert_eq!(ids(&model, "")[0], ("Gần đây", vec!["6".to_owned(), "5".to_owned()]));
        assert_eq!(ids(&model, "")[1].1.len(), 5);
        assert_eq!(ids(&model, "cai dat"), [("Lệnh", vec!["Mở Cài đặt…".to_owned()])]);
        assert_eq!(ids(&model, "huong dan"), []);
    }
}
