//! Settings ▸ "Dữ liệu" (the Mac's `DataSettings`): what Olaz keeps here, the backup for the phone, export and import.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gio, glib};
use olaz_core::pc_backup::{BackupInfo, backup_status, create_backup};
use tokio::sync::mpsc::unbounded_channel;

use super::settings::{setting, wrapped};
use crate::data::{self, ChatData, TransferError, Usage};
use crate::model::fold;
use crate::ui::{Ui, parts, rows};

const WITH_FILES: &str = "olaz.exportIncludeMedia";

#[derive(Default)]
pub(super) struct DataTab {
    /// Goes up when the tab shows something else. Its own: each percent would draw the other tabs again too.
    pub(super) rev: Cell<u32>,
    usage: RefCell<Option<Usage>>,
    /// Percent of the measuring that runs.
    measuring: Cell<Option<i64>>,
    note: RefCell<String>,
    /// The outer `None`: asking.
    backup: RefCell<Option<Option<BackupInfo>>>,
    backing_up: RefCell<Option<(f64, String)>>,
    backup_note: RefCell<String>,
    /// An export or import runs.
    moving: Cell<bool>,
    moved: RefCell<String>,
}

impl DataTab {
    pub(super) fn load(&self, ui: &Rc<Ui>) {
        self.note.take();
        if !self.moving.get() {
            self.moved.take();
        }
        ui.measure();
        ui.ask_backup();
    }
}

fn bytes(size: u64) -> String {
    rows::size_text(i64::try_from(size).unwrap_or(i64::MAX))
}

fn when(ms: i64, format: &str) -> String {
    rows::local(ms).and_then(|t| t.format(format).ok()).map(String::from).unwrap_or_default()
}

impl Ui {
    /// As the account's folder is named, so not `Model::my_uid`, which takes a prefix off.
    fn my_uid(&self) -> String {
        self.model.borrow().session.profile.as_ref().map(|p| p.user_id.clone()).unwrap_or_default()
    }

    fn data_changed(self: &Rc<Self>) {
        let rev = &self.app.settings.data.rev;
        rev.set(rev.get().wrapping_add(1));
        self.refresh_settings();
    }

    fn measure(self: &Rc<Self>) {
        let tab = &self.app.settings.data;
        if tab.measuring.replace(Some(0)).is_some() {
            return;
        }
        self.data_changed();
        let chats = {
            let model = self.model.borrow();
            let shown = model.conversations.iter().filter(|c| !model.flags.is_hidden(&c.id));
            shown.cloned().collect::<Vec<_>>()
        };
        let (ui, uid) = (Rc::clone(self), self.my_uid());
        glib::spawn_future_local(async move {
            let usage = match &ui.engine {
                None => tab_of(&ui).usage.borrow().clone().or_else(|| Some(demo_usage(chats))),
                Some(engine) => {
                    let (tell, mut told) = unbounded_channel();
                    let weak = Rc::downgrade(&ui);
                    glib::spawn_future_local(async move {
                        while let (Some(percent), Some(ui)) = (told.recv().await, weak.upgrade()) {
                            if tab_of(&ui).measuring.get().is_some() {
                                tab_of(&ui).measuring.set(Some(percent));
                                ui.data_changed();
                            }
                        }
                    });
                    let core = Arc::clone(&engine.core);
                    let last = std::sync::atomic::AtomicI64::new(0);
                    let progress = move |ratio: f64| {
                        let percent = (ratio * 100.0) as i64;
                        if last.swap(percent, std::sync::atomic::Ordering::Relaxed) != percent {
                            let _ = tell.send(percent);
                        }
                    };
                    let scan = async move { data::scan(&core, &crate::data_dir(), &uid, chats, progress).await };
                    engine.ask(scan).await
                }
            };
            tab_of(&ui).measuring.set(None);
            tab_of(&ui).usage.replace(usage);
            ui.data_changed();
        });
    }

    pub(super) fn draw_data(self: &Rc<Self>, page: &gtk::Box) {
        self.draw_usage(page);
        self.draw_backup(page);
        self.draw_transfer(page);
    }

