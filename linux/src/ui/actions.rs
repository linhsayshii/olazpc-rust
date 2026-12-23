//! What can be done to a message: its actions and its menu.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use olaz_core::Command;
use olaz_core::conversations::message_preview_label;
use olaz_core::pins::{can_pin_message, is_pinned};
use olaz_wire::{Availability, ChatMessage, DeleteMode, Kind, StarMode};

use super::{Ui, cards, icon_button, rows};
use crate::download::Received;
use crate::model::MessageRow;

const EMOJIS: [&str; 6] = ["❤️", "👍", "😆", "😮", "😢", "😡"];

/// The message a new text answers, over the composer.
pub struct Reply {
    pub root: gtk::Box,
    pub cancel: gtk::Button,
    who: gtk::Label,
    what: gtk::Label,
}

impl Reply {
    pub fn new() -> Self {
        let root = gtk::Box::builder().spacing(8).css_classes(["tray"]).visible(false).build();
        let lines = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
        lines.add_css_class("quote");
        let who = rows::label("", &["who"]);
        let what = rows::label("", &["what"]);
        for line in [&who, &what] {
            line.set_ellipsize(gtk::pango::EllipsizeMode::End);
            line.set_single_line_mode(true);
            lines.append(line);
        }
        let cancel = icon_button("window-close-symbolic", "Hủy trả lời");
        cancel.add_css_class("flat");
        root.append(&lines);
        root.append(&cancel);
        Self { root, cancel, who, what }
    }
}

impl Ui {
    /// Adds an action whose target names a message of the open chat (and, for a reaction, the emoji).
    fn on_message(
        self: &Rc<Self>,
        name: &str,
        kind: &glib::VariantTy,
        run: impl Fn(&Rc<Self>, ChatMessage, &str) + 'static,
    ) {
        let action = gio::SimpleAction::new(name, Some(kind));
        let weak = Rc::downgrade(self);
        action.connect_activate(move |_, target| {
            let (Some(ui), Some(target)) = (weak.upgrade(), target) else { return };
            let (id, extra) = target
                .get::<(String, String)>()
                .or_else(|| target.get::<String>().map(|id| (id, String::new())))
                .unwrap_or_default();
            let found = ui.shown_messages.borrow().iter().find(|r| r.message.id == id).map(|r| r.message.clone());
            if let Some(m) = found {
                run(&ui, m, &extra);
            }
        });
        self.window.add_action(&action);
    }

