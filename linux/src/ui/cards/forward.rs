//! "Chia sẻ": sends messages on to other chats.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{glib, pango};
use olaz_core::conversations::message_preview_label;
use olaz_core::{Command, ForwardOutcome, ForwardRequest};
use olaz_wire::{ChatMessage, Kind};

use super::media::cover;
use crate::model::{Model, fold};
use crate::ui::Ui;
use crate::ui::parts::{Choice, column, nothing};
use crate::ui::rows::{avatar, label};

/// The picture beside the text of what is shared. Not for an encrypted photo.
fn thumbnail(m: &ChatMessage) -> Option<&str> {
    match &m.kind {
        Kind::Photo { url, .. } if !m.is_e2ee => url.as_deref(),
        Kind::Sticker { url } | Kind::Gif { url } => url.as_deref(),
        Kind::Video { thumbnail, .. } | Kind::Link { thumbnail, .. } => thumbnail.as_deref(),
        _ => None,
    }
}

/// Every chat that can be seen, the one used last first.
fn targets(model: &Model) -> Vec<Choice> {
    let mine = model.session.self_conversation_id.as_deref();
    let mut chats: Vec<_> = model.conversations.iter().filter(|c| !model.flags.is_hidden(&c.id)).collect();
    chats.sort_by_key(|c| std::cmp::Reverse(c.preview.as_ref().and_then(|p| p.date_ms)));
    chats
        .into_iter()
        .map(|c| Choice {
            id: c.id.clone(),
            name: if mine == Some(&c.id) { "Cloud của tôi".to_owned() } else { c.name.clone() },
            avatar: c.avatar.clone(),
        })
        .collect()
}

impl Ui {
    /// The core asks for the sheet by putting a request into its state.
    pub(super) fn refresh_forward(self: &Rc<Self>) {
        let Some(request) = self.model.borrow().forward.clone() else { return self.cards.forward.set(0) };
        // An id is never 0: the core counts from 1.
        if self.cards.forward.replace(request.id) != request.id {
            self.show_forward(&request);
        }
    }

    fn show_forward(self: &Rc<Self>, request: &ForwardRequest) {
        let m = &request.message;
        let content = column(10);
        content.set_margin_start(16);
        content.set_margin_end(16);
        content.set_margin_bottom(16);
        content.add_css_class("picker");

        let shared = gtk::Box::builder().spacing(10).css_classes(["card", "card-text"]).build();
        if let Some(url) = thumbnail(m) {
            shared.append(&cover(Some(url), 40, 40, &self.paint()));
        }
        let lines = column(1);
        lines.set_hexpand(true);
        lines.append(&label("Nội dung chia sẻ", &["small", "dim"]));
        let text = message_preview_label(m);
        let text = label(if text.trim().is_empty() { "Tin nhắn" } else { &text }, &[]);
        text.set_wrap(true);
        text.set_wrap_mode(pango::WrapMode::WordChar);
        text.set_width_chars(20);
        text.set_lines(2);
        text.set_ellipsize(pango::EllipsizeMode::End);
        lines.append(&text);
        if !request.more.is_empty() {
            lines.append(&label(&format!("và {} tin nhắn khác", request.more.len()), &["small", "dim"]));
        }
        shared.append(&lines);
        content.append(&shared);

        let search = gtk::SearchEntry::builder().placeholder_text("Tìm kiếm hội thoại cần chia sẻ").build();
        content.append(&search);
        let list = column(0);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&list);
        content.append(&scroll.vexpand(true).build());
        let caption = gtk::Entry::builder().placeholder_text("Nhập tin nhắn...").build();
        content.append(&caption);
        let why = label("", &["small", "error"]);
        why.set_wrap(true);
        why.set_width_chars(20);
        why.set_visible(false);
        content.append(&why);
        let foot = gtk::Box::builder().spacing(10).build();
        let count = label("Chọn hội thoại để chia sẻ", &["small", "dim"]);
        count.set_hexpand(true);
        let send = gtk::Button::builder().label("Chia sẻ").css_classes(["suggested-action"]).sensitive(false).build();
        foot.append(&count);
        foot.append(&send);
        content.append(&foot);
        let dialog = Self::sheet("Chia sẻ", 440, 580, &content);

        let picked: Rc<RefCell<BTreeSet<String>>> = Rc::default();
        let choices = targets(&self.model.borrow());
        let fill = {
            let (images, picked, send) = (Rc::clone(&self.images), Rc::clone(&picked), send.clone());
            move |query: &str| {
                while let Some(child) = list.first_child() {
                    list.remove(&child);
                }
                let query = fold(query);
                let mut found = choices.iter().filter(|c| fold(&c.name).contains(&query)).peekable();
                if found.peek().is_none() {
                    list.append(&nothing("Không tìm thấy"));
                }
                // shortcut: 100 at a time, the search finds the others; a list view would show them all.
                for choice in found.take(100) {
                    let line = gtk::Box::builder().spacing(10).build();
                    line.append(&avatar(choice.avatar.as_deref(), &choice.name, 34, &images));
                    let name = label(&choice.name, &[]);
                    name.set_ellipsize(pango::EllipsizeMode::End);
                    line.append(&name);
                    let on = picked.borrow().contains(&choice.id);
                    let check = gtk::CheckButton::builder().child(&line).active(on).build();
                    let (id, picked, count, send) =
                        (choice.id.clone(), Rc::clone(&picked), count.clone(), send.clone());
                    check.connect_toggled(move |check| {
                        let mut picked = picked.borrow_mut();
                        if check.is_active() {
                            picked.insert(id.clone())
                        } else {
                            picked.remove(&id)
                        };
                        send.set_sensitive(!picked.is_empty());
                        count.set_label(&match picked.len() {
                            0 => "Chọn hội thoại để chia sẻ".to_owned(),
                            n => format!("Đã chọn {n}"),
                        });
                    });
                    list.append(&check);
                }
            }
        };
        fill("");
        search.connect_search_changed(move |search| fill(&search.text()));

        let (weak, sheet) = (Rc::downgrade(self), dialog.downgrade());
        send.connect_clicked(move |send| {
            let Some(ui) = weak.upgrade() else { return };
            let targets: Vec<String> = picked.borrow().iter().cloned().collect();
            let command =
                Command::ForwardAll { targets, caption: caption.text().trim().to_owned(), now_ms: crate::now_ms() };
            send.set_sensitive(false);
            why.set_visible(false);
            let (send, why, sheet) = (send.clone(), why.clone(), sheet.clone());
            glib::spawn_future_local(async move {
                let answer = match &ui.engine {
                    Some(engine) => engine.core.request_forward_outcome(command).await,
                    None => {
                        ui.tell(command);
                        ForwardOutcome::Done(None)
                    }
                };
                if let ForwardOutcome::Failed(text) = &answer {
                    why.set_label(text);
                    why.set_visible(true);
                    return send.set_sensitive(true);
                }
                if let Some(sheet) = sheet.upgrade() {
                    sheet.close();
                }
                if let ForwardOutcome::Done(Some(text)) | ForwardOutcome::Pending(text) = answer {
                    ui.show_toast(&text);
                }
            });
        });
        let weak = Rc::downgrade(self);
        dialog.connect_closed(move |_| {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(ui) = weak.upgrade() {
                    if ui.model.borrow().forward.is_some() {
                        ui.tell(Command::ClearForwardRequest);
                    }
                    ui.composer.grab_focus();
                }
            });
        });
        dialog.present(Some(&self.window));
        search.grab_focus();
    }
}
