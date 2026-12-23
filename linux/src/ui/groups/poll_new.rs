//! "Tạo bình chọn": the Mac's `PollCreateSheet`.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;
use olaz_core::Command;
use olaz_core::polls::{PollAction, PollActionResult, PollCapabilities, PollCreateDraft, PollCreateIssue};

use super::when::{When, titled};
use super::{button, clip, column, foot, page, switch_line, text_of, wrapped};
use crate::ui::parts::list;
use crate::ui::{Ui, icon_button, rows};

struct Choice_ {
    root: gtk::Box,
    field: gtk::Entry,
    remove: gtk::Button,
    twice: gtk::Label,
}

struct Create {
    conv_id: String,
    caps: PollCapabilities,
    dialog: glib::WeakRef<adw::Dialog>,
    question: gtk::TextBuffer,
    choices: gtk::Box,
    rows: RefCell<Vec<Choice_>>,
    more: gtk::Button,
    ends: gtk::Switch,
    end: Rc<When>,
    end_row: gtk::Box,
    pin: gtk::Switch,
    multi: gtk::Switch,
    allow_add: gtk::Switch,
    hide_preview: gtk::Switch,
    anonymous: gtk::Switch,
    hint: gtk::Label,
    go: gtk::Button,
    busy: Cell<bool>,
}

impl Create {
    fn draft(&self) -> PollCreateDraft {
        PollCreateDraft {
            question: text_of(&self.question),
            options: self.rows.borrow().iter().map(|r| r.field.text().into()).collect(),
            has_deadline: self.ends.is_active(),
            deadline_ms: self.end.ms(),
            pin: self.pin.is_active(),
            multi: self.multi.is_active(),
            allow_add: self.allow_add.is_active(),
            hide_preview: self.hide_preview.is_active(),
            anonymous: self.anonymous.is_active(),
        }
    }

    fn refresh(&self) {
        let draft = self.draft();
        let config = &self.caps.config;
        let count = i64::try_from(draft.options.len()).unwrap_or(i64::MAX);
        for (at, row) in self.rows.borrow().iter().enumerate() {
            row.field.set_placeholder_text(Some(&format!("Lựa chọn {}", at + 1)));
            row.twice.set_visible(draft.is_duplicate(at));
            row.remove.set_visible(count > config.min_options);
        }
        self.more.set_visible(count < config.max_options);
        self.end_row.set_visible(draft.has_deadline);
        self.allow_add.set_sensitive(!draft.hide_preview);
        let issue = draft.issue(config, crate::now_ms());
        self.hint.set_label(&match &issue {
            None => String::new(),
            Some(PollCreateIssue::EmptyQuestion) => "Vui lòng đặt câu hỏi cho bình chọn.".to_owned(),
            Some(PollCreateIssue::Duplicate) => "Bạn đã tạo trùng phương án.".to_owned(),
            Some(PollCreateIssue::PastDeadline) => "Vui lòng chọn thời gian tương lai".to_owned(),
            Some(PollCreateIssue::TooFewOptions(least)) => {
                format!("Bạn không thể tạo bình chọn ít hơn {least} bình chọn")
            }
        });
        self.go.set_sensitive(issue.is_none() && !self.busy.get());
        let empty = draft.trimmed_question().is_empty() && draft.filled_options().is_empty();
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.set_can_close(empty && !self.busy.get());
        }
    }

    fn focus_last(&self) {
        if let Some(last) = self.rows.borrow().last() {
            last.field.grab_focus();
        }
    }

    fn add_row(self: &Rc<Self>) {
        let max = i32::try_from(self.caps.config.max_option).unwrap_or(120);
        let field = gtk::Entry::builder().hexpand(true).max_length(max).build();
        let remove = icon_button("window-close-symbolic", "Xóa lựa chọn");
        remove.add_css_class("flat");
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        line.append(&field);
        line.append(&remove);
        let twice = wrapped("Bạn đã tạo trùng phương án.", &["small", "danger"]);
        let root = column(2);
        root.append(&line);
        root.append(&twice);
        self.choices.append(&root);
        let weak = Rc::downgrade(self);
        field.connect_changed(move |_| run(&weak, Self::refresh));
        // Enter goes to the next option, and makes one after the last.
        let weak = Rc::downgrade(self);
        field.connect_activate(move |field| {
            let Some(s) = weak.upgrade() else { return };
            let at = s.rows.borrow().iter().position(|r| r.field == *field);
            let next = at.and_then(|at| s.rows.borrow().get(at + 1).map(|r| r.field.clone()));
            match next {
                Some(next) => {
                    next.grab_focus();
                }
                None if !field.text().trim().is_empty() && s.more.is_visible() => {
                    s.add_row();
                    s.focus_last();
                }
                None => {}
            }
        });
        let (weak, own) = (Rc::downgrade(self), root.downgrade());
        remove.connect_clicked(move |_| {
            let (Some(s), Some(own)) = (weak.upgrade(), own.upgrade()) else { return };
            s.rows.borrow_mut().retain(|r| r.root != own);
            s.choices.remove(&own);
            s.refresh();
        });
        self.rows.borrow_mut().push(Choice_ { root, field, remove, twice });
        self.refresh();
    }
}