    pub(super) fn add_message_actions(self: &Rc<Self>) {
        let one = glib::VariantTy::STRING;
        self.on_message("open-message", one, |ui, m, _| ui.open_message(&m));
        self.on_message("reply", one, |ui, m, _| ui.set_reply(Some(m)));
        self.on_message("quoted", one, |ui, m, _| ui.jump_to_quoted(m));
        self.on_message("copy", one, |ui, m, _| {
            if let Some(text) = copyable(&m) {
                ui.window.clipboard().set_text(text);
                ui.show_toast("Đã sao chép");
            }
        });
        self.on_message("copy-photo", one, |ui, m, _| ui.copy_photo(&m));
        self.on_message("save-photo", one, |ui, m, _| ui.save_photo(&m));
        self.on_message("select-messages", one, |ui, m, _| ui.start_selection(&m));
        self.on_message("forward", one, |ui, m, _| ui.tell(Command::RequestForward { message: Box::new(m) }));
        self.on_message("pin-message", one, |ui, m, _| {
            ui.tell(Command::PinMessage { conv_id: m.conversation_id, msg_id: m.id });
        });
        self.on_message("unpin-message", one, |ui, m, _| {
            ui.tell(Command::RequestUnpinMessage { conv_id: m.conversation_id, msg_id: m.id });
        });
        self.on_message("star", one, |ui, m, _| {
            let on = !m.menu.starred;
            ui.tell(Command::SetStarred { conv_id: m.conversation_id, msg_id: m.id, on });
        });
        self.on_message("recall", one, |ui, m, _| {
            let (conv_id, msg_id, now_ms) = (m.conversation_id, m.id, crate::now_ms());
            ui.tell(Command::Recall { conv_id, msg_id, is_e2ee_thread: None, now_ms });
        });
        // The core asks first when the message cannot come back.
        self.on_message("delete", one, |ui, m, _| {
            let (conv_id, msg_id, now_ms) = (m.conversation_id, m.id, crate::now_ms());
            ui.tell(Command::DeleteForMe { conv_id, msg_id, confirmed: false, now_ms });
        });
        self.on_message("reactions", one, |ui, m, _| ui.show_reactions(&m));
        self.on_message("voice", one, |ui, m, _| ui.toggle_voice(&m));
        self.on_message("resend", one, |ui, m, _| ui.resend(&m));
        self.on_message("remove-reactions", one, |ui, m, _| ui.react(&m, "", true));
        if let Ok(pair) = glib::VariantTy::new("(ss)") {
            self.on_message("react", pair, |ui, m, emoji| ui.react(&m, emoji, false));
            self.on_message("card-button", pair, |ui, m, name| ui.card_action(&m, name, None));
        }
        let weak = Rc::downgrade(self);
        self.reply_bar.cancel.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.set_reply(None);
            }
        });
    }

    pub(super) fn set_reply(&self, m: Option<ChatMessage>) {
        if let Some(m) = &m {
            let name = if m.is_mine { "chính mình" } else { &m.sender_name };
            self.reply_bar.who.set_label(&format!("Trả lời {name}"));
            self.reply_bar.what.set_label(&message_preview_label(m));
            self.composer.grab_focus();
        }
        self.reply_bar.root.set_visible(m.is_some());
        self.reply.replace(m);
    }

    /// The core decides whether this adds the reaction or takes mine back.
    fn react(self: &Rc<Self>, m: &ChatMessage, emoji: &str, remove_all: bool) {
        self.tell(Command::React {
            conv_id: m.conversation_id.clone(),
            msg_id: m.id.clone(),
            emoji: emoji.to_owned(),
            remove_all,
            now_ms: crate::now_ms(),
        });
    }

    /// Sends a file again whose upload was cancelled.
    fn resend(self: &Rc<Self>, m: &ChatMessage) {
        let (conv_id, cli_id) = (m.conversation_id.clone(), m.id.clone());
        let command = Command::ResendCancelledUpload { conv_id, cli_id, now_ms: crate::now_ms() };
        let Some(engine) = &self.engine else { return self.tell(command) };
        let (core, weak) = (std::sync::Arc::clone(&engine.core), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            let answer = core.request_composer_outcome(command).await;
            if let (olaz_core::composer::ComposerOutcome::Failed(why), Some(ui)) = (answer, weak.upgrade()) {
                ui.show_toast(&why);
            }
        });
    }

    /// Asks before something that cannot be taken back. `yes` is the button that does it.
    pub(super) async fn confirm(&self, title: &str, text: &str, yes: &str) -> bool {
        let dialog = adw::AlertDialog::new(Some(title), Some(text));
        dialog.add_responses(&[("cancel", "Hủy"), ("yes", yes)]);
        dialog.set_response_appearance("yes", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let answer = dialog.choose_future(Some(&self.window)).await;
        self.composer.grab_focus();
        answer == "yes"
    }

    /// Opens the menu on a right click (or a long press on a touch screen) on a message.
    pub(super) fn add_message_menu(self: &Rc<Self>, row: &gtk::Widget, m: &ChatMessage) {
        let open = {
            let (weak, row, m) = (Rc::downgrade(self), row.downgrade(), m.clone());
            Rc::new(move |x: f64, y: f64| {
                if let (Some(ui), Some(row)) = (weak.upgrade(), row.upgrade()) {
                    ui.message_menu(&row, &m, x, y);
                }
            })
        };
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        // Before the text, whose own menu knows nothing of messages.
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let on_click = Rc::clone(&open);
        click.connect_pressed(move |click, _, x, y| {
            click.set_state(gtk::EventSequenceState::Claimed);
            on_click(x, y);
        });
        row.add_controller(click);
        let press = gtk::GestureLongPress::builder().touch_only(true).build();
        press.connect_pressed(move |_, x, y| open(x, y));
        row.add_controller(press);
    }

    fn message_menu(self: &Rc<Self>, row: &gtk::Widget, m: &ChatMessage, x: f64, y: f64) {
        // The row was drawn with an older copy.
        let shown = self.shown_messages.borrow().iter().find(|r| r.message.id == m.id).cloned();
        let Some(shown) = shown.filter(|r| r.extra.selected.is_none()) else { return };
        let m = &shown.message;
        let menu = self.menu_of(&shown);
        if menu.n_items() == 0 {
            return;
        }
        // On the chat, not on the row: a row can be drawn again while its menu is open.
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_parent(&self.canvas);
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        popover.add_child(&reaction_picker(m, popover.upcast_ref()), "emojis");
        #[expect(clippy::cast_possible_truncation, reason = "a place on the screen")]
        if let Some(at) = row.compute_point(&self.canvas, &gtk::graphene::Point::new(x as f32, y as f32)) {
            popover.set_pointing_to(Some(&gdk::Rectangle::new(at.x() as i32, at.y() as i32, 1, 1)));
        }
        let weak = Rc::downgrade(self);
        popover.connect_closed(move |popover| {
            let (popover, weak) = (popover.clone(), weak.clone());
            // The chosen action still runs after this signal.
            glib::idle_add_local_once(move || {
                popover.unparent();
                if let Some(ui) = weak.upgrade()
                    && ui.window.visible_dialog().is_none()
                    && ui.composer.is_mapped()
                {
                    ui.composer.grab_focus();
                }
            });
        });
        popover.popup();
    }

    /// The same entries in the same order as on the Mac.
    fn menu_of(&self, r: &MessageRow) -> gio::Menu {
        let m = &r.message;
        let menu = gio::Menu::new();
        let item = |section: &gio::Menu, title: &str, action: &str| {
            let item = gio::MenuItem::new(Some(title), None);
            item.set_action_and_target_value(Some(action), Some(&m.id.to_variant()));
            section.append_item(&item);
        };
        // GTK greys out an entry whose action does not exist.
        let blocked = |section: &gio::Menu, title: &str| section.append(Some(title), Some("win.not-allowed"));
        let live = m.kind != Kind::Recalled && !matches!(m.kind, Kind::System | Kind::Notice { .. });
        if live && !matches!(m.kind, Kind::BankCard { .. } | Kind::Ecard(_) | Kind::Poll(_)) {
            let emojis = gio::Menu::new();
            let slot = gio::MenuItem::new(None, None);
            slot.set_attribute_value("custom", Some(&"emojis".to_variant()));
            emojis.append_item(&slot);
            menu.append_section(None, &emojis);
        }
        if let Kind::File { .. } = m.kind {
            let file = gio::Menu::new();
            let saved = matches!(r.received, Some(Received::Saved(_)));
            item(&file, if saved { "Mở thư mục chứa tệp" } else { "Tải về" }, "win.open-message");
            menu.append_section(None, &file);
        }
        let first = gio::Menu::new();
        if live {
            if !matches!(m.kind, Kind::BankCard { .. }) {
                item(&first, "Trả lời", "win.reply");
            }
            match m.menu.forward {
                Availability::Available => item(&first, "Chia sẻ", "win.forward"),
                Availability::Blocked => blocked(&first, "Chia sẻ"),
                Availability::Hidden => {}
            }
        }
        menu.append_section(None, &first);
        let copy = gio::Menu::new();
        if live && !m.menu.is_protected {
            let photo = matches!(m.kind, Kind::Photo { url: Some(_), .. });
            if photo {
                item(&copy, "Copy hình ảnh", "win.copy-photo");
                item(&copy, "Tải về", "win.save-photo");
            }
            if copyable(m).is_some() {
                let caption = photo || matches!(m.kind, Kind::Video { .. });
                item(&copy, if caption { "Copy chú thích" } else { "Copy tin nhắn" }, "win.copy");
            }
        }
        menu.append_section(None, &copy);
        let more = gio::Menu::new();
        if cards::selectable(m) && live {
            item(&more, "Chọn nhiều tin nhắn", "win.select-messages");
        }
        {
            let lists = &self.model.borrow().pins.lists;
            if is_pinned(lists, m) {
                if lists.get(&m.conversation_id).is_some_and(|l| l.can_pin) {
                    item(&more, "Bỏ ghim tin nhắn", "win.unpin-message");
                }
            } else if live && can_pin_message(lists, m) {
                item(&more, "Ghim tin nhắn", "win.pin-message");
            }
        }
        match m.menu.star.filter(|_| live) {
            Some(StarMode::Blocked) => blocked(&more, "Đánh dấu tin nhắn"),
            Some(_) if m.menu.starred => item(&more, "Bỏ đánh dấu tin nhắn", "win.star"),
            Some(_) => item(&more, "Đánh dấu tin nhắn", "win.star"),
            None => {}
        }
        menu.append_section(None, &more);
        if live && m.menu.is_protected {
            let note = gio::Menu::new();
            blocked(&note, "Trò chuyện này đã bật Chặn chia sẻ");
            menu.append_section(None, &note);
        }
        let last = gio::Menu::new();
        if live && m.menu.recall {
            item(&last, "Thu hồi", "win.recall");
        }
        if let Some(mode) = m.menu.delete {
            item(&last, if mode == DeleteMode::Plain { "Xóa" } else { "Xóa chỉ ở phía tôi" }, "win.delete");
        }
        menu.append_section(None, &last);
        menu
    }
}

