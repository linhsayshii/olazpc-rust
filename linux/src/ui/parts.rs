//! What every page, panel and dialog is made of. Look here before writing a new one.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, pango};
use olaz_core::Command;

use super::{Ui, rows};
use crate::demo;
use crate::model::fold;

/// Esc in a search box closes the popover or dialog around it: the box keeps the key for itself.
pub(super) fn escape_closes(search: &gtk::SearchEntry) {
    search.connect_stop_search(|search| {
        let around = |kind| search.ancestor(kind);
        if let Some(popover) = around(gtk::Popover::static_type()).and_downcast::<gtk::Popover>() {
            popover.popdown();
        } else if let Some(dialog) = around(adw::Dialog::static_type()).and_downcast::<adw::Dialog>() {
            dialog.close();
        }
    });
}

pub(super) fn column(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

pub(super) fn clear(into: &gtk::Box) {
    while let Some(child) = into.first_child() {
        into.remove(&child);
    }
}

pub(super) fn scrolled(content: &gtk::Box) -> gtk::ScrolledWindow {
    content.set_margin_start(14);
    content.set_margin_end(14);
    content.set_margin_bottom(20);
    gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(content).vexpand(true).build()
}

pub(super) fn section(into: &gtk::Box, title: &str, more: Option<gtk::Button>) -> gtk::Box {
    let line = gtk::Box::builder().css_classes(["section"]).build();
    let name = rows::label(title, &["dim"]);
    name.set_hexpand(true);
    line.append(&name);
    if let Some(more) = more {
        line.append(&more);
    }
    into.append(&line);
    list(into)
}

pub(super) fn list(into: &gtk::Box) -> gtk::Box {
    let list = column(0);
    list.add_css_class("group-list");
    into.append(&list);
    list
}

pub(super) fn link_button(text: &str) -> gtk::Button {
    gtk::Button::builder().label(text).css_classes(["link-button"]).focus_on_click(false).build()
}

pub(super) fn line(icon: &str, title: &str, detail: &str) -> gtk::Box {
    let out = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    out.append(&gtk::Image::from_icon_name(icon));
    let text = column(0);
    text.set_valign(gtk::Align::Center);
    text.append(&rows::label(title, &[]));
    if !detail.is_empty() {
        text.append(&rows::label(detail, &["small", "dim"]));
    }
    out.append(&text);
    out
}

pub(super) fn row(content: &impl IsA<gtk::Widget>) -> gtk::Button {
    gtk::Button::builder().child(content).css_classes(["row"]).focus_on_click(false).build()
}

pub(super) fn nothing(text: &str) -> gtk::Label {
    rows::label(text, &["row", "small", "dim"])
}

pub(super) fn waiting() -> gtk::Spinner {
    gtk::Spinner::builder().spinning(true).height_request(38).build()
}

pub(super) type Run = Box<dyn Fn(&Rc<Ui>)>;

pub(super) struct Item {
    pub(super) title: String,
    /// `Some` draws a check mark or its place.
    pub(super) checked: Option<bool>,
    pub(super) run: Run,
}

pub(super) fn item(title: impl Into<String>, run: impl Fn(&Rc<Ui>) + 'static) -> Item {
    Item { title: title.into(), checked: None, run: Box::new(run) }
}

/// Someone or some chat to choose in [`Ui::pick`].
#[derive(Clone)]
pub(super) struct Choice {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) avatar: Option<String>,
}

/// The wording of [`Ui::pick`]. `hint` stands where the count of chosen people will be.
pub(super) struct Pick<'a> {
    pub(super) title: &'a str,
    pub(super) search: &'a str,
    pub(super) hint: &'a str,
    pub(super) empty: &'a str,
    pub(super) yes: &'a str,
    pub(super) limit: usize,
}

