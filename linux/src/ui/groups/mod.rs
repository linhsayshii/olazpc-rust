//! Groups and communities, polls, notes, reminders, the board.
//! Wording and behaviour of the Mac's `CreateGroupSheet`, `GroupAdminSheets`, `CommunitySheets`, `PollViews`, `ReminderViews`.

mod admin;
mod avatar;
mod broadcast;
mod community;
mod create;
mod join;
mod pages;
mod picker;
mod poll_new;
mod polls;
mod reminders;
mod when;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib::VariantTy;
use gtk::{gio, glib};
use olaz_core::broadcast::Quota;
use olaz_core::{Command, GroupRoles};

use super::parts::{Choice, column};
use super::{Ui, rows};

pub(super) use admin::board_polls;
pub(super) use polls::poll_card;

type Draw = Rc<dyn Fn(&Rc<Ui>)>;

#[derive(Default)]
pub(super) struct Groups {
    pages: OnceCell<pages::Pages>,
    /// What to draw again when the model changed, for each open sheet.
    live: RefCell<Vec<(adw::Dialog, Draw)>>,
    /// The open chat and the polls in it the core was asked for.
    watched: RefCell<(String, HashSet<String>)>,
    /// The demo has no store to keep it in.
    demo_quota: Cell<Quota>,
}

/// The menu of the pencil over the conversation list. The Mac has a button for each.
pub(super) fn new_menu() -> gtk::MenuButton {
    let menu = gio::Menu::new();
    let group = gio::MenuItem::new(Some("Tạo nhóm"), None);
    group.set_action_and_target_value(Some("win.new-group"), Some(&Vec::<String>::new().to_variant()));
    menu.append_item(&group);
    menu.append(Some("Gửi tin đồng thời"), Some("win.broadcast"));
    menu.append(Some("Thêm bạn"), Some("win.add-friend"));
    let button = gtk::MenuButton::builder()
        .icon_name("document-edit-symbolic")
        .menu_model(&menu)
        .tooltip_text("Tin nhắn mới")
        .valign(gtk::Align::Center)
        .build();
    button.update_property(&[gtk::accessible::Property::Label("Tin nhắn mới")]);
    button
}

