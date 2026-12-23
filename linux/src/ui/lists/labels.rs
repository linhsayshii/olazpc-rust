//! "Phân loại": the label button beside the search field, the chip of the label in use, and the label manager.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};
use olaz_core::Command;
use olaz_core::conversations::ConversationLabel;

use super::super::parts::column;
use super::super::places::Place;
use super::super::{Ui, icon_button, rows};
use super::entries::{dot, label_title};
use crate::model::{Mailbox, Model};

/// Limits and colours of the official client.
const MOST: usize = 15;
const LONGEST: i32 = 30;
const PALETTE: [&str; 8] = ["#D91B1B", "#F31BC8", "#FF6905", "#FAC000", "#4BC377", "#2AC5BB", "#0068FF", "#6F3FCF"];

impl Ui {
    pub(super) fn connect_labels(self: &Rc<Self>) {
        // Built each time it opens: the numbers change with every message.
        let weak = Rc::downgrade(self);
        self.lists.filter.set_create_popup_func(move |button| {
            if let Some(ui) = weak.upgrade() {
                button.set_popover(Some(&ui.label_popover()));
            }
        });
    }

    /// The label that filters the inbox.
    pub(super) fn active_label<'a>(&self, model: &'a Model) -> Option<&'a ConversationLabel> {
        let label = self.lists.label.borrow();
        model.extras.labels.iter().find(|l| Some(&l.id) == label.as_ref())
    }

    pub(super) fn set_label_filter(self: &Rc<Self>, id: Option<String>) {
        if self.lists.label.replace(id.clone()) != id {
            self.refresh_list();
            self.lists.scroll_to_top();
            self.refresh_labels();
        }
    }

    fn label_popover(self: &Rc<Self>) -> gtk::Popover {
        let content = column(0);
        let popover = gtk::Popover::builder().child(&content).css_classes(["label-menu"]).build();
        let model = self.model.borrow();
        let active = self.active_label(&model).map(|l| l.id.clone());
        let unread: std::collections::HashSet<&str> =
            model.visible().filter(|c| c.unread > 0).map(|c| c.id.as_str()).collect();
        let line = |child: &gtk::Box, on: Option<bool>, run: Box<dyn Fn(&Rc<Self>)>| {
            let check = gtk::Image::from_icon_name("object-select-symbolic");
            check.set_opacity(if on == Some(true) { 1.0 } else { 0.0 });
            child.prepend(&check);
            let button = gtk::Button::builder().child(child).css_classes(["flat"]).build();
            if let Some(on) = on {
                button.set_accessible_role(gtk::AccessibleRole::MenuItemRadio);
                button.update_state(&[gtk::accessible::State::Checked(if on {
                    gtk::AccessibleTristate::True
                } else {
                    gtk::AccessibleTristate::False
                })]);
            }
            let closing = popover.downgrade();
            self.on_click(&button, move |ui| {
                if let Some(popover) = closing.upgrade() {
                    popover.popdown();
                }
                run(ui);
            });
            content.append(&button);
        };
        let plain = |text: &str| {
            let out = gtk::Box::builder().spacing(8).build();
            out.append(&rows::label(text, &[]));
            out
        };
        line(&plain("Tất cả"), Some(active.is_none()), Box::new(|ui| ui.set_label_filter(None)));
        content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        if model.extras.labels.is_empty() {
            content.append(&rows::label("Chưa có thẻ phân loại", &["dim", "none"]));
        }
        for label in &model.extras.labels {
            let count = label.conv_ids.iter().filter(|id| unread.contains(id.as_str())).count();
            let on = active.as_ref() == Some(&label.id);
            let id = label.id.clone();
            // The chosen one again goes back to every chat.
            let run = move |ui: &Rc<Self>| ui.set_label_filter((!on).then(|| id.clone()));
            line(&label_title(label, count), Some(on), Box::new(run));
        }
        content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        line(&plain("Quản lý thẻ phân loại…"), None, Box::new(|ui| ui.manage_labels()));
        popover
    }

    pub(super) fn refresh_labels(self: &Rc<Self>) {
        let lists = &self.lists;
        let (label, gone, loaded, changed) = {
            let model = self.model.borrow();
            let label = self.active_label(&model).cloned();
            // Deleted here or on another device: its list goes with it.
            let gone = label.is_none() && lists.label.borrow().is_some() && model.extras.loaded;
            let changed = lists.manager.borrow().is_some() && *lists.manager_drawn.borrow() != model.extras.labels;
            (label, gone, model.extras.loaded, changed)
        };
        if gone {
            return self.set_label_filter(None);
        }
        let inbox = self.mailbox.get() == Mailbox::Inbox && !matches!(self.places.now(), Place::Page(_));
        let searching = !self.search.text().is_empty();
        lists.filter.set_visible(loaded && inbox);
        lists.filter.set_sensitive(!searching);
        if label.is_some() {
            lists.filter.add_css_class("active");
        } else {
            lists.filter.remove_css_class("active");
        }
        let shown = label.filter(|_| inbox && !searching);
        let key = shown.as_ref().map(|l| format!("{}\u{1f}{}\u{1f}{}", l.id, l.name, l.color_hex)).unwrap_or_default();
        lists.chip.set_visible(shown.is_some());
        if lists.chip.widget_name() != key {
            lists.chip.set_widget_name(&key);
            while let Some(child) = lists.chip.first_child() {
                lists.chip.remove(&child);
            }
            if let Some(label) = shown {
                lists.chip.append(&label_title(&label, 0));
                let clear = icon_button("window-close-symbolic", "Bỏ lọc");
                self.on_click(&clear, |ui| ui.set_label_filter(None));
                lists.chip.append(&clear);
            }
        }
        if changed {
            self.draw_manager();
        }
    }

    // MARK: Manager

    pub(super) fn manage_labels(self: &Rc<Self>) {
        let content = column(0);
        content.add_css_class("labels");
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["group-list"]).build();
        list.update_property(&[gtk::accessible::Property::Label("Thẻ phân loại")]);
        let none = column(8);
        none.append(&gtk::Image::builder().icon_name("user-bookmarks-symbolic").pixel_size(40).build());
        none.append(&gtk::Label::builder().label("Chưa có phân loại").css_classes(["instead-title"]).build());
        let why = gtk::Label::builder().label("Tạo thẻ phân loại để ghi nhớ & nhận biết hội thoại dễ dàng hơn");
        none.append(&why.wrap(true).width_chars(24).justify(gtk::Justification::Center).css_classes(["dim"]).build());
        none.set_margin_top(60);
        list.set_placeholder(Some(&none));
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&list);
        content.append(&scroll.vexpand(true).build());
        let foot = gtk::Box::builder().spacing(10).css_classes(["foot"]).build();
        let count = rows::label("", &["dim", "small"]);
        count.set_hexpand(true);
        let add = gtk::Button::builder().label("Thêm phân loại").css_classes(["suggested-action"]).build();
        self.on_click(&add, |ui| ui.edit_label(None));
        let done = gtk::Button::with_label("Xong");
        foot.append(&count);
        foot.append(&add);
        foot.append(&done);
        content.append(&foot);
        let dialog = Self::sheet("Quản lý thẻ phân loại", 460, 440, &content);
        let closing = dialog.downgrade();
        done.connect_clicked(move |_| {
            if let Some(dialog) = closing.upgrade() {
                dialog.close();
            }
        });
        let weak = Rc::downgrade(self);
        dialog.connect_closed(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.lists.manager.take();
            }
        });
        let (count, add) = (count.downgrade(), add.downgrade());
        self.lists.manager.replace(Some(Manager { list, count, add }));
        self.draw_manager();
        dialog.present(Some(&self.window));
    }

    fn draw_manager(self: &Rc<Self>) {
        let manager = self.lists.manager.borrow();
        let Some(manager) = &*manager else { return };
        let labels = self.model.borrow().extras.labels.clone();
        manager.list.remove_all();
        for (at, label) in labels.iter().enumerate() {
            manager.list.append(&self.label_row(label, at));
        }
        if let Some(count) = manager.count.upgrade() {
            count.set_label(&format!("{}/{MOST}", labels.len()));
        }
        if let Some(add) = manager.add.upgrade() {
            add.set_sensitive(labels.len() < MOST);
        }
        self.lists.manager_drawn.replace(labels);
    }

    fn label_row(self: &Rc<Self>, label: &ConversationLabel, at: usize) -> gtk::ListBoxRow {
        let line = gtk::Box::builder().spacing(10).css_classes(["label-row"]).build();
        line.append(&dot(&label.color_hex, 12));
        let words = column(0);
        words.set_hexpand(true);
        let name = rows::label(&label.name, &["name"]);
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        words.append(&name);
        words.append(&rows::label(&format!("{} hội thoại", label.conv_ids.len()), &["dim", "small"]));
        line.append(&words);
        let edit = icon_button("document-edit-symbolic", "Sửa phân loại");
        let own = label.clone();
        self.on_click(&edit, move |ui| ui.edit_label(Some(own.clone())));
        let remove = icon_button("user-trash-symbolic", "Xóa phân loại");
        let own = label.clone();
        self.on_click(&remove, move |ui| ui.ask_delete_label(own.clone()));
        for button in [edit, remove] {
            button.add_css_class("flat");
            line.append(&button);
        }
        let row = gtk::ListBoxRow::builder().child(&line).tooltip_text("Kéo để sắp xếp (Alt+↑, Alt+↓)").build();
        let drag = gtk::DragSource::builder().actions(gdk::DragAction::MOVE).build();
        let place = u32::try_from(at).unwrap_or(0);
        drag.connect_prepare(move |_, _, _| Some(gdk::ContentProvider::for_value(&place.to_value())));
        let picture = row.downgrade();
        drag.connect_drag_begin(move |drag, _| {
            drag.set_icon(picture.upgrade().map(|row| gtk::WidgetPaintable::new(Some(&row))).as_ref(), 20, 20);
        });
        row.add_controller(drag);
        let drop = gtk::DropTarget::new(glib::Type::U32, gdk::DragAction::MOVE);
        let weak = Rc::downgrade(self);
        drop.connect_drop(move |_, value, _, _| {
            let (Some(ui), Ok(from)) = (weak.upgrade(), value.get::<u32>()) else { return false };
            ui.move_label(from as usize, at);
            true
        });
        row.add_controller(drop);
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| {
            let to = match key {
                gdk::Key::Up => at.checked_sub(1),
                gdk::Key::Down => Some(at + 1),
                _ => None,
            };
            let (Some(ui), Some(to), true) = (weak.upgrade(), to, state.contains(gdk::ModifierType::ALT_MASK)) else {
                return glib::Propagation::Proceed;
            };
            ui.move_label(at, to);
            let list = ui.lists.manager.borrow().as_ref().map(|m| m.list.clone());
            if let Some(row) = list.and_then(|l| l.row_at_index(i32::try_from(to).unwrap_or(0))) {
                row.grab_focus();
            }
            glib::Propagation::Stop
        });
        row.add_controller(keys);
        row
    }

    fn move_label(self: &Rc<Self>, from: usize, to: usize) {
        let mut ids: Vec<String> = self.model.borrow().extras.labels.iter().map(|l| l.id.clone()).collect();
        if from == to || from >= ids.len() || to >= ids.len() {
            return;
        }
        let id = ids.remove(from);
        ids.insert(to, id);
        self.act(Command::ReorderConversationLabels { ids });
    }

    fn ask_delete_label(self: &Rc<Self>, label: ConversationLabel) {
        let text = format!("Phân loại \"{}\" sẽ bị xóa khỏi mọi hội thoại.", label.name);
        let dialog = adw::AlertDialog::new(Some("Xóa thẻ phân loại?"), Some(&text));
        dialog.add_responses(&[("no", "Không"), ("yes", "Xóa phân loại")]);
        dialog.set_response_appearance("yes", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("no"));
        dialog.set_close_response("no");
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            if dialog.choose_future(Some(&ui.window)).await == "yes" {
                ui.act(Command::DeleteConversationLabel { id: label.id });
            }
        });
    }

    fn edit_label(self: &Rc<Self>, old: Option<ConversationLabel>) {
        let content = column(8);
        content.add_css_class("label-editor");
        content.append(&rows::label("Tên thẻ phân loại", &["dim", "small"]));
        let name = gtk::Entry::builder()
            .placeholder_text("Nhập tên thẻ phân loại")
            .max_length(LONGEST)
            .text(old.as_ref().map_or("", |l| &l.name))
            .build();
        name.update_property(&[gtk::accessible::Property::Label("Tên thẻ phân loại")]);
        content.append(&name);
        let count = rows::label("", &["dim", "small"]);
        content.append(&count);
        content.append(&rows::label("Màu", &["dim", "small"]));
        let color = Rc::new(RefCell::new(old.as_ref().map_or(PALETTE[0], |l| &l.color_hex).to_owned()));
        let line = gtk::Box::builder().spacing(4).build();
        let mut first: Option<gtk::ToggleButton> = None;
        for (at, hex) in PALETTE.into_iter().enumerate() {
            let on = color.borrow().eq_ignore_ascii_case(hex);
            let button = gtk::ToggleButton::builder().child(&dot(hex, 20)).css_classes(["flat", "color"]).build();
            button.set_active(on);
            button.set_group(first.as_ref());
            let tip = format!("Màu {}", at + 1);
            button.set_tooltip_text(Some(&tip));
            button.update_property(&[gtk::accessible::Property::Label(&tip)]);
            let color = Rc::clone(&color);
            button.connect_toggled(move |button| {
                if button.is_active() {
                    color.replace(hex.to_owned());
                }
            });
            line.append(&button);
            first.get_or_insert(button);
        }
        content.append(&line);
        let foot = gtk::Box::builder().spacing(10).halign(gtk::Align::End).margin_top(10).build();
        let no = gtk::Button::with_label("Hủy");
        let yes = gtk::Button::with_label(if old.is_some() { "Lưu" } else { "Thêm" });
        yes.add_css_class("suggested-action");
        foot.append(&no);
        foot.append(&yes);
        content.append(&foot);
        let title = if old.is_some() { "Sửa thẻ phân loại" } else { "Thêm mới thẻ phân loại" };
        let dialog = Self::sheet(title, 380, -1, &content);
        let check = {
            let (count, yes) = (count.clone(), yes.clone());
            move |name: &gtk::Entry| {
                let text = name.text();
                count.set_label(&format!("{}/{LONGEST}", text.chars().count()));
                yes.set_sensitive(!text.trim().is_empty());
            }
        };
        check(&name);
        name.connect_changed(check);
        let button = yes.downgrade();
        name.connect_activate(move |_| {
            if let Some(button) = button.upgrade() {
                button.emit_clicked();
            }
        });
        let closing = dialog.downgrade();
        no.connect_clicked(move |_| {
            if let Some(dialog) = closing.upgrade() {
                dialog.close();
            }
        });
        let (closing, field) = (dialog.downgrade(), name.downgrade());
        self.on_click(&yes, move |ui| {
            let (Some(dialog), Some(field)) = (closing.upgrade(), field.upgrade()) else { return };
            let (name, color_hex) = (field.text().trim().to_owned(), color.borrow().clone());
            ui.act(match &old {
                Some(old) => Command::UpdateConversationLabel { id: old.id.clone(), name, color_hex },
                None => Command::CreateConversationLabel {
                    name,
                    color_hex,
                    conversation_ids: Vec::new(),
                    now_ms: crate::now_ms(),
                    rand4: glib::random_int_range(1000, 10_000).to_string(),
                },
            });
            dialog.close();
        });
        dialog.present(Some(&self.window));
        name.grab_focus();
    }
}

/// The open "Quản lý thẻ phân loại".
pub(super) struct Manager {
    list: gtk::ListBox,
    count: glib::WeakRef<gtk::Label>,
    add: glib::WeakRef<gtk::Button>,
}