impl Ui {
    pub(super) fn on_click(self: &Rc<Self>, button: &gtk::Button, run: impl Fn(&Rc<Self>) + 'static) {
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                run(&ui);
            }
        });
    }

    pub(super) fn menu(
        self: &Rc<Self>,
        content: &impl IsA<gtk::Widget>,
        tip: &str,
        items: Vec<Item>,
    ) -> gtk::MenuButton {
        let (model, actions) = (gio::Menu::new(), gio::SimpleActionGroup::new());
        for (i, item) in items.into_iter().enumerate() {
            let name = i.to_string();
            model.append(Some(&item.title), Some(&format!("menu.{name}")));
            let action = match item.checked {
                Some(on) => gio::SimpleAction::new_stateful(&name, None, &on.to_variant()),
                None => gio::SimpleAction::new(&name, None),
            };
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(ui) = weak.upgrade() {
                    (item.run)(&ui);
                }
            });
            actions.add_action(&action);
        }
        let button = gtk::MenuButton::builder().child(content).menu_model(&model).tooltip_text(tip).build();
        button.update_property(&[gtk::accessible::Property::Label(tip)]);
        button.insert_action_group("menu", Some(&actions));
        button
    }

    /// The core tells of a failure itself (`announce`).
    pub(super) async fn run(self: &Rc<Self>, command: Command) -> bool {
        if let Some(engine) = &self.engine {
            return engine.core.request_bool(command).await;
        }
        demo::act(&mut self.model.borrow_mut(), command);
        self.refresh();
        true
    }

    /// A dialog with a title bar over `content`. Present it with `dialog.present(Some(&ui.window))`.
    pub(super) fn sheet(title: &str, width: i32, height: i32, content: &impl IsA<gtk::Widget>) -> adw::Dialog {
        content.add_css_class("olaz");
        let page = adw::ToolbarView::builder().content(content).build();
        page.add_top_bar(&adw::HeaderBar::new());
        adw::Dialog::builder().title(title).child(&page).content_width(width).content_height(height).build()
    }

    /// Asks for one line of text. `None` when the user leaves; never the old value or an empty one.
    pub(super) async fn ask_text(&self, title: &str, old: &str, hint: &str, max: i32, yes: &str) -> Option<String> {
        let dialog = adw::AlertDialog::new(Some(title), None);
        let field =
            gtk::Entry::builder().text(old).placeholder_text(hint).max_length(max).activates_default(true).build();
        dialog.set_extra_child(Some(&field));
        dialog.add_responses(&[("cancel", "Hủy"), ("save", yes)]);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("save"));
        dialog.set_close_response("cancel");
        dialog.set_response_enabled("save", false);
        let (weak, old) = (dialog.downgrade(), old.trim().to_owned());
        field.connect_changed(move |field| {
            if let Some(dialog) = weak.upgrade() {
                let text = field.text();
                dialog.set_response_enabled("save", !text.trim().is_empty() && text.trim() != old);
            }
        });
        let answer = dialog.choose_future(Some(&self.window)).await;
        (answer == "save").then(|| field.text().trim().to_owned())
    }

    /// Lets the user tick people or chats. `None` when they leave without the button.
    pub(super) async fn pick(&self, ask: Pick<'_>, choices: Vec<Choice>) -> Option<Vec<String>> {
        self.pick_over(&self.window, ask, choices).await
    }

    /// [`Self::pick`] over another window.
    pub(super) async fn pick_over(
        &self,
        parent: &impl IsA<gtk::Widget>,
        ask: Pick<'_>,
        choices: Vec<Choice>,
    ) -> Option<Vec<String>> {
        let mut choices: Vec<(String, Choice)> = choices.into_iter().map(|c| (fold(&c.name), c)).collect();
        choices.sort_by(|a, b| a.0.cmp(&b.0));
        let picked: Rc<RefCell<BTreeSet<String>>> = Rc::default();
        let search = gtk::SearchEntry::builder().placeholder_text(ask.search).build();
        escape_closes(&search);
        let list = column(0);
        let count = rows::label(ask.hint, &["small", "dim"]);
        count.set_hexpand(true);
        let add = gtk::Button::builder().label(ask.yes).css_classes(["suggested-action"]).sensitive(false).build();
        let foot = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        foot.append(&count);
        foot.append(&add);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .margin_start(14)
            .margin_end(14)
            .margin_bottom(14)
            .css_classes(["picker"])
            .build();
        content.append(&search);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&list);
        content.append(&scroll.vexpand(true).build());
        content.append(&foot);
        let dialog = Self::sheet(ask.title, 380, 520, &content);

        let (images, chosen, button) = (Rc::clone(&self.images), Rc::clone(&picked), add.clone());
        let (hint, empty, limit) = (ask.hint.to_owned(), ask.empty.to_owned(), ask.limit);
        let fill = move |query: &str| {
            clear(&list);
            let query = fold(query);
            let mut found = choices.iter().filter(|c| c.0.contains(&query)).peekable();
            if found.peek().is_none() {
                list.append(&nothing(if query.is_empty() { &empty } else { "Không tìm thấy" }));
            }
            // shortcut: 200 at a time, the search finds the others; a list view would show them all.
            for (_, choice) in found.take(200) {
                let person = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                person.append(&rows::avatar(choice.avatar.as_deref(), &choice.name, 30, &images));
                let label = rows::label(&choice.name, &[]);
                label.set_ellipsize(pango::EllipsizeMode::End);
                person.append(&label);
                let on = chosen.borrow().contains(&choice.id);
                let check = gtk::CheckButton::builder().child(&person).active(on).build();
                let (id, chosen, count, button) =
                    (choice.id.clone(), Rc::clone(&chosen), count.clone(), button.clone());
                let hint = hint.clone();
                check.connect_toggled(move |check| {
                    let full = check.is_active() && chosen.borrow().len() >= limit;
                    if full {
                        check.set_active(false);
                        return count.set_label(&format!("Chỉ chọn được tối đa {limit}"));
                    }
                    let mut chosen = chosen.borrow_mut();
                    if check.is_active() {
                        chosen.insert(id.clone())
                    } else {
                        chosen.remove(&id)
                    };
                    button.set_sensitive(!chosen.is_empty());
                    count.set_label(&match chosen.len() {
                        0 => hint.clone(),
                        n => format!("Đã chọn {n}"),
                    });
                });
                list.append(&check);
            }
        };
        fill("");
        search.connect_search_changed(move |search| fill(&search.text()));
        let (done, mut answer) = tokio::sync::mpsc::unbounded_channel();
        let (yes, picker) = (done.clone(), dialog.downgrade());
        add.connect_clicked(move |_| {
            let _ = yes.send(Some(picked.borrow().iter().cloned().collect()));
            if let Some(picker) = picker.upgrade() {
                picker.close();
            }
        });
        dialog.connect_closed(move |_| {
            let _ = done.send(None);
        });
        dialog.present(Some(parent));
        search.grab_focus();
        answer.recv().await.flatten()
    }
}