impl Ui {
    /// Once, while the window is built: pages, actions, handlers.
    pub(super) fn connect_groups(self: &Rc<Self>) {
        let text = Some(VariantTy::STRING);
        self.group_action("new-group", Some(VariantTy::STRING_ARRAY), |ui, members| {
            ui.create_group(members.and_then(|m| m.get()).unwrap_or_default());
        });
        self.group_action("broadcast", None, |ui, _| ui.broadcast());
        self.group_action("group-link", text, |ui, url| ui.open_group_link(&word(url)));
        self.group_action("poll", text, |ui, id| ui.open_poll(&word(id)));
        self.group_action("poll-voters", text, |ui, id| ui.open_voters(&word(id)));
        self.group_action("poll-retry", text, |ui, id| ui.retry_poll(&word(id)));
        self.group_action("new-poll", None, |ui, _| ui.create_poll());
        self.group_action("new-note", None, |ui, _| ui.create_note());
        self.group_action("new-reminder", None, |ui, _| ui.create_reminder());
        self.group_action("reminder", text, |ui, id| ui.open_reminder(&word(id)));
        if let Some(app) = self.window.application() {
            app.set_accels_for_action("win.new-group(@as [])", &["<Control><Shift>n"]);
        }
        self.add_group_pages();
        // A sheet with nothing focused (a list that is on its way, a button switched off) does not hear Escape itself.
        let keys = gtk::EventControllerKey::new();
        let window = self.window.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            let window = window.upgrade().filter(|w| key == gtk::gdk::Key::Escape && GtkWindowExt::focus(w).is_none());
            let Some(dialog) = window.and_then(|w| w.visible_dialog()) else { return glib::Propagation::Proceed };
            dialog.close();
            glib::Propagation::Stop
        });
        self.window.add_controller(keys);
    }

    fn group_action(
        self: &Rc<Self>,
        name: &str,
        target: Option<&VariantTy>,
        run: impl Fn(&Rc<Self>, Option<&glib::Variant>) + 'static,
    ) {
        let (action, weak) = (gio::SimpleAction::new(name, target), Rc::downgrade(self));
        action.connect_activate(move |_, target| {
            if let Some(ui) = weak.upgrade() {
                run(&ui, target);
            }
        });
        self.window.add_action(&action);
    }

    /// After every batch of changes from the core. Compare before drawing: this runs often.
    pub(super) fn refresh_groups(self: &Rc<Self>) {
        self.refresh_group_pages();
        self.watch_polls();
        let live: Vec<_> = self.groups.live.borrow().iter().map(|(_, draw)| Rc::clone(draw)).collect();
        for draw in live {
            draw(self);
        }
        // A group that was just made or joined: open it once it is in the list.
        let new = {
            let model = self.model.borrow();
            model.groups.navigation_request.clone().filter(|id| model.conversation(id).is_some())
        };
        if let Some(id) = new {
            self.model.borrow_mut().groups.navigation_request = None;
            if let Some(engine) = &self.engine {
                engine.core.send(Command::ClearGroupNavigationRequest);
            }
            self.select(&id);
        }
    }

    /// Runs `draw` now and after every change of the model while `dialog` is open.
    fn keep_drawn(self: &Rc<Self>, dialog: &adw::Dialog, draw: impl Fn(&Rc<Self>) + 'static) {
        draw(self);
        self.groups.live.borrow_mut().push((dialog.clone(), Rc::new(draw)));
        let weak = Rc::downgrade(self);
        dialog.connect_closed(move |dialog| {
            let Some(ui) = weak.upgrade() else { return };
            // Dropped after the borrow: what a sheet holds may come back here.
            let (gone, open): (Vec<_>, Vec<_>) = ui.groups.live.take().into_iter().partition(|(d, _)| d == dialog);
            ui.groups.live.borrow_mut().extend(open);
            drop(gone);
        });
    }

    /// For a sheet whose `can_close` is off while there is something to lose.
    fn ask_before_closing(
        self: &Rc<Self>,
        dialog: &adw::Dialog,
        title: &'static str,
        yes: &'static str,
        no: &'static str,
    ) {
        let weak = Rc::downgrade(self);
        dialog.connect_close_attempt(move |dialog| {
            let (Some(ui), dialog) = (weak.upgrade(), dialog.downgrade()) else { return };
            glib::spawn_future_local(async move {
                if ui.question(title, "", yes, no, true).await {
                    close(&dialog);
                }
            });
        });
    }

    /// One message with one button.
    async fn tell(&self, title: &str, text: &str, button: &str) {
        let dialog = adw::AlertDialog::new(Some(title), Some(text));
        dialog.add_response("ok", button);
        dialog.set_close_response("ok");
        dialog.choose_future(Some(&self.window)).await;
    }

    /// As [`Self::confirm`], with the wording of both buttons; `harm` paints the "yes" red.
    async fn question(&self, title: &str, text: &str, yes: &str, no: &str, harm: bool) -> bool {
        let dialog = adw::AlertDialog::new(Some(title), Some(text).filter(|t| !t.is_empty()));
        dialog.add_responses(&[("no", no), ("yes", yes)]);
        let look = if harm { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested };
        dialog.set_response_appearance("yes", look);
        dialog.set_default_response(Some(if harm { "no" } else { "yes" }));
        dialog.set_close_response("no");
        dialog.choose_future(Some(&self.window)).await == "yes"
    }

    /// The open chat when it is a group.
    fn open_group(&self) -> Option<String> {
        let id = self.selected.borrow().clone()?;
        self.model.borrow().conversation(&id).is_some_and(|c| c.is_group).then_some(id)
    }

    /// Friends as they stand in the Mac's lists: no hidden chats, not myself, sorted.
    fn friends_to_choose(&self) -> Vec<(String, Choice)> {
        let model = self.model.borrow();
        let me = model.my_uid();
        let mut friends: Vec<_> =
            model.contacts.friends.iter().filter(|f| f.id != me && !model.flags.is_hidden(&f.id)).collect();
        friends.sort_by(|a, b| by_key((&a.sort_key, &a.name), (&b.sort_key, &b.name)));
        friends
            .into_iter()
            .map(|f| {
                let section = if f.section.is_empty() { "#".to_owned() } else { f.section.clone() };
                (section, Choice { id: f.id.clone(), name: f.name.clone(), avatar: f.avatar.clone() })
            })
            .collect()
    }
}

fn by_key(a: (&str, &str), b: (&str, &str)) -> std::cmp::Ordering {
    olaz_core::messages::localized_standard_cmp(a.0, b.0)
        .then_with(|| olaz_core::messages::localized_standard_cmp(a.1, b.1))
}

fn word(target: Option<&glib::Variant>) -> String {
    target.and_then(glib::Variant::get).unwrap_or_default()
}

