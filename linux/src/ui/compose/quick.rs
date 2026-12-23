//! "Tin nhắn nhanh": "/" and a keyword list the saved texts; the dialog adds, edits and deletes them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::glib;
use olaz_api::QuickMessageRow;
use olaz_core::features;

use super::super::parts::{column, link_button, list, nothing, waiting};
use super::super::{Ui, rows};
use super::rich::Content;

#[derive(Default)]
pub struct Quick {
    pub root: gtk::Box,
    /// `None` until they were read.
    saved: RefCell<Option<Vec<QuickMessageRow>>>,
    loading: Cell<bool>,
}

/// Those whose keyword starts with what follows "/".
fn matches<'a>(draft: &str, all: &'a [QuickMessageRow]) -> Vec<&'a QuickMessageRow> {
    let Some(typed) = draft.strip_prefix('/').filter(|t| !t.contains('\n')) else { return Vec::new() };
    let typed = typed.to_lowercase();
    all.iter().filter(|q| q.keyword.to_lowercase().starts_with(&typed)).take(6).collect()
}

fn note(log: Option<String>) {
    if let Some(log) = log {
        eprintln!("olaz: {log}");
    }
}

impl Ui {
    /// They are read again when they are needed next.
    pub(in crate::ui) fn forget_quick_messages(&self) {
        self.compose.quick.saved.replace(None);
    }

    pub(super) fn refresh_quick(self: &Rc<Self>, draft: &str) {
        let quick = &self.compose.quick;
        while let Some(child) = quick.root.first_child() {
            quick.root.remove(&child);
        }
        if draft.starts_with('/') && quick.saved.borrow().is_none() {
            let ui = Rc::clone(self);
            glib::spawn_future_local(async move {
                if ui.load_quick_messages().await {
                    ui.refresh_quick(&ui.content().text);
                }
            });
        }
        let saved = quick.saved.borrow();
        let found = matches(draft, saved.as_deref().unwrap_or_default());
        // A lone "/" also leads to the dialog when nothing is saved yet.
        let open = !found.is_empty() || (draft == "/" && saved.is_some());
        quick.root.set_visible(open);
        if !open {
            return;
        }
        let head = gtk::Box::builder().css_classes(["title"]).build();
        let title = rows::label("Tin nhắn nhanh", &["small", "dim"]);
        title.set_hexpand(true);
        head.append(&title);
        let manage = link_button("Quản lý");
        manage.set_action_name(Some("win.quick-messages"));
        head.append(&manage);
        quick.root.append(&head);
        for q in found {
            let line = gtk::Box::builder().spacing(8).build();
            line.append(&rows::label(&format!("/{}", q.keyword), &["keyword"]));
            let text = rows::label(&q.text.replace('\n', " "), &[]);
            text.set_ellipsize(gtk::pango::EllipsizeMode::End);
            line.append(&text);
            let button = gtk::Button::builder().child(&line).css_classes(["flat"]).build();
            let text = q.text.clone();
            self.on_click(&button, move |ui| {
                ui.set_content(&Content { text: text.clone(), ..Content::default() });
                ui.composer.grab_focus();
            });
            quick.root.append(&button);
        }
    }

    /// Whether they were read just now.
    async fn load_quick_messages(self: &Rc<Self>) -> bool {
        let quick = &self.compose.quick;
        let Some(engine) = self.engine.as_ref().filter(|_| !quick.loading.replace(true)) else {
            let demo = self.engine.is_none() && quick.saved.borrow().is_none();
            if demo {
                quick.saved.replace(Some(crate::demo::quick_messages()));
            }
            return demo;
        };
        let (api, current) = (Arc::clone(&engine.api), quick.saved.borrow().clone());
        let answer = engine.ask(async move { features::load_quick_messages(&api, current).await }).await;
        quick.loading.set(false);
        let Some((saved, log)) = answer else { return false };
        note(log);
        quick.saved.replace(Some(saved));
        true
    }

    /// Creates one (no `id`) or changes it.
    async fn save_quick_message(&self, id: Option<String>, keyword: String, text: String) -> bool {
        let current = self.compose.quick.saved.borrow().clone();
        let Some(engine) = &self.engine else {
            let mut saved = current.unwrap_or_default();
            let new = QuickMessageRow { id: id.unwrap_or_else(|| crate::now_ms().to_string()), keyword, text };
            match saved.iter_mut().find(|q| q.id == new.id) {
                Some(old) => *old = new,
                None => saved.push(new),
            }
            self.compose.quick.saved.replace(Some(saved));
            return true;
        };
        let api = Arc::clone(&engine.api);
        let work = async move {
            features::save_quick_message(&api, current, id.as_deref(), keyword.trim(), text.trim()).await
        };
        let Some(done) = engine.ask(work).await else { return false };
        note(done.log);
        self.compose.quick.saved.replace(done.rows);
        done.ok
    }

    async fn delete_quick_message(&self, id: String) {
        let current = self.compose.quick.saved.borrow().clone();
        let saved = match &self.engine {
            Some(engine) => {
                let api = Arc::clone(&engine.api);
                engine.ask(async move { features::delete_quick_message(&api, current, &id).await }).await.flatten()
            }
            None => current.map(|all| all.into_iter().filter(|q| q.id != id).collect()),
        };
        self.compose.quick.saved.replace(saved);
    }

