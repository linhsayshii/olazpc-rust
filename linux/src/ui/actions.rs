//! What can be done to a message: reply, react, copy, recall, delete.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use olaz_core::Command;
use olaz_core::conversations::message_preview_label;
use olaz_wire::{ChatMessage, DeleteMode, Kind};

use super::{Ui, icon_button, rows};
use crate::demo;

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
            }
        });
        self.on_message("recall", one, |ui, m, _| match &ui.engine {
            Some(engine) => engine.core.send(Command::Recall {
                conv_id: m.conversation_id,
                msg_id: m.id,
                is_e2ee_thread: None,
                now_ms: crate::now_ms(),
            }),
            None => ui.change_demo(&m, |list, at| list[at].kind = Kind::Recalled),
        });
        self.on_message("delete", one, |ui, m, _| ui.delete(m));
        if let Ok(pair) = glib::VariantTy::new("(ss)") {
            self.on_message("react", pair, |ui, m, emoji| ui.react(&m, emoji));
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
    fn react(self: &Rc<Self>, m: &ChatMessage, emoji: &str) {
        match &self.engine {
            Some(engine) => engine.core.send(Command::React {
                conv_id: m.conversation_id.clone(),
                msg_id: m.id.clone(),
                emoji: emoji.to_owned(),
                remove_all: false,
                now_ms: crate::now_ms(),
            }),
            None => self.change_demo(m, |list, at| demo::react(&mut list[at], emoji)),
        }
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

    // shortcut: asks first every time; show the core's `delete_undo` as the Mac's undo bar and ask only for `ForMe`.
    fn delete(self: &Rc<Self>, m: ChatMessage) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            if !ui.confirm("Xóa tin nhắn", "Tin nhắn sẽ chỉ bị xóa ở phía bạn.", "Xóa").await {
                return;
            }
            match &ui.engine {
                Some(engine) => engine.core.send(Command::DeleteForMe {
                    conv_id: m.conversation_id,
                    msg_id: m.id,
                    confirmed: true,
                    now_ms: crate::now_ms(),
                }),
                None => ui.change_demo(&m, |list, at| {
                    list.remove(at);
                }),
            }
        });
    }

    fn change_demo(self: &Rc<Self>, m: &ChatMessage, change: impl FnOnce(&mut Vec<ChatMessage>, usize)) {
        if let Some(list) = self.model.borrow_mut().windows.get_mut(&m.conversation_id)
            && let Some(at) = list.iter().position(|x| x.id == m.id)
        {
            change(list, at);
        }
        self.refresh_chat();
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

    fn message_menu(&self, row: &gtk::Widget, m: &ChatMessage, x: f64, y: f64) {
        let menu = gio::Menu::new();
        let live = m.kind != Kind::Recalled;
        let item = |section: &gio::Menu, title: &str, action: &str| {
            let item = gio::MenuItem::new(Some(title), None);
            item.set_action_and_target_value(Some(action), Some(&m.id.to_variant()));
            section.append_item(&item);
        };
        if live {
            let emojis = gio::Menu::new();
            let slot = gio::MenuItem::new(None, None);
            slot.set_attribute_value("custom", Some(&"emojis".to_variant()));
            emojis.append_item(&slot);
            menu.append_section(None, &emojis);
        }
        let first = gio::Menu::new();
        if live {
            item(&first, "Trả lời", "win.reply");
            if !m.menu.is_protected && copyable(m).is_some() {
                item(&first, "Copy tin nhắn", "win.copy");
            }
        }
        menu.append_section(None, &first);
        let last = gio::Menu::new();
        if live && m.menu.recall {
            item(&last, "Thu hồi", "win.recall");
        }
        if let Some(mode) = m.menu.delete {
            item(&last, if mode == DeleteMode::Plain { "Xóa" } else { "Xóa chỉ ở phía tôi" }, "win.delete");
        }
        menu.append_section(None, &last);
        if first.n_items() + last.n_items() == 0 {
            return;
        }

        // On the chat, not on the row: a row can be drawn again while its menu is open.
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_parent(&self.canvas);
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        if live {
            let line = gtk::Box::builder().spacing(2).build();
            for emoji in EMOJIS {
                let mine = m.reactions.iter().any(|r| r.includes_me && r.icon.emoji == emoji);
                let button = gtk::Button::builder().label(emoji).css_classes(["flat", "emoji"]).build();
                if mine {
                    button.add_css_class("me");
                }
                button.set_tooltip_text(Some(if mine { "Gỡ biểu cảm" } else { "Thả biểu cảm" }));
                button.set_action_target_value(Some(&(m.id.as_str(), emoji).to_variant()));
                button.set_action_name(Some("win.react"));
                let menu = popover.downgrade();
                button.connect_clicked(move |_| {
                    if let Some(menu) = menu.upgrade() {
                        menu.popdown();
                    }
                });
                line.append(&button);
            }
            popover.add_child(&line, "emojis");
        }
        #[expect(clippy::cast_possible_truncation, reason = "a place on the screen")]
        if let Some(at) = row.compute_point(&self.canvas, &gtk::graphene::Point::new(x as f32, y as f32)) {
            popover.set_pointing_to(Some(&gdk::Rectangle::new(at.x() as i32, at.y() as i32, 1, 1)));
        }
        let (window, composer) = (self.window.clone(), self.composer.clone());
        popover.connect_closed(move |popover| {
            let (popover, window, composer) = (popover.clone(), window.clone(), composer.clone());
            // The chosen action still runs after this signal.
            glib::idle_add_local_once(move || {
                popover.unparent();
                if window.visible_dialog().is_none() {
                    composer.grab_focus();
                }
            });
        });
        popover.popup();
    }
}

fn copyable(m: &ChatMessage) -> Option<&str> {
    match &m.kind {
        Kind::Text => Some(m.text.as_str()),
        Kind::Link { title, url, .. } => {
            let own = (!m.text.starts_with("[Link]")).then_some(m.text.as_str()).filter(|t| !t.is_empty());
            own.or(url.as_deref()).or(Some(title))
        }
        Kind::Photo { .. } | Kind::Video { .. } => Some(m.text.as_str()).filter(|t| !t.starts_with('[')),
        _ => None,
    }
    .filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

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