/// The words for a community where `community` says so (official `HnA5.get`).
fn say(community: bool, text: &str) -> String {
    olaz_core::groups::community_text(text, community)
}

fn roles_of(ui: &Ui, group: &str) -> (GroupRoles, String) {
    let model = ui.model.borrow();
    (model.roles(group), model.my_uid())
}

/// The official limits count UTF-16 units.
fn clip(text: &str, max: usize) -> String {
    let mut units = 0;
    let fits = |c: &char| {
        units += c.len_utf16();
        units <= max
    };
    text.chars().take_while(fits).collect()
}

// MARK: What the sheets are made of

/// The content of a sheet: a column with the margins every sheet has.
fn page() -> gtk::Box {
    let out = column(10);
    out.add_css_class("sheet");
    out
}

fn button(text: &str, class: &str) -> gtk::Button {
    let button = gtk::Button::builder().label(text).build();
    if !class.is_empty() {
        button.add_css_class(class);
    }
    button
}

/// A text of several lines that takes the width it is given.
fn wrapped(text: &str, classes: &[&str]) -> gtk::Label {
    let label = rows::label(text, classes);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_width_chars(10);
    label
}

/// The buttons at the foot of a sheet, at the right; `note` stands at the left.
fn foot(note: Option<&gtk::Label>, buttons: &[&gtk::Button]) -> gtk::Box {
    let out = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let left = note.cloned().unwrap_or_else(|| rows::label("", &[]));
    left.set_hexpand(true);
    out.append(&left);
    for button in buttons {
        out.append(*button);
    }
    out
}

/// A field of several lines, `height` high, with a hint while it is empty.
fn text_area(hint: &str, name: &str, height: i32) -> (gtk::Overlay, gtk::TextBuffer) {
    let view = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .accepts_tab(false)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(10)
        .right_margin(10)
        .build();
    view.update_property(&[gtk::accessible::Property::Label(name)]);
    let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&view);
    let scroll =
        scroll.min_content_height(height).max_content_height(height * 2).propagate_natural_height(true).build();
    let hint = gtk::Label::builder().label(hint).css_classes(["dim"]).can_target(false).margin_start(11).margin_top(8);
    let hint = hint.halign(gtk::Align::Start).valign(gtk::Align::Start).build();
    let out = gtk::Overlay::builder().child(&scroll).css_classes(["text-area"]).build();
    out.add_overlay(&hint);
    let buffer = view.buffer();
    buffer.connect_changed(move |buffer| hint.set_visible(buffer.char_count() == 0));
    (out, buffer)
}

fn text_of(buffer: &gtk::TextBuffer) -> String {
    buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).into()
}

/// A line of a list with a switch at its end.
fn switch_line(title: &str, help: &str, on: bool) -> (gtk::Box, gtk::Switch) {
    let line = gtk::Box::builder().css_classes(["row"]).spacing(10).build();
    let text = column(0);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    text.append(&wrapped(title, &[]));
    if !help.is_empty() {
        text.append(&wrapped(help, &["small", "dim"]));
    }
    line.append(&text);
    let switch = gtk::Switch::builder().active(on).valign(gtk::Align::Center).build();
    switch.update_property(&[gtk::accessible::Property::Label(title)]);
    line.append(&switch);
    (line, switch)
}

/// Keeps what a sheet's handlers hold weakly until it is closed.
fn keep<T: 'static>(dialog: &adw::Dialog, state: Rc<T>) {
    let state = RefCell::new(Some(state));
    dialog.connect_closed(move |_| drop(state.take()));
}

/// The button leaves the sheet, after the sheet's question if it has one.
fn closes(button: &gtk::Button, dialog: &adw::Dialog) {
    let weak = dialog.downgrade();
    button.connect_clicked(move |_| {
        if let Some(dialog) = weak.upgrade() {
            dialog.close();
        }
    });
}

fn close(dialog: &glib::WeakRef<adw::Dialog>) {
    if let Some(dialog) = dialog.upgrade() {
        dialog.force_close();
    }
}

fn clear(into: &gtk::Box) {
    while let Some(child) = into.first_child() {
        into.remove(&child);
    }
}

fn members(count: i64) -> String {
    format!("{count} thành viên")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_cut_in_utf16_units() {
        assert_eq!(clip("Nhóm", 50), "Nhóm");
        assert_eq!(clip("ab😀c", 3), "ab");
        assert_eq!(clip("ab😀c", 4), "ab😀");
    }
}