    fn draw_usage(self: &Rc<Self>, page: &gtk::Box) {
        let tab = &self.app.settings.data;
        let usage = tab.usage.borrow();
        let measuring = tab.measuring.get();
        let list = parts::section(page, "Quản lý dữ liệu", None);
        let total = match (measuring, &*usage) {
            (Some(percent), _) => rows::label(&format!("Đang tính toán... {percent}%"), &["dim"]),
            (None, Some(usage)) => rows::label(&bytes(usage.total()), &["number"]),
            _ => rows::label("", &[]),
        };
        setting(&list, "Dung lượng Zalo sử dụng", "", Some(total.upcast_ref()));
        let line = |title: &str, detail: &str, size: Option<u64>, act: Option<gtk::Button>| {
            let row = setting(&list, title, detail, None);
            row.append(&rows::label(&size.map(bytes).unwrap_or_default(), &["dim", "number"]));
            if let Some(act) = act {
                act.set_sensitive(measuring.is_none() && size.is_some_and(|s| s > 0));
                row.append(&act);
            }
        };
        let system = "Tin nhắn văn bản và dữ liệu liệu cần thiết để vận hành ứng dụng";
        line("Dữ liệu hệ thống", system, usage.as_ref().map(|u| u.system), None);
        line(
            "Dữ liệu trò chuyện",
            "Dữ liệu ảnh, video, file, và tệp ghi âm của bạn được lưu trên máy này",
            usage.as_ref().map(Usage::chat_bytes),
            Some(self.press("Xem và dọn dẹp", |ui| ui.show_chat_data())),
        );
        line(
            "Bộ nhớ đệm",
            "Dữ liệu tạm sinh ra để tăng tốc ứng dụng, có thể dọn dẹp để giải phóng dung lượng",
            usage.as_ref().map(|u| u.cache),
            Some(self.press("Dọn dẹp", |ui| ui.clean_cache())),
        );
        if let Some(usage) = usage.as_ref().filter(|u| !u.others.is_empty()) {
            line(
                "Tài khoản khác",
                "Dữ liệu của các tài khoản khác từng đăng nhập trên máy này",
                Some(usage.others_bytes),
                Some(self.press("Xoá dữ liệu", |ui| ui.delete_others())),
            );
        }
        let at = usage.as_ref().map(|u| when(u.at_ms, "Cập nhật lần cuối lúc %H:%M - %d/%m/%Y."));
        let again = self.press("Làm mới", |ui| ui.measure());
        again.set_sensitive(measuring.is_none());
        setting(&list, "", &at.unwrap_or_default(), Some(again.upcast_ref()));
        again.update_property(&[gtk::accessible::Property::Label("Làm mới")]);
        let note = tab.note.borrow();
        if !note.is_empty() {
            setting(&list, &note, "", None);
        }
    }

    /// Asks before something is deleted.
    async fn sure(self: &Rc<Self>, title: &str, text: &str, yes: &str) -> bool {
        let Some(over) = self.settings_over() else { return false };
        let question = adw::AlertDialog::new(Some(title), Some(text));
        question.add_responses(&[("no", "Huỷ"), ("yes", yes)]);
        question.set_response_appearance("yes", adw::ResponseAppearance::Destructive);
        question.set_close_response("no");
        question.choose_future(Some(&over)).await == "yes"
    }

