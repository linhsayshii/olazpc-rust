//! Everything of the message field beyond plain text.
//! Wording and behaviour of the Mac's `ChatComposer`, `Composer*`, `GifPicker`, `LinkPreview`.

mod bank;
mod cards;
pub(super) mod emoticon;
mod gif;
mod link;
mod mentions;
mod moving;
mod quick;
mod rich;
mod send;
mod suggest;
pub(super) mod uploads;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use olaz_core::Command;
use olaz_core::conversations::ConversationSummary;
use olaz_wire::is_group_id;

use super::{Ui, parts};
use send::{Draft, Pick};

#[derive(Default)]
pub(super) struct Compose {
    members: mentions::Members,
    quick: quick::Quick,
    suggestions: suggest::Suggestions,
    preview: link::Preview,
    /// The mentions in the field.
    tokens: RefCell<Vec<rich::Token>>,
    /// The look the bar chose for what is typed next.
    next: RefCell<Option<Vec<&'static str>>>,
    /// Where the text was put that `changed` is about to be told of: start and length in characters.
    inserted: Cell<Option<(i32, i32)>>,
    /// True while the program itself writes into the field.
    filling: Cell<bool>,
    /// "Quan trọng" (1) or "Khẩn cấp" (2) for the next message.
    urgency: Cell<i64>,
    urgency_icon: gtk::Image,
    urgency_button: RefCell<Option<gtk::MenuButton>>,
    drafts: RefCell<HashMap<String, Draft>>,
    /// The accounts of the demo.
    demo_cards: RefCell<Vec<olaz_api::BankCardRow>>,
    uploads: uploads::Uploads,
    /// In place of the field when I blocked this person.
    blocked: gtk::Box,
    /// The core's last question that was put to the user, and whether it still stands on the screen.
    asked: RefCell<Option<String>>,
    asking: Cell<bool>,
}

impl Ui {
    /// Once, while the window is built: pages, actions, handlers.
    pub(super) fn connect_compose(self: &Rc<Self>) {
        let c = &self.compose;
        let row = self.send.parent();
        if let Some(over) = self.tray.root.parent().and_downcast::<gtk::Box>() {
            let above: [&gtk::Widget; 4] = [
                c.members.root.upcast_ref(),
                c.quick.root.upcast_ref(),
                c.suggestions.root.upcast_ref(),
                c.preview.root.upcast_ref(),
            ];
            for part in above {
                part.add_css_class("above");
                part.set_visible(false);
                part.insert_before(&over, Some(&self.tray.root));
            }
            c.quick.root.set_orientation(gtk::Orientation::Vertical);
            c.quick.root.add_css_class("quick");
            c.preview.root.set_spacing(10);
            c.preview.root.add_css_class("link-card");
            self.build_blocked_bar();
            c.blocked.insert_after(&over, row.as_ref());
        }
        self.connect_rich();
        self.connect_mention_list();
        self.connect_compose_actions();
        self.connect_suggest_setting();
        if let Some(field) = self.smile.parent().and_downcast::<gtk::Box>() {
            let gif = gtk::Button::builder().label("GIF").tooltip_text("Gửi GIF").valign(gtk::Align::End).build();
            gif.add_css_class("gif");
            gif.update_property(&[gtk::accessible::Property::Label("Gửi GIF")]);
            self.on_click(&gif, |ui| ui.pick_gif());
            for button in [self.urgency_menu().upcast::<gtk::Widget>(), self.format_button().upcast(), gif.upcast()] {
                button.insert_before(&field, Some(&self.smile));
            }
        }
        let weak = Rc::downgrade(self);
        self.composer.connect_preedit_changed(move |_, preedit| {
            if let Some(ui) = weak.upgrade() {
                ui.compose.suggestions.composing.set(!preedit.is_empty());
                ui.refresh_placeholder();
            }
        });
        let weak = Rc::downgrade(self);
        self.tray.on_open(move |path| {
            if let Some(ui) = weak.upgrade() {
                ui.show_waiting(path);
            }
        });
        self.set_urgency(0);
        self.refresh_send();
        if let Some(engine) = &self.engine {
            let enabled = self.prefs.bool(SEND_TYPING, true);
            engine.core.send(Command::SetSendTypingEnabled { enabled });
        } else {
            c.demo_cards.replace(crate::demo::bank_cards());
        }
    }