/// The six reactions, and "Gỡ" when one of them is mine. Closes `menu` after a click.
pub(super) fn reaction_picker(m: &ChatMessage, menu: &gtk::Popover) -> gtk::Box {
    let line = gtk::Box::builder().spacing(2).build();
    let button = |title: &str, tip: &str| {
        let button = gtk::Button::builder().label(title).css_classes(["flat", "emoji"]).tooltip_text(tip).build();
        button.update_property(&[gtk::accessible::Property::Label(&format!("{tip} {title}"))]);
        let menu = menu.downgrade();
        button.connect_clicked(move |_| {
            if let Some(menu) = menu.upgrade() {
                menu.popdown();
            }
        });
        line.append(&button);
        button
    };
    for emoji in EMOJIS {
        let choice = button(emoji, "Thả biểu cảm");
        if m.reactions.iter().any(|r| r.includes_me && r.icon.emoji == emoji) {
            choice.add_css_class("me");
        }
        choice.set_action_target_value(Some(&(m.id.as_str(), emoji).to_variant()));
        choice.set_action_name(Some("win.react"));
    }
    if m.reactions.iter().any(|r| r.includes_me) {
        let remove = button("Gỡ", "Gỡ biểu cảm");
        remove.add_css_class("small");
        remove.set_action_target_value(Some(&m.id.to_variant()));
        remove.set_action_name(Some("win.remove-reactions"));
    }
    line
}

fn copyable(m: &ChatMessage) -> Option<&str> {
    match &m.kind {
        Kind::Text => Some(m.text.as_str()),
        Kind::Link { title, url, .. } => {
            let own = (!m.text.starts_with("[Link]")).then_some(m.text.as_str()).filter(|t| !t.is_empty());
            own.or(url.as_deref()).or(Some(title))
        }
        Kind::Photo { .. } | Kind::Video { .. } => cards::caption(&m.text),
        _ => None,
    }
    .filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    #[test]
    fn what_can_be_copied() {
        let mut m = demo::message("1", "a", ("2", "Lan"), 0, "xin chào");
        assert_eq!(copyable(&m), Some("xin chào"));
        m.kind = Kind::Photo { url: None, width: 1, height: 1 };
        assert_eq!(copyable(&m), Some("xin chào"));
        // The name the list shows for a photo is not its description.
        m.text = "[Hình ảnh]".to_owned();
        assert_eq!(copyable(&m), None);
        m.kind = Kind::Sticker { url: None };
        assert_eq!(copyable(&m), None);
    }
}