    /// The Mac keeps this list in its settings.
    pub(in crate::ui) fn manage_quick_messages(self: &Rc<Self>) {
        let content = column(10);
        content.add_css_class("sheet");
        let all = column(0);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&all).vexpand(true);
        content.append(&scroll.build());
        let keyword = gtk::Entry::builder().placeholder_text("Phím tắt").width_chars(10).max_width_chars(10).build();
        let text = gtk::Entry::builder().placeholder_text("Nội dung tin nhắn").hexpand(true).build();
        let save = gtk::Button::builder().label("Tạo mới").css_classes(["suggested-action"]).sensitive(false).build();
        let foot = gtk::Box::builder().spacing(8).build();
        foot.append(&keyword);
        foot.append(&text);
        foot.append(&save);
        content.append(&foot);
        let form = Rc::new(Form { all, keyword, text, save, editing: RefCell::default() });
        form.all.append(&waiting());
        for field in [&form.keyword, &form.text] {
            let weak = Rc::downgrade(&form);
            field.connect_changed(move |_| {
                if let Some(form) = weak.upgrade() {
                    let ready = [&form.keyword, &form.text].iter().all(|f| !f.text().trim().is_empty());
                    form.save.set_sensitive(ready);
                }
            });
            let save = form.save.clone();
            field.connect_activate(move |_| save.emit_clicked());
        }
        let weak = Rc::downgrade(&form);
        self.on_click(&form.save, move |ui| {
            let Some(form) = weak.upgrade() else { return };
            let ui = Rc::clone(ui);
            glib::spawn_future_local(async move {
                form.save.set_sensitive(false);
                let (id, keyword, text) = (form.editing.borrow().clone(), form.keyword.text(), form.text.text());
                if ui.save_quick_message(id, keyword.into(), text.into()).await {
                    form.edit(None);
                    ui.draw_quick_messages(&form);
                } else {
                    form.save.set_sensitive(true);
                    ui.show_toast(features::ERROR_OCCUR_TEXT);
                }
            });
        });
        let dialog = Self::sheet("Tin nhắn nhanh", 460, 420, &content);
        let (ui, owned) = (Rc::clone(self), RefCell::new(Some(Rc::clone(&form))));
        dialog.connect_closed(move |_| drop(owned.take()));
        dialog.present(Some(&self.window));
        glib::spawn_future_local(async move {
            ui.load_quick_messages().await;
            ui.draw_quick_messages(&form);
        });
    }

    fn draw_quick_messages(self: &Rc<Self>, form: &Rc<Form>) {
        while let Some(child) = form.all.first_child() {
            form.all.remove(&child);
        }
        let into = list(&form.all);
        let saved = self.compose.quick.saved.borrow().clone().unwrap_or_default();
        if saved.is_empty() {
            into.append(&nothing("Chưa có tin nhắn nhanh nào."));
        }
        for q in saved {
            let line = gtk::Box::builder().spacing(8).css_classes(["row"]).build();
            line.append(&rows::label(&format!("/{}", q.keyword), &["name"]));
            let text = rows::label(&q.text.replace('\n', " "), &["dim"]);
            text.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.set_hexpand(true);
            line.append(&text);
            let edit = gtk::Button::builder().label("Sửa").css_classes(["flat"]).build();
            let delete = gtk::Button::builder().label("Xóa").css_classes(["flat", "danger"]).build();
            line.append(&edit);
            line.append(&delete);
            into.append(&line);
            let (weak, id) = (Rc::downgrade(form), q.id.clone());
            edit.connect_clicked(move |_| {
                if let Some(form) = weak.upgrade() {
                    form.edit(Some(&q));
                }
            });
            let weak = Rc::downgrade(form);
            self.on_click(&delete, move |ui| {
                let Some(form) = weak.upgrade() else { return };
                let (ui, id) = (Rc::clone(ui), id.clone());
                glib::spawn_future_local(async move {
                    ui.delete_quick_message(id).await;
                    ui.draw_quick_messages(&form);
                });
            });
        }
    }
}

struct Form {
    all: gtk::Box,
    keyword: gtk::Entry,
    text: gtk::Entry,
    save: gtk::Button,
    /// The one being changed, by id.
    editing: RefCell<Option<String>>,
}

impl Form {
    fn edit(&self, q: Option<&QuickMessageRow>) {
        self.editing.replace(q.map(|q| q.id.clone()));
        self.save.set_label(if q.is_some() { "Lưu" } else { "Tạo mới" });
        self.keyword.set_text(q.map_or("", |q| &q.keyword));
        self.text.set_text(q.map_or("", |q| &q.text));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slash_and_a_keyword() {
        let row = |keyword: &str| QuickMessageRow { id: keyword.into(), keyword: keyword.into(), text: "x".into() };
        let all = [row("chao"), row("Chuyen"), row("đc")];
        let found = |draft: &str| matches(draft, &all).iter().map(|q| q.keyword.clone()).collect::<Vec<_>>();
        assert_eq!(found("/"), ["chao", "Chuyen", "đc"]);
        assert_eq!(found("/CH"), ["chao", "Chuyen"]);
        assert_eq!(found("/Đ"), ["đc"]);
        assert!(found("chao").is_empty() && found("/ch\n").is_empty() && found("/chaos").is_empty());
    }
}
