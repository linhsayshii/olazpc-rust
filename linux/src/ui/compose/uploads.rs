//! The row of a file of mine on its way: how far it is, "Hủy", and "Gửi lại" once it was stopped.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use olaz_core::Command;
use olaz_core::composer::ComposerOutcome;
use olaz_wire::{ChatMessage, Kind, Status};

use super::super::rows::{self, Paint};
use super::super::{Ui, icon_button};

#[derive(Default)]
pub struct Uploads {
    /// How far each file is (0 to 1), by client id.
    parts: RefCell<HashMap<String, f64>>,
    /// The rows on the screen, by client id: a row is not drawn again for every percent.
    rows: RefCell<HashMap<String, Row>>,
}

struct Row {
    root: glib::WeakRef<gtk::Box>,
    size: i64,
    detail: gtk::Label,
    bar: gtk::ProgressBar,
    stop: gtk::Button,
    again: gtk::Button,
}

/// "12.34 / 290 MB", as Zalo PC writes it.
fn progress_text(sent: i64, total: i64) -> String {
    let (mut total, mut sent, mut unit) = (total.max(0) as f64, sent.max(0) as f64, 0);
    while total > 1024.0 {
        (total, sent, unit) = (total / 1024.0, sent / 1024.0, unit + 1);
    }
    let total = (total * 100.0).ceil() / 100.0;
    let unit = ["B", "KB", "MB", "GB"].get(unit).unwrap_or(&"");
    format!("{:.2} / {total} {unit}", sent.min(total))
}

/// Whether `id` is what the upload of this message is known by.
fn is(m: &ChatMessage, id: &str) -> bool {
    m.id == id || m.client_id == id
}

/// `None` for a file that is not on its way: it looks like any other.
pub fn card(m: &ChatMessage, name: &str, sign: &str, size: i64, paint: &Paint) -> Option<gtk::Widget> {
    let ui = paint.ui.upgrade()?;
    let id = if m.client_id.is_empty() { &m.id } else { &m.client_id };
    if !m.is_mine || !(m.status == Status::Sending || ui.model.borrow().cancelled_uploads.contains(id)) {
        return None;
    }
    let out = gtk::Box::builder().spacing(10).css_classes(["upload"]).build();
    out.append(&rows::card(sign, name, ""));
    let detail = rows::label("", &["status"]);
    let bar = gtk::ProgressBar::new();
    // Under the name, in the column that `card` made.
    if let Some(text) = out.first_child().and_then(|card| card.last_child()).and_downcast::<gtk::Box>() {
        text.set_size_request(150, -1);
        text.append(&detail);
        text.append(&bar);
    }
    let stop = icon_button("window-close-symbolic", "Hủy");
    let again = gtk::Button::builder().label("Gửi lại").css_classes(["flat"]).valign(gtk::Align::Center).build();
    let key = id.clone();
    ui.on_click(&stop, move |ui| ui.cancel_upload(&key));
    let (conv_id, cli_id) = (m.conversation_id.clone(), id.clone());
    ui.on_click(&again, move |ui| ui.resend_upload(conv_id.clone(), cli_id.clone()));
    out.append(&stop);
    out.append(&again);
    let row = Row { root: out.downgrade(), size, detail, bar, stop, again };
    ui.dress_upload(id, &row);
    ui.compose.uploads.rows.borrow_mut().insert(id.clone(), row);
    Some(out.upcast())
}

impl Ui {
    fn dress_upload(&self, id: &str, row: &Row) {
        let cancelled = self.model.borrow().cancelled_uploads.iter().any(|c| c == id);
        let part = self.compose.uploads.parts.borrow().get(id).copied();
        let done = part.unwrap_or(0.0);
        #[expect(clippy::cast_possible_truncation, reason = "at most the size itself")]
        let sent = (done * row.size as f64) as i64;
        row.detail.set_label(&if cancelled { "Đã hủy".to_owned() } else { progress_text(sent, row.size) });
        row.bar.set_fraction(done);
        row.bar.set_visible(!cancelled);
        // Once every byte is up only the message is left to post: nothing to stop any more.
        row.stop.set_visible(!cancelled && part.is_some_and(|p| p < 1.0));
        row.again.set_visible(cancelled);
    }