    /// Runs `delete` off this thread, then measures again. `gone` is what it does to the numbers of the demo.
    fn delete_data(self: &Rc<Self>, note: &str, gone: impl FnOnce(&mut Usage), delete: impl FnOnce() + Send + 'static) {
        if let Some(usage) = &mut *tab_of(self).usage.borrow_mut() {
            gone(usage);
        }
        tab_of(self).note.replace(note.to_owned());
        self.data_changed();
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            if let Some(engine) = &ui.engine {
                engine.ask(async move { tokio::task::block_in_place(delete) }).await;
                ui.measure();
            }
        });
    }

    fn clean_cache(self: &Rc<Self>) {
        let Some((size, files)) = tab_of(self).usage.borrow().as_ref().map(|u| (u.cache, u.cache_files.clone())) else {
            return;
        };
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let text = format!(
                "{} dữ liệu bộ nhớ đệm sẽ được xoá. Lịch sử trò chuyện của bạn sẽ không bị ảnh hưởng.\n\
                 Bạn có muốn dọn dẹp bộ nhớ đệm?",
                bytes(size)
            );
            if ui.sure("Dọn dẹp Bộ nhớ đệm", &text, "Dọn dẹp").await {
                let delete = move || data::delete_files(&crate::data_dir(), &files);
                ui.delete_data("Dọn dẹp thành công", |u| (u.cache, u.cache_files) = (0, Vec::new()), delete);
            }
        });
    }

    fn delete_others(self: &Rc<Self>) {
        let Some(others) = tab_of(self).usage.borrow().as_ref().map(|u| u.others.clone()) else { return };
        let (ui, uid) = (Rc::clone(self), self.my_uid());
        glib::spawn_future_local(async move {
            let text = format!(
                "Dữ liệu trò chuyện của {} tài khoản khác từng đăng nhập sẽ được xoá khỏi máy này.\n\
                 Lưu ý: dữ liệu này sẽ không thể khôi phục sau khi bị xóa.",
                others.len()
            );
            if ui.sure("Xoá dữ liệu Tài khoản khác", &text, "Xoá dữ liệu").await {
                let delete = move || data::delete_accounts(&crate::data_dir(), &others, &uid);
                ui.delete_data("Xoá dữ liệu thành công", |u| (u.others, u.others_bytes) = (Vec::new(), 0), delete);
            }
        });
    }

    /// "Xem và dọn dẹp": the chats with received files, to filter and pick.
    fn show_chat_data(self: &Rc<Self>) {
        let Some(over) = self.settings_over() else { return };
        let all = tab_of(self).usage.borrow().as_ref().map(|u| u.chats.clone()).unwrap_or_default();
        let page = parts::column(10);
        page.add_css_class("prefs");
        page.add_css_class("picker");
        page.set_margin_start(14);
        page.set_margin_end(14);
        page.set_margin_bottom(14);
        page.append(&wrapped(
            "Dọn dẹp tin nhắn ảnh, video, file hoặc tệp ghi âm của trò chuyện để giải phóng dung lượng trên máy. \
             Tin nhắn văn bản của các trò chuyện này sẽ không bị xoá",
            &["dim"],
        ));
        let filter = gtk::DropDown::from_strings(&["Tất cả trò chuyện", "Cá nhân", "Nhóm"]);
        filter.update_property(&[gtk::accessible::Property::Label("Loại trò chuyện")]);
        let search = gtk::SearchEntry::builder().placeholder_text("Nhập tên trò chuyện").hexpand(true).build();
        parts::escape_closes(&search);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        top.append(&filter);
        top.append(&search);
        page.append(&top);
        let list = parts::column(0);
        page.append(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(&list)
                .vexpand(true)
                .build(),
        );
        let count = rows::label(&format!("{} hội thoại", all.len()), &["small", "dim"]);
        count.set_hexpand(true);
        let delete = super::settings::button("Xoá dữ liệu");
        delete.add_css_class("destructive-action");
        delete.set_sensitive(false);
        let foot = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        foot.append(&count);
        foot.append(&delete);
        page.append(&foot);
        let dialog = Self::sheet("Dữ liệu trò chuyện", 520, 520, &page);

        let chosen: Rc<RefCell<BTreeSet<String>>> = Rc::default();
        let all = Rc::new(all);
        let fill = {
            let (all, chosen, images) = (Rc::clone(&all), Rc::clone(&chosen), Rc::clone(&self.images));
            let (delete, list) = (delete.downgrade(), list.downgrade());
            move |kind: u32, query: &str| {
                let Some(list) = list.upgrade() else { return };
                parts::clear(&list);
                let query = fold(query);
                let fits = |c: &&ChatData| {
                    (kind == 0 || c.chat.is_group == (kind == 2)) && fold(&c.chat.name).contains(&query)
                };
                // shortcut: the 200 largest, the search finds the others; a list view would show them all.
                for item in all.iter().filter(fits).take(200) {
                    let who = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                    who.append(&rows::avatar(item.chat.avatar.as_deref(), &item.chat.name, 28, &images));
                    let name = rows::label(&item.chat.name, &[]);
                    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    name.set_hexpand(true);
                    who.append(&name);
                    who.append(&rows::label(&bytes(item.bytes), &["dim", "number"]));
                    let on = chosen.borrow().contains(&item.chat.id);
                    let check = gtk::CheckButton::builder().child(&who).active(on).build();
                    let (id, chosen, delete) = (item.chat.id.clone(), Rc::clone(&chosen), delete.clone());
                    check.connect_toggled(move |check| {
                        let mut chosen = chosen.borrow_mut();
                        if check.is_active() {
                            chosen.insert(id.clone())
                        } else {
                            chosen.remove(&id)
                        };
                        if let Some(delete) = delete.upgrade() {
                            delete.set_sensitive(!chosen.is_empty());
                        }
                    });
                    list.append(&check);
                }
            }
        };
        fill(0, "");
        let fill = Rc::new(fill);
        let (again, text) = (Rc::clone(&fill), search.downgrade());
        filter.connect_selected_notify(move |filter| {
            again(filter.selected(), &text.upgrade().map(|s| s.text()).unwrap_or_default());
        });
        let kind = filter.downgrade();
        search.connect_search_changed(move |search| {
            fill(kind.upgrade().map_or(0, |k| k.selected()), &search.text());
        });
        let sheet = dialog.downgrade();
        self.on_click(&delete, move |ui| {
            let picked: Vec<ChatData> = all.iter().filter(|c| chosen.borrow().contains(&c.chat.id)).cloned().collect();
            let (ui, sheet) = (Rc::clone(ui), sheet.clone());
            glib::spawn_future_local(async move {
                let title = format!("Xoá dữ liệu {}", bytes(picked.iter().map(|c| c.bytes).sum()));
                if !ui.sure(&title, "Ghi chú: Nội dung tin nhắn sẽ không bị xoá", "Xoá dữ liệu").await {
                    return;
                }
                if let Some(sheet) = sheet.upgrade() {
                    sheet.close();
                }
                let ids: BTreeSet<String> = picked.iter().map(|c| c.chat.id.clone()).collect();
                let files: Vec<String> = picked.into_iter().flat_map(|c| c.files).collect();
                let delete = move || data::delete_files(&crate::data_dir(), &files);
                ui.delete_data("Xoá dữ liệu thành công", |u| u.chats.retain(|c| !ids.contains(&c.chat.id)), delete);
            });
        });
        dialog.present(Some(&over));
    }

    // MARK: - Sao lưu tin nhắn

    fn ask_backup(self: &Rc<Self>) {
        let Some(engine) = &self.engine else {
            tab_of(self).backup.borrow_mut().get_or_insert(None);
            return;
        };
        let ws = Arc::clone(&engine.ws);
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let Some(engine) = &ui.engine else { return };
            let known = engine.ask(async move { backup_status(&*ws).await }).await;
            tab_of(&ui).backup.replace(Some(known.and_then(Result::ok).flatten()));
            ui.data_changed();
        });
    }

    fn draw_backup(self: &Rc<Self>, page: &gtk::Box) {
        let tab = &self.app.settings.data;
        let list = parts::section(page, "Sao lưu tin nhắn", None);
        setting(
            &list,
            "Sao lưu tin nhắn văn bản Zalo PC để khôi phục trên điện thoại",
            "Bản sao lưu tồn tại trong 3 ngày kể từ ngày tạo. Khôi phục trên điện thoại trước khi hết hạn.",
            None,
        );
        let backup = tab.backup.borrow();
        let value = |title: &str, text: &str| {
            setting(&list, title, "", Some(rows::label(text, &["dim"]).upcast_ref()));
        };
        match &*backup {
            None => drop(setting(&list, "Đang kiểm tra...", "", None)),
            Some(None) => {}
            Some(Some(info)) => {
                value("Bản sao lưu", &rows::size_text(info.size));
                if !info.device_name.is_empty() {
                    value("Thiết bị", &info.device_name);
                }
                if let Some(ms) = info.created_ms {
                    value("Thời gian", &when(ms, "%H:%M %d/%m/%Y"));
                }
                if let Some(ms) = info.expires_ms {
                    let text = when(ms, "Bản sao lưu này chỉ tồn tại đến %H:%M %d/%m/%Y.");
                    setting(&list, &text, "", None);
                }
            }
        }
        if let Some((ratio, text)) = &*tab.backing_up.borrow() {
            let row = parts::column(6);
            row.add_css_class("setting");
            row.append(&gtk::ProgressBar::builder().fraction(ratio.clamp(0.0, 1.0)).build());
            row.append(&rows::label(text, &["small", "dim"]));
            list.append(&row);
            return;
        }
        let there = matches!(&*backup, Some(Some(_)));
        let start = self.press(if there { "Tạo mới bản sao lưu" } else { "Sao lưu" }, move |ui| {
            let ui = Rc::clone(ui);
            glib::spawn_future_local(async move {
                if there {
                    let Some(over) = ui.settings_over() else { return };
                    let question = adw::AlertDialog::new(
                        Some("Bạn đang có bản sao lưu tin nhắn"),
                        Some("Tạo bản sao lưu mới sẽ thay thế bản sao lưu hiện tại."),
                    );
                    question.add_responses(&[("no", "Để sau"), ("yes", "Tạo mới bản sao lưu")]);
                    question.set_response_appearance("yes", adw::ResponseAppearance::Destructive);
                    question.set_close_response("no");
                    if question.choose_future(Some(&over)).await != "yes" {
                        return;
                    }
                }
                ui.back_up().await;
            });
        });
        start.set_sensitive(backup.is_some() && !self.my_uid().is_empty());
        setting(&list, "", &tab.backup_note.borrow(), Some(start.upcast_ref()));
        start.update_property(&[gtk::accessible::Property::Label("Sao lưu tin nhắn")]);
    }

    async fn back_up(self: &Rc<Self>) {
        let tab = tab_of(self);
        if tab.backing_up.borrow().is_some() {
            return;
        }
        let show = |ratio: f64, text: &str| {
            tab.backing_up.replace(Some((ratio, text.to_owned())));
            self.data_changed();
        };
        tab.backup_note.take();
        show(0.0, "Đang sao lưu tin nhắn...");
        let summary = if let Some(engine) = &self.engine {
            let (tell, mut told) = unbounded_channel();
            let (api, ws, store, core) =
                (Arc::clone(&engine.api), Arc::clone(&engine.ws), Arc::clone(&engine.store), Arc::clone(&engine.core));
            let work = async move {
                let scratch = crate::data_dir().join("backup.tmp");
                let progress = move |ratio: f64, text: &str| {
                    let _ = tell.send((ratio, text.to_owned()));
                };
                let done = create_backup(&api, &*ws, &store, &core, &scratch, progress).await;
                let _ = std::fs::remove_file(&scratch);
                done.map(|s| (s.messages, s.conversations)).map_err(|e| e.to_string())
            };
            let ui = Rc::clone(self);
            let work = glib::spawn_future_local(async move { ui.engine.as_ref()?.ask(work).await });
            while let Some((ratio, text)) = told.recv().await {
                show(ratio, &text);
            }
            work.await.ok().flatten().unwrap_or_else(|| Err("Vui lòng thử lại sau.".to_owned()))
        } else {
            for step in 1..=8_u32 {
                glib::timeout_future(std::time::Duration::from_millis(250)).await;
                show(f64::from(step) / 8.0, "Đang sao lưu tin nhắn...");
            }
            let now = crate::now_ms();
            tab.backup.replace(Some(Some(BackupInfo {
                size: 184_320,
                created_ms: Some(now),
                expires_ms: Some(now + 3 * 86_400_000),
                device_name: "Olaz Linux".to_owned(),
            })));
            Ok((246, 9))
        };
        tab.backup_note.replace(match summary {
            Ok((messages, chats)) => {
                format!("Đã sao lưu {messages} tin nhắn của {chats} trò chuyện. Mở Zalo trên điện thoại để khôi phục.")
            }
            Err(why) => format!("Đã xảy ra lỗi trong quá trình sao lưu. {why}"),
        });
        tab.backing_up.take();
        self.ask_backup();
        self.data_changed();
    }

    // MARK: - Xuất dữ liệu / Nhập dữ liệu

    fn draw_transfer(self: &Rc<Self>, page: &gtk::Box) {
        let tab = &self.app.settings.data;
        let list = parts::section(page, "Xuất dữ liệu/ Nhập dữ liệu", None);
        let with_files = gtk::Switch::builder().active(self.prefs.bool(WITH_FILES, true)).build();
        let ui = Rc::downgrade(self);
        with_files.connect_active_notify(move |switch| {
            if let Some(ui) = ui.upgrade() {
                ui.prefs.set(WITH_FILES, switch.is_active());
            }
        });
        let title = "Xuất kèm ảnh, video và file đã tải về máy";
        setting(&list, title, "", Some(with_files.upcast_ref()));
        let free = !tab.moving.get() && !self.my_uid().is_empty();
        let export = self.press("Xuất dữ liệu", |ui| ui.move_data(true));
        let import = self.press("Nhập dữ liệu", |ui| ui.move_data(false));
        for (title, button) in [("Xuất dữ liệu tin nhắn và media", export), ("Nhập dữ liệu tin nhắn và media", import)]
        {
            button.set_sensitive(free);
            setting(&list, title, "", Some(button.upcast_ref()));
        }
        let moved = tab.moved.borrow();
        if !moved.is_empty() {
            let row = setting(&list, &moved, "", None);
            if tab.moving.get() {
                row.prepend(&gtk::Spinner::builder().spinning(true).build());
            }
        }
        let note = wrapped(
            "Dữ liệu xuất ra chỉ nhập được vào Olaz, với cùng tài khoản Zalo. Nhập dữ liệu chỉ thêm tin nhắn còn \
             thiếu, không ghi đè lịch sử trên máy.",
            &["small", "dim", "foot"],
        );
        page.append(&note);
    }

    fn move_data(self: &Rc<Self>, export: bool) {
        let Some(over) = self.settings_over() else { return };
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let Some(path) = ask_file(&over, export).await else { return };
            let tab = tab_of(&ui);
            if tab.moving.replace(true) {
                return;
            }
            tab.moved.replace(if export { "Đang xuất dữ liệu..." } else { "Đang nhập dữ liệu..." }.to_owned());
            ui.data_changed();
            let (dir, uid, with_files) = (crate::data_dir(), ui.my_uid(), ui.prefs.bool(WITH_FILES, true));
            let place = path.display().to_string();
            let done = match &ui.engine {
                None => {
                    glib::timeout_future_seconds(1).await;
                    Some(Ok(0))
                }
                Some(engine) if export => {
                    let work = move || data::export(&dir, &uid, &path, with_files).map(|_| 0);
                    engine.ask(async move { tokio::task::block_in_place(work) }).await
                }
                Some(engine) => {
                    let (core, store) = (Arc::clone(&engine.core), Arc::clone(&engine.store));
                    engine.ask(async move { data::import(&core, &store, &dir, &uid, &path).await }).await
                }
            };
            tab.moving.set(false);
            tab.moved.replace(match done.unwrap_or(Err(TransferError::Other)) {
                Ok(_) if export => {
                    format!("Xuất dữ liệu thành công, bạn có thể nhập dữ liệu tại: {place}")
                }
                Ok(added) => format!("Nhập dữ liệu thành công ({added} tin nhắn mới)"),
                Err(e) => e
                    .text()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Đã xảy ra lỗi khi {} dữ liệu", if export { "xuất" } else { "nhập" })),
            });
            ui.data_changed();
            if !export {
                ui.measure();
            }
        });
    }
}