    fn connect_compose_actions(self: &Rc<Self>) {
        type Run = fn(&Rc<Ui>);
        let actions: [(&str, Run); 9] = [
            ("attach-media", |ui| ui.pick_files(Pick::Media)),
            ("attach-files", |ui| ui.pick_files(Pick::Files)),
            ("attach-folder", |ui| ui.pick_files(Pick::Folders)),
            ("send-my-card", Self::send_my_card),
            ("send-friend-card", Self::send_friend_card),
            ("send-bank-card", Self::send_bank_card),
            ("pick-sticker", |ui| ui.pick_sticker(&ui.smile)),
            ("pick-emoji", |ui| ui.composer.emit_insert_emoji()),
            ("quick-messages", Self::manage_quick_messages),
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
    pub(super) fn refresh_compose(self: &Rc<Self>) {
        self.refresh_composer_confirm();
        self.refresh_uploads();
        self.refresh_suggest_setting();
        let Some(id) = self.selected.borrow().clone() else { return };
        let blocked = !is_group_id(&id) && self.model.borrow().is_blocked(&id) == Some(true);
        if self.compose.blocked.is_visible() != blocked {
            self.compose.blocked.set_visible(blocked);
            if let Some(row) = self.send.parent() {
                row.set_visible(!blocked);
            }
        }
    }

    /// For the chat that is shown now.
    pub(super) fn dress_composer(&self, c: &ConversationSummary) {
        let ttl = self.model.borrow().auto_delete.as_ref().and_then(|all| all.get(&c.id).copied()).unwrap_or(0);
        self.placeholder.set_label(&if ttl > 0 {
            format!("Nhập tin nhắn tự xóa gửi đến {}", c.name)
        } else {
            format!("Tin nhắn tới {}", c.name)
        });
        if self.attach.widget_name() != c.id {
            self.attach.set_widget_name(&c.id);
            self.attach.set_menu_model(Some(&plus_menu(c.is_group)));
        }
    }

    /// Another account may sign in next.
    pub(super) fn forget_drafts(self: &Rc<Self>) {
        self.compose.drafts.borrow_mut().clear();
        self.forget_quick_messages();
    }

    /// The word being composed is drawn in the field but is not in its text yet.
    fn refresh_placeholder(&self) {
        let composing = self.compose.suggestions.composing.get();
        self.placeholder.set_visible(!composing && self.composer.buffer().char_count() == 0);
        self.refresh_send();
    }

    /// After every change of the text.
    pub(super) fn draft_changed(self: &Rc<Self>) {
        // A finished word goes into the text; ibus does not say that its preview is over.
        self.compose.suggestions.composing.set(false);
        self.dress_inserted();
        self.drop_broken_mentions();
        let buffer = self.composer.buffer();
        self.refresh_placeholder();
        if self.compose.filling.get() && buffer.char_count() > 0 {
            // `set_content` comes back once the mentions are in their places.
            return;
        }
        let text = self.content().text;
        self.refresh_query();
        self.refresh_quick(&text);
        self.check_link(&text);
        self.find_suggestions(&text);
        self.tell_typing(&text);
    }

    fn tell_typing(&self, text: &str) {
        let (Some(engine), Some(conv_id)) = (&self.engine, self.selected.borrow().clone()) else { return };
        if text.trim().is_empty() {
            engine.core.send(Command::ResetOutgoingTyping { conv_id });
        } else if self.prefs.bool(SEND_TYPING, true) && self.composer.has_focus() {
            engine.core.send(Command::NotifyTyping { conv_id, now_ms: crate::now_ms() });
        }
    }

    /// A key before the field sees it. Enter comes here only after the input method let it through.
    pub(super) fn compose_key(self: &Rc<Self>, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
        if self.member_key(key) || self.format_key(key, modifiers) {
            return true;
        }
        // Into the quick messages, past their title.
        if key == gdk::Key::Tab
            && self.compose.quick.root.is_visible()
            && let Some(first) = self.compose.quick.root.first_child().and_then(|title| title.next_sibling())
        {
            return first.grab_focus();
        }
        if key == gdk::Key::Escape && self.compose.suggestions.is_open() {
            self.hide_suggestions();
            return true;
        }
        false
    }

    /// "Mức độ tin nhắn".
    fn urgency_menu(self: &Rc<Self>) -> gtk::MenuButton {
        let levels = ["Bình thường", "Quan trọng", "Khẩn cấp"];
        let items =
            levels.into_iter().zip(0..).map(|(name, n)| parts::item(name, move |ui: &Rc<Self>| ui.set_urgency(n)));
        let button = self.menu(&self.compose.urgency_icon, "Mức độ tin nhắn", items.collect());
        button.set_valign(gtk::Align::End);
        button.set_direction(gtk::ArrowType::Up);
        self.compose.urgency_button.replace(Some(button.clone()));
        button
    }

    fn set_urgency(&self, urgency: i64) {
        self.compose.urgency.set(urgency);
        let (icon, tip, class) = match urgency {
            2 => ("alarm-symbolic", "Tin khẩn cấp", "urgent"),
            1 => ("dialog-warning-symbolic", "Tin quan trọng", "important"),
            _ => ("dialog-warning-symbolic", "Đánh dấu tin quan trọng hoặc khẩn cấp", "plain"),
        };
        self.compose.urgency_icon.set_icon_name(Some(icon));
        self.compose.urgency_icon.set_css_classes(&[class]);
        if let Some(button) = &*self.compose.urgency_button.borrow() {
            button.set_tooltip_text(Some(tip));
        }
    }

    fn build_blocked_bar(self: &Rc<Self>) {
        let bar = &self.compose.blocked;
        bar.set_css_classes(&["above", "blocked"]);
        bar.set_visible(false);
        bar.set_spacing(12);
        let text = super::rows::label("Bỏ chặn để gửi tin nhắn tới người này.", &["dim"]);
        text.set_hexpand(true);
        bar.append(&text);
        let button = gtk::Button::builder().label("Bỏ chặn").build();
        self.on_click(&button, |ui| {
            let Some(uid) = ui.selected.borrow().clone() else { return };
            let ui = Rc::clone(ui);
            glib::spawn_future_local(async move {
                let name = ui.model.borrow().conversation(&uid).map(|c| c.name.clone()).unwrap_or_default();
                ui.run(Command::SetBlocked { uid, blocked: false, name }).await;
            });
        });
        bar.append(&button);
    }

    /// A question of the core before something is sent ("send it all the same?"). Only its buttons answer it.
    fn refresh_composer_confirm(self: &Rc<Self>) {
        let ask = self.model.borrow().composer_confirm.clone();
        let known = self.compose.asked.borrow().clone();
        let Some(ask) = ask.filter(|a| known.as_ref() != Some(&a.id) && !self.compose.asking.get()) else { return };
        self.compose.asked.replace(Some(ask.id.clone()));
        self.compose.asking.set(true);
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let dialog = adw::AlertDialog::new(Some(&ask.title), Some(&ask.message));
            dialog.add_responses(&[("cancel", &ask.cancel), ("ok", &ask.ok)]);
            dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
            dialog.set_default_response(Some("ok"));
            dialog.set_close_response("cancel");
            let ok = dialog.choose_future(Some(&ui.window)).await == "ok";
            ui.run(Command::AnswerComposerConfirm { confirm_id: ask.id, ok }).await;
            ui.compose.asking.set(false);
            ui.composer.grab_focus();
            // The next one may have been waiting behind this.
            ui.refresh_composer_confirm();
        });
    }
}

const SEND_TYPING: &str = "olaz.sendTyping";

fn plus_menu(is_group: bool) -> gio::Menu {
    let menu = gio::Menu::new();
    let section = |rows: &[(&str, &str)]| {
        let section = gio::Menu::new();
        for (title, action) in rows {
            section.append(Some(title), Some(&format!("win.{action}")));
        }
        menu.append_section(None, &section);
    };
    section(&[
        ("Ảnh hoặc Video", "attach-media"),
        ("Tệp", "attach-files"),
        ("Thư mục", "attach-folder"),
        ("Danh thiếp của tôi", "send-my-card"),
        ("Danh thiếp bạn bè", "send-friend-card"),
        ("Gửi nhanh số tài khoản", "send-bank-card"),
    ]);
    let more = [("Nhắc hẹn", "new-reminder"), ("Bình chọn", "new-poll")];
    section(if is_group { &more } else { &more[..1] });
    section(&[("Sticker", "pick-sticker"), ("Emoji", "pick-emoji")]);
    menu
}