    /// What the host tells about a file; `None` when its upload ended.
    pub(in crate::ui) fn upload_went(&self, id: &str, part: Option<f64>) {
        match part {
            Some(part) => self.compose.uploads.parts.borrow_mut().insert(id.to_owned(), part),
            None => self.compose.uploads.parts.borrow_mut().remove(id),
        };
        let mut rows = self.compose.uploads.rows.borrow_mut();
        rows.retain(|_, row| row.root.upgrade().is_some());
        if let Some(row) = rows.get(id).filter(|_| part.is_some()) {
            self.dress_upload(id, row);
        }
    }

    /// After the core took a stopped file off its list or put it there.
    pub(super) fn refresh_uploads(&self) {
        for (id, row) in &*self.compose.uploads.rows.borrow() {
            if row.root.upgrade().is_some() {
                self.dress_upload(id, row);
            }
        }
    }

    fn cancel_upload(self: &Rc<Self>, id: &str) {
        let Some(engine) = &self.engine else {
            {
                let mut model = self.model.borrow_mut();
                model.cancelled_uploads.push(id.to_owned());
                model.windows.values_mut().flatten().filter(|m| is(m, id)).for_each(|m| m.status = Status::Failed);
            }
            return self.refresh();
        };
        engine.cancel_upload(id);
    }

    fn resend_upload(self: &Rc<Self>, conv_id: String, cli_id: String) {
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let Some(engine) = &ui.engine else {
                ui.model.borrow_mut().cancelled_uploads.retain(|c| *c != cli_id);
                return ui.demo_upload(&cli_id);
            };
            let command = Command::ResendCancelledUpload { conv_id, cli_id, now_ms: crate::now_ms() };
            if let ComposerOutcome::Failed(why) | ComposerOutcome::Pending(why) =
                engine.core.request_composer_outcome(command).await
                && !why.is_empty()
            {
                ui.show_toast(&why);
            }
        });
    }

    /// Lets the file of a message made up in the demo go up in some seconds.
    pub(super) fn demo_upload(self: &Rc<Self>, id: &str) {
        let status = |ui: &Self, status: Status| {
            let mut model = ui.model.borrow_mut();
            let mine = |m: &&mut ChatMessage| is(m, id) && matches!(m.kind, Kind::File { .. });
            let found = model.windows.values_mut().flatten().find(mine);
            found.map(|m| m.status = status).is_some()
        };
        if !status(self, Status::Sending) {
            return;
        }
        self.upload_went(id, Some(0.0));
        self.refresh();
        let (weak, id) = (Rc::downgrade(self), id.to_owned());
        glib::spawn_future_local(async move {
            for step in 1..=40 {
                glib::timeout_future(Duration::from_millis(150)).await;
                let Some(ui) = weak.upgrade() else { return };
                if ui.model.borrow().cancelled_uploads.contains(&id) {
                    return ui.upload_went(&id, None);
                }
                ui.upload_went(&id, Some(f64::from(step) / 40.0));
            }
            let Some(ui) = weak.upgrade() else { return };
            ui.upload_went(&id, None);
            {
                let mut model = ui.model.borrow_mut();
                let sent = model.windows.values_mut().flatten().find(|m| is(m, &id));
                sent.into_iter().for_each(|m| m.status = Status::Sent);
            }
            ui.refresh();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::progress_text;

    #[test]
    fn progress_reads_as_on_zalo_pc() {
        assert_eq!(progress_text(12_939_428, 304_087_040), "12.34 / 290 MB");
        assert_eq!(progress_text(0, 1024), "0.00 / 1024 B");
        assert_eq!(progress_text(2000, 1500), "1.47 / 1.47 KB");
        assert_eq!(progress_text(5, 0), "0.00 / 0 B");
    }
}