fn run<T>(weak: &Weak<T>, what: impl FnOnce(&T)) {
    if let Some(s) = weak.upgrade() {
        what(&s);
    }
}

impl Ui {
    pub(super) fn create_poll(self: &Rc<Self>) {
        let Some(conv_id) = self.open_group() else { return };
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let mut caps = match &ui.engine {
                Some(engine) => engine.core.request_poll_capabilities(conv_id.clone()).await,
                None => PollCapabilities::for_conversation(&conv_id),
            };
            // The core does not look at the group's switch "Tạo mới bình chọn"; the server would refuse.
            let (roles, me) = super::roles_of(&ui, &conv_id);
            caps.can_create &= roles.can_manage(&me) || roles.settings.get("lockCreatePoll") != Some(&1);
            let why = match () {
                () if !caps.ready => "Chưa đọc được thông tin nhóm hoặc dịch vụ bình chọn của Zalo.",
                () if !caps.can_create => "Chỉ trưởng/phó nhóm được phép tạo bình chọn",
                () => return ui.draw_poll_form(conv_id, caps),
            };
            ui.explain("Tạo bình chọn", &super::say(roles.community, why), "OK").await;
        });
    }

    fn draw_poll_form(self: &Rc<Self>, conv_id: String, caps: PollCapabilities) {
        let body = column(12);
        let (area, question) = super::text_area("Nội dung bình chọn?", "Chủ đề bình chọn", 54);
        body.append(&titled("Chủ đề bình chọn", &area));
        let choices = column(6);
        body.append(&titled("Các lựa chọn", &choices));
        let more = button("Thêm lựa chọn", "");
        more.set_halign(gtk::Align::Start);
        body.append(&more);
        body.append(&rows::label("Thiết lập nâng cao", &["name"]));
        let first = PollCreateDraft::new(&caps.config, crate::now_ms());
        let end = When::new("Kết thúc lúc", first.deadline_ms);
        let end_row = gtk::Box::builder().css_classes(["row"]).spacing(10).build();
        let end_name = rows::label("Kết thúc lúc", &[]);
        end_name.set_hexpand(true);
        end_row.append(&end_name);
        end_row.append(&end.root);
        let into = list(&body);
        let add = |into: &gtk::Box, title: &str, help: &str, on: bool| {
            let (line, switch) = switch_line(title, help, on);
            into.append(&line);
            switch
        };
        let ends = add(&into, "Thời hạn bình chọn", "Tắt là không thời hạn", false);
        into.append(&end_row);
        let pin = add(&into, "Ghim lên đầu trò chuyện", "", first.pin);
        pin.set_sensitive(caps.can_pin);
        let multi = add(&into, "Chọn nhiều phương án", "", first.multi);
        let allow_add = add(&into, "Có thể thêm phương án", "", first.allow_add);
        body.append(&rows::label("Bình chọn ẩn danh", &["small", "dim"]));
        let into = list(&body);
        let hide_preview = add(&into, "Ẩn kết quả khi chưa bình chọn", "", first.hide_preview);
        let anonymous = add(&into, "Ẩn người bình chọn", "", first.anonymous);

        let content = page();
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&body);
        content.append(&scroll.vexpand(true).build());
        let hint = wrapped("", &["small", "dim"]);
        let (cancel, go) = (button("Hủy", ""), button("Tạo bình chọn", "suggested-action"));
        content.append(&foot(Some(&hint), &[&cancel, &go]));
        let dialog = Self::sheet("Tạo bình chọn", 460, 660, &content);
        let least = usize::try_from(caps.config.min_options).unwrap_or(2);
        let max_question = usize::try_from(caps.config.max_question).unwrap_or(200);
        let s = Rc::new(Create {
            conv_id,
            caps,
            dialog: dialog.downgrade(),
            question,
            choices,
            rows: RefCell::default(),
            more,
            ends,
            end,
            end_row,
            pin,
            multi,
            allow_add,
            hide_preview,
            anonymous,
            hint,
            go,
            busy: Cell::new(false),
        });
        (0..least).for_each(|_| s.add_row());
        let weak = Rc::downgrade(&s);
        s.question.connect_changed(move |buffer| {
            let text = text_of(buffer);
            let fits = clip(&text, max_question);
            if fits != text {
                // Not from inside the change itself.
                let buffer = buffer.clone();
                glib::idle_add_local_once(move || buffer.set_text(&fits));
            }
            run(&weak, Create::refresh);
        });
        let weak = Rc::downgrade(&s);
        s.more.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.add_row();
                s.focus_last();
            }
        });
        for switch in [&s.ends, &s.hide_preview] {
            let weak = Rc::downgrade(&s);
            switch.connect_active_notify(move |_| run(&weak, Create::refresh));
        }
        let weak = Rc::downgrade(&s);
        s.end.on_change(move || run(&weak, Create::refresh));
        super::closes(&cancel, &dialog);
        self.ask_before_closing(&dialog, "Bạn muốn hủy tạo bình chọn?", "Hủy tạo bình chọn", "Không");
        let weak = Rc::downgrade(&s);
        self.on_click(&s.go, move |ui| {
            if let Some(s) = weak.upgrade() {
                let ui = Rc::clone(ui);
                glib::spawn_future_local(async move { ui.send_new_poll(&s).await });
            }
        });
        super::keep(&dialog, s);
        dialog.present(Some(&self.window));
        area.child_focus(gtk::DirectionType::TabForward);
    }

    async fn send_new_poll(self: &Rc<Self>, s: &Rc<Create>) {
        s.busy.set(true);
        s.refresh();
        let command = Command::CreatePoll {
            conv_id: s.conv_id.clone(),
            draft: s.draft(),
            config: s.caps.config.clone(),
            can_pin: s.caps.can_pin,
        };
        let result = match &self.engine {
            Some(engine) => engine.core.request_poll_action(command).await,
            None => {
                self.run(command).await;
                PollActionResult::ok()
            }
        };
        s.busy.set(false);
        s.refresh();
        if !result.ok {
            return self.explain("Tạo bình chọn", result.message(PollAction::Create), "OK").await;
        }
        super::close(&s.dialog);
        if result.pin_skipped {
            self.show_toast("Đã tạo bình chọn nhưng chưa ghim được (bảng ghim đã đầy hoặc chưa kiểm tra được). Bạn có thể ghim từ menu bình chọn.");
        }
    }
}
