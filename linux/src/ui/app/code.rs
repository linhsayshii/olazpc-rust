//! Four digits: the field, and the dialog that asks for them.

use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::ui::{parts, rows};

/// Calls `done` with the 4th digit and starts again.
pub(super) fn code_field(done: impl Fn(String) + 'static) -> gtk::Entry {
    let field = gtk::Entry::builder()
        .visibility(false)
        .max_length(4)
        .input_purpose(gtk::InputPurpose::Pin)
        .xalign(0.5)
        .width_chars(8)
        .halign(gtk::Align::Center)
        .css_classes(["code"])
        .build();
    field.update_property(&[gtk::accessible::Property::Label("Nhập mã khóa, 4 chữ số")]);
    field.connect_map(|field| {
        field.grab_focus();
    });
    let done = Rc::new(done);
    field.connect_changed(move |field| {
        let text = field.text();
        let digits: String = text.chars().filter(char::is_ascii_digit).collect();
        if digits == text && digits.len() < 4 {
            return;
        }
        let (field, done, all_digits) = (field.clone(), Rc::clone(&done), digits == text);
        // Later: the entry takes no change inside its own signal, and the 4th dot shows before the check, which holds
        // the program for a moment.
        glib::timeout_add_local_once(Duration::from_millis(30), move || {
            if all_digits {
                field.set_text("");
                done(digits);
            } else {
                field.set_text(&digits);
                field.set_position(-1);
            }
        });
    });
    field
}

pub(super) struct CodeSheet {
    dialog: adw::Dialog,
    prompt: gtk::Label,
    error: gtk::Label,
    field: adw::Bin,
    /// `None` when the dialog was closed.
    pub(super) answer: UnboundedSender<Option<String>>,
    answers: UnboundedReceiver<Option<String>>,
}

impl CodeSheet {
    pub(super) fn open(over: &impl IsA<gtk::Widget>, title: &str) -> Self {
        let (answer, answers) = unbounded_channel();
        let page = parts::column(14);
        page.add_css_class("olaz");
        page.add_css_class("code-sheet");
        let line = |class: &str| {
            let label = rows::label("", &[class]);
            label.set_xalign(0.5);
            label.set_justify(gtk::Justification::Center);
            label.set_wrap(true);
            label.set_width_chars(34);
            label.set_max_width_chars(34);
            label
        };
        let heading = line("big-name");
        heading.set_label(title);
        let (prompt, error) = (line("dim"), line("error-text"));
        let sent = answer.clone();
        let field = adw::Bin::builder()
            .child(&code_field(move |code| {
                let _ = sent.send(Some(code));
            }))
            .build();
        let cancel = gtk::Button::builder().label("Hủy").halign(gtk::Align::Center).build();
        for widget in [heading.upcast_ref::<gtk::Widget>(), prompt.upcast_ref(), field.upcast_ref(), error.upcast_ref()]
        {
            page.append(widget);
        }
        page.append(&cancel);
        let dialog = adw::Dialog::builder().title(title).child(&page).content_width(380).build();
        let sheet = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(sheet) = sheet.upgrade() {
                sheet.close();
            }
        });
        let closed = answer.clone();
        dialog.connect_closed(move |_| {
            let _ = closed.send(None);
        });
        dialog.present(Some(over));
        Self { dialog, prompt, error, field, answer, answers }
    }

    pub(super) fn say(&self, prompt: &str, error: &str) {
        self.prompt.set_label(prompt);
        self.error.set_label(error);
        self.error.set_visible(!error.is_empty());
    }

    /// Something else than the plain field; it answers through [`Self::answer`].
    pub(super) fn set_field(&self, field: &impl IsA<gtk::Widget>) {
        self.field.set_child(Some(field));
    }

    /// `None` when the user left.
    pub(super) async fn code(&mut self) -> Option<String> {
        self.answers.recv().await.flatten()
    }

    pub(super) fn close(&self) {
        self.dialog.close();
    }
}