fn tab_of(ui: &Ui) -> &DataTab {
    &ui.app.settings.data
}

async fn ask_file(over: &adw::Window, save: bool) -> Option<PathBuf> {
    let filter = gtk::FileFilter::new();
    filter.add_mime_type("application/zip");
    filter.add_suffix("zip");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let title = if save { "Lưu vào:" } else { "Nhập dữ liệu" };
    let dialog = gtk::FileDialog::builder().title(title).filters(&filters).build();
    let file = if save {
        dialog.set_initial_name(Some(&when(crate::now_ms(), "Olaz_%Y-%m-%d.zip")));
        dialog.save_future(Some(over)).await
    } else {
        dialog.open_future(Some(over)).await
    };
    file.ok()?.path()
}

fn demo_usage(chats: Vec<olaz_core::conversations::ConversationSummary>) -> Usage {
    let sizes = [48_200_000, 21_700_000, 6_300_000, 912_000];
    let chats = chats.into_iter().zip(sizes);
    Usage {
        system: 14_600_000,
        chats: chats.map(|(chat, bytes)| ChatData { chat, bytes, files: Vec::new() }).collect(),
        cache: 9_800_000,
        cache_files: Vec::new(),
        others: vec!["2".to_owned()],
        others_bytes: 3_100_000,
        at_ms: crate::now_ms(),
    }
}
