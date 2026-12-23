//! The group part of the panel beside the chat ("Bảng tin nhóm", "Quản lý nhóm") and its sheets. The Mac's
//! `ChatInspector`, `GroupAdminSheets` and `GroupManageSheet`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::glib;
use olaz_api::{GroupLink, GroupPendingMember};
use olaz_core::community::COMMUNITY_ERROR_TEXT;
use olaz_core::{Command, GroupRoles, community};
use olaz_wire::Kind;

use super::{button, clear, column, foot, members, page, roles_of, say, switch_line, wrapped};
use crate::model::Model;
use crate::ui::parts::{line, nothing, row, waiting};
use crate::ui::{Ui, qr_texture, rows};

const BOARD_POLLS: usize = 5;

/// Key of the setting, title. The switch says "allowed", the setting "locked".
const MAY: [(&str, &str); 5] = [
    ("blockName", "Thay đổi tên & ảnh đại diện của nhóm"),
    ("setTopicOnly", "Ghim tin nhắn, ghi chú, bình chọn lên đầu hội thoại"),
    ("lockCreatePost", "Tạo mới ghi chú, nhắc hẹn"),
    ("lockCreatePoll", "Tạo mới bình chọn"),
    ("lockSendMsg", "Gửi tin nhắn"),
];

/// Key, title, help.
const MODES: [(&str, &str, &str); 3] = [
    (
        "joinAppr",
        "Chế độ phê duyệt thành viên mới",
        "Khi bật, thành viên mới phải được Trưởng/ phó nhóm duyệt mới có thể tham gia nhóm.",
    ),
    (
        "signAdminMsg",
        "Đánh dấu tin nhắn từ trưởng/phó nhóm",
        "Khi bật, tin nhắn từ Trưởng/ phó nhóm sẽ có ký hiệu chìa khóa.",
    ),
    (
        "enableMsgHistory",
        "Cho phép thành viên mới đọc tin nhắn gần nhất",
        "Khi bật, thành viên mới sẽ xem được các tin nhắn trong nhóm trước khi họ tham gia.",
    ),
];

/// The newest polls of the loaded messages, for the board: id and question.
pub(in crate::ui) fn board_polls(model: &Model, group: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for m in model.windows.get(group).into_iter().flatten().rev() {
        let Kind::Poll(poll) = &m.kind else { continue };
        if !poll.poll_id.is_empty() && !out.iter().any(|(id, _)| *id == poll.poll_id) {
            let title = if poll.question.is_empty() { "Bình chọn".to_owned() } else { poll.question.clone() };
            out.push((poll.poll_id.clone(), title));
            if out.len() == BOARD_POLLS {
                break;
            }
        }
    }
    out
}

impl Ui {
    pub(in crate::ui) fn draw_board(self: &Rc<Self>, into: &gtk::Box, polls: &[(String, String)]) {
        for (icon, title, action) in [
            ("document-new-symbolic", "Tạo ghi chú", "win.new-note"),
            ("list-add-symbolic", "Tạo bình chọn", "win.new-poll"),
        ] {
            let new = row(&line(icon, title, ""));
            new.set_action_name(Some(action));
            into.append(&new);
        }
        for (id, question) in polls {
            let content = line("view-list-symbolic", "", "");
            if let Some(text) = content.last_child().and_downcast::<gtk::Box>() {
                clear(&text);
                let title = wrapped(question, &[]);
                title.set_lines(2);
                title.set_ellipsize(gtk::pango::EllipsizeMode::End);
                text.append(&title);
            }
            let open = row(&content);
            open.set_action_target_value(Some(&id.to_variant()));
            open.set_action_name(Some("win.poll"));
            into.append(&open);
        }
        if polls.is_empty() {
            into.append(&nothing("Chưa có bình chọn trong nội dung đã tải"));
        }
    }

    /// The rows of "Quản lý nhóm" after "Thêm thành viên".
    pub(in crate::ui) fn draw_group_admin(self: &Rc<Self>, into: &gtk::Box, id: &str, roles: &GroupRoles, me: &str) {
        let add = |icon: &str, title: &str, detail: &str, run: fn(&Rc<Self>, &str)| {
            let (entry, id) = (row(&line(icon, title, detail)), id.to_owned());
            self.on_click(&entry, move |ui| run(ui, &id));
            into.append(&entry);
        };
        let c = roles.community;
        if roles.can_manage(me) || roles.settings.get("blockName") != Some(&1) {
            add("camera-photo-symbolic", &say(c, "Đổi ảnh đại diện nhóm"), "", Self::change_group_avatar);
        }
        add("insert-link-symbolic", &say(c, "Link tham gia nhóm"), "", Self::group_link);
        if roles.can_manage(me) {
            let state = if roles.join_approval { "Đang bật" } else { "Đang tắt" };
            add("contact-new-symbolic", "Phê duyệt thành viên mới", state, Self::group_approval);
            add("emblem-system-symbolic", &say(c, "Quản lý nhóm"), "", Self::manage_group);
        }
        if roles.is_owner(me) && !c {
            add("go-up-symbolic", "Nâng cấp lên cộng đồng", "", Self::upgrade_group);
        }
    }

    /// The Mac has no such row; the call is the one that gives a new group its picture.
    fn change_group_avatar(self: &Rc<Self>, id: &str) {
        let (ui, id) = (Rc::clone(self), id.to_owned());
        glib::spawn_future_local(async move {
            let Some(path) = ui.choose_picture().await else { return };
            let Some(picture) = ui.read_avatar(path).await else { return };
            let done = match &ui.engine {
                Some(engine) => {
                    let (api, group) = (Arc::clone(&engine.api), id.clone());
                    let work = async move {
                        api.upload_group_avatar(&group, &picture.jpeg, i64::from(picture.side)).await.is_ok()
                    };
                    engine.ask(work).await == Some(true)
                }
                None => true,
            };
            if done && let Some(engine) = &ui.engine {
                engine.core.send(Command::RefreshGroupMetadata { group_id: id, now_ms: crate::now_ms() });
            }
            ui.show_toast(if done { "Đã đổi ảnh đại diện" } else { COMMUNITY_ERROR_TEXT });
        });
    }

    fn sheet_of_group(self: &Rc<Self>, title: &str, content: &gtk::Box, height: i32) -> adw::Dialog {
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .child(content)
            .build();
        let dialog = Self::sheet(title, 420, height, &scroll);
        dialog.present(Some(&self.window));
        dialog
    }

    // MARK: Link

    fn group_link(self: &Rc<Self>, id: &str) {
        let (roles, me) = roles_of(self, id);
        let (content, body) = (page(), column(12));
        content.append(&body);
        body.append(&waiting());
        self.sheet_of_group(&say(roles.community, "Link tham gia nhóm"), &content, 460);
        let command = Command::FetchGroupLink { group_id: id.to_owned() };
        self.show_link(&body, id.to_owned(), roles.can_manage(&me), command);
    }

    /// Runs `command` and shows the link it gives.
    fn show_link(self: &Rc<Self>, body: &gtk::Box, id: String, manage: bool, command: Command) {
        let (ui, body) = (Rc::clone(self), body.clone());
        glib::spawn_future_local(async move {
            body.set_sensitive(false);
            let renews = matches!(command, Command::SetGroupLink { renew: true, .. });
            let reads = matches!(command, Command::FetchGroupLink { .. });
            let mut link = ui.ask_link(command).await;
            // The server can answer a new link without saying it.
            if renews && link.as_ref().is_some_and(|l| l.link.is_empty()) {
                link = ui.ask_link(Command::FetchGroupLink { group_id: id.clone() }).await;
            }
            body.set_sensitive(true);
            match link {
                Some(link) => ui.draw_link(&body, &id, manage, &link),
                // What is shown still holds: the core has said that it failed.
                None if !reads => {}
                None => {
                    clear(&body);
                    body.append(&wrapped(COMMUNITY_ERROR_TEXT, &["dim"]));
                }
            }
        });
    }

    async fn ask_link(&self, command: Command) -> Option<GroupLink> {
        match &self.engine {
            Some(engine) => engine.core.request_group_link(command).await,
            None => Some(crate::demo::groups::link(&command)),
        }
    }

    fn draw_link(self: &Rc<Self>, body: &gtk::Box, id: &str, manage: bool, link: &GroupLink) {
        clear(body);
        let set = |button: &gtk::Button, renew: bool| {
            let (body, id) = (body.downgrade(), id.to_owned());
            self.on_click(button, move |ui| {
                let (ui, body, id) = (Rc::clone(ui), body.clone(), id.clone());
                glib::spawn_future_local(async move {
                    let text = "Link hiện tại sẽ không sử dụng được nữa.";
                    if !renew && !ui.question("Tắt link tham gia nhóm?", text, "Tắt link", "Hủy", true).await {
                        return;
                    }
                    if let Some(body) = body.upgrade() {
                        ui.show_link(&body, id.clone(), true, Command::SetGroupLink { group_id: id, renew });
                    }
                });
            });
        };
        if !link.enabled || link.link.is_empty() {
            body.append(&wrapped("Link tham gia nhóm chưa được kích hoạt", &["dim"]));
            if manage {
                let on = button("Kích hoạt link tham gia nhóm", "suggested-action");
                set(&on, true);
                body.append(&on);
            }
            return;
        }
        if let Some(code) = qr_texture(&link.link) {
            let picture = gtk::Picture::builder().paintable(&code).can_shrink(false).build();
            picture.update_property(&[gtk::accessible::Property::Label("Mã QR của link tham gia nhóm")]);
            let frame = gtk::Box::builder().css_classes(["qr"]).halign(gtk::Align::Center).build();
            frame.append(&picture);
            body.append(&frame);
        }
        let text = wrapped(&link.link, &["link-text"]);
        text.set_wrap_mode(gtk::pango::WrapMode::Char);
        text.set_selectable(true);
        text.set_focusable(false);
        body.append(&text);
        let copy = button("Sao chép link", "suggested-action");
        let address = link.link.clone();
        self.on_click(&copy, move |ui| {
            ui.window.clipboard().set_text(&address);
            ui.show_toast("Đã sao chép link");
        });
        let mut buttons = vec![copy];
        if manage {
            let (new, off) = (button("Tạo link mới", ""), button("Tắt link", "danger"));
            set(&new, true);
            set(&off, false);
            buttons.splice(0..0, [off, new]);
        }
        body.append(&foot(None, &buttons.iter().collect::<Vec<_>>()));
    }

    // MARK: Switches

    /// A switch of the group's settings. `inverted`: on means the setting is 0.
    fn setting(self: &Rc<Self>, dialog: &adw::Dialog, into: &gtk::Box, id: &str, setting: [&str; 3], inverted: bool) {
        let [key, title, help] = setting;
        let value = {
            let (id, key) = (id.to_owned(), key.to_owned());
            move |ui: &Ui| {
                let (roles, _) = roles_of(ui, &id);
                let known = !roles.settings.is_empty();
                known.then(|| (roles.settings.get(&key).copied().unwrap_or(0) == 1) != inverted)
            }
        };
        let (line, switch) = switch_line(title, help, value(self).unwrap_or(false));
        into.append(&line);
        let (weak, group_id, key, now) = (Rc::downgrade(self), id.to_owned(), key.to_owned(), value.clone());
        switch.connect_active_notify(move |switch| {
            let Some(ui) = weak.upgrade() else { return };
            let on = switch.is_active();
            // Set by the program, not by the user.
            if now(&ui).is_none_or(|was| was == on) {
                return;
            }
            let (switch, now) = (switch.clone(), now.clone());
            let command = Command::SetGroupSetting {
                group_id: group_id.clone(),
                key: key.clone(),
                on: on != inverted,
                now_ms: crate::now_ms(),
            };
            switch.set_sensitive(false);
            glib::spawn_future_local(async move {
                let done = ui.run(command).await;
                switch.set_sensitive(true);
                if !done {
                    switch.set_active(now(&ui).unwrap_or(!on));
                }
            });
        });
        // While a change is on its way the switch already shows the new state.
        self.keep_drawn(dialog, move |ui| {
            let now = value(ui);
            line.set_sensitive(now.is_some());
            if let Some(on) = now.filter(|_| switch.get_sensitive()) {
                switch.set_active(on);
            }
        });
    }

    fn manage_group(self: &Rc<Self>, id: &str) {
        let (roles, me) = roles_of(self, id);
        let c = roles.community;
        let content = page();
        let dialog = self.sheet_of_group(&say(c, "Quản lý nhóm"), &content, 640);
        content.append(&rows::label(&say(c, "Cho phép các thành viên trong nhóm:"), &["dim"]));
        let group = |into: &gtk::Box| {
            let list = column(0);
            list.add_css_class("group-list");
            into.append(&list);
            list
        };
        let list = group(&content);
        for (key, title) in MAY {
            self.setting(&dialog, &list, id, [key, &say(c, title), ""], true);
        }
        if c {
            let list = group(&content);
            let title = "Chỉ trưởng/phó nhóm xem được đầy đủ danh sách thành viên.";
            self.setting(&dialog, &list, id, ["lockViewMember", &say(c, title), ""], false);
        }
        let list = group(&content);
        for (key, title, help) in MODES {
            self.setting(&dialog, &list, id, [key, &say(c, title), &say(c, help)], false);
        }
        let list = group(&content);
        let blocked = row(&line("action-unavailable-symbolic", &say(c, "Chặn khỏi nhóm"), ""));
        let group_id = id.to_owned();
        self.on_click(&blocked, move |ui| ui.blocked_members(&group_id));
        list.append(&blocked);
        if roles.is_owner(&me) {
            let end = row(&line("user-trash-symbolic", &say(c, "Giải tán nhóm"), ""));
            end.add_css_class("danger");
            let (id, weak) = (id.to_owned(), dialog.downgrade());
            self.on_click(&end, move |ui| {
                super::close(&weak);
                ui.disband(&id);
            });
            list.append(&end);
        }
    }

    // MARK: Lists of people

    fn group_approval(self: &Rc<Self>, id: &str) {
        let (roles, _) = roles_of(self, id);
        let content = page();
        let dialog = self.sheet_of_group("Phê duyệt thành viên mới", &content, 480);
        let list = column(0);
        list.add_css_class("group-list");
        content.append(&list);
        self.setting(&dialog, &list, id, ["joinAppr", MODES[0].1, &say(roles.community, MODES[0].2)], false);
        let body = column(8);
        content.append(&body);
        body.append(&waiting());
        let (ui, group_id) = (Rc::clone(self), id.to_owned());
        glib::spawn_future_local(async move {
            let found = match &ui.engine {
                Some(engine) => engine.core.request_group_pending(group_id.clone()).await,
                None => Some(crate::demo::groups::waiting()),
            };
            clear(&body);
            match found {
                Some(people) => ui.draw_waiting(&body, &group_id, people),
                None => body.append(&wrapped(COMMUNITY_ERROR_TEXT, &["dim"])),
            }
        });
    }

    fn draw_waiting(self: &Rc<Self>, body: &gtk::Box, id: &str, people: Vec<GroupPendingMember>) {
        clear(body);
        if people.is_empty() {
            return body.append(&wrapped("Không có thành viên nào đang chờ phê duyệt", &["dim"]));
        }
        body.append(&rows::label(&format!("Danh sách cần phê duyệt: {}", members_of(&people)), &["dim"]));
        let list = column(0);
        list.add_css_class("group-list");
        let people = Rc::new(people);
        for person in &*people {
            let (refuse, accept) = (button("Từ chối", ""), button("Duyệt", "suggested-action"));
            for (button, approve) in [(&refuse, false), (&accept, true)] {
                let (body, people) = (body.downgrade(), Rc::clone(&people));
                let (group_id, uid) = (id.to_owned(), person.id.clone());
                self.on_click(button, move |ui| {
                    let (ui, body, people) = (Rc::clone(ui), body.clone(), Rc::clone(&people));
                    let (group_id, uid) = (group_id.clone(), uid.clone());
                    glib::spawn_future_local(async move {
                        let Some(body) = body.upgrade() else { return };
                        body.set_sensitive(false);
                        let command = Command::ReviewGroupPending {
                            group_id: group_id.clone(),
                            uids: vec![uid.clone()],
                            approve,
                            now_ms: crate::now_ms(),
                        };
                        let done = ui.run(command).await;
                        body.set_sensitive(true);
                        if done {
                            let left = people.iter().filter(|p| p.id != uid).cloned().collect();
                            ui.draw_waiting(&body, &group_id, left);
                            ui.read_members();
                        }
                    });
                });
            }
            list.append(&self.pending_line(person, &[&refuse, &accept]));
        }
        body.append(&list);
    }

    fn pending_line(self: &Rc<Self>, person: &GroupPendingMember, buttons: &[&gtk::Button]) -> gtk::Box {
        let name = if person.name.is_empty() { "Người dùng Zalo" } else { &person.name };
        let line = gtk::Box::builder().spacing(10).css_classes(["row"]).build();
        line.append(&rows::avatar(person.avatar.as_deref(), name, 28, &self.images));
        let label = rows::label(name, &[]);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_hexpand(true);
        line.append(&label);
        for button in buttons {
            button.set_valign(gtk::Align::Center);
            line.append(*button);
        }
        line
    }

    fn blocked_members(self: &Rc<Self>, id: &str) {
        let (roles, _) = roles_of(self, id);
        let content = page();
        self.sheet_of_group(&say(roles.community, "Chặn khỏi nhóm"), &content, 420);
        content.append(&waiting());
        let (ui, group_id) = (Rc::clone(self), id.to_owned());
        glib::spawn_future_local(async move {
            let found = match &ui.engine {
                Some(engine) => {
                    let (api, id) = (Arc::clone(&engine.api), group_id.clone());
                    engine.ask(async move { community::blocked_members(&api, &id).await }).await.flatten()
                }
                None => Some(crate::demo::groups::blocked()),
            };
            clear(&content);
            match found {
                Some(people) => ui.draw_group_blocked(&content, group_id, people),
                None => content.append(&wrapped(COMMUNITY_ERROR_TEXT, &["dim"])),
            }
        });
    }

    fn draw_group_blocked(self: &Rc<Self>, content: &gtk::Box, group_id: String, people: Vec<GroupPendingMember>) {
        let empty = wrapped("Chưa có thành viên nào bị chặn", &["dim"]);
        empty.set_visible(people.is_empty());
        content.append(&empty);
        let list = column(0);
        list.add_css_class("group-list");
        list.set_visible(!people.is_empty());
        content.append(&list);
        let left = Rc::new(RefCell::new(people.len()));
        for person in people {
            let free = button("Bỏ chặn", "");
            let line = self.pending_line(&person, &[&free]);
            list.append(&line);
            let (line, list, empty) = (line.downgrade(), list.downgrade(), empty.downgrade());
            let (group_id, uid, left) = (group_id.clone(), person.id, Rc::clone(&left));
            self.on_click(&free, move |ui| {
                let command = Command::UnblockGroupMember {
                    group_id: group_id.clone(),
                    uid: uid.clone(),
                    now_ms: crate::now_ms(),
                };
                let (ui, line, list, empty) = (Rc::clone(ui), line.clone(), list.clone(), empty.clone());
                let left = Rc::clone(&left);
                glib::spawn_future_local(async move {
                    let (Some(line), Some(list), Some(empty)) = (line.upgrade(), list.upgrade(), empty.upgrade())
                    else {
                        return;
                    };
                    line.set_sensitive(false);
                    if !ui.run(command).await {
                        return line.set_sensitive(true);
                    }
                    list.remove(&line);
                    *left.borrow_mut() -= 1;
                    let none = *left.borrow() == 0;
                    list.set_visible(!none);
                    empty.set_visible(none);
                });
            });
        }
    }
}

fn members_of(people: &[GroupPendingMember]) -> String {
    members(i64::try_from(people.len()).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::message;
    use olaz_wire::PollInfo;

    #[test]
    fn the_board_shows_each_poll_once_newest_first() {
        let poll = |msg: &str, id: &str, question: &str| {
            let mut m = message("g1", msg, ("2", "An"), 0, "");
            m.kind = Kind::Poll(PollInfo {
                question: question.to_owned(),
                header: String::new(),
                anonymous: false,
                poll_id: id.to_owned(),
                conversation_id: "g1".to_owned(),
            });
            m
        };
        let mut model = Model::default();
        let list = vec![poll("1", "7", "Đi đâu?"), poll("2", "8", ""), poll("3", "", "x"), poll("4", "7", "Đi đâu?")];
        model.windows.insert("g1".to_owned(), list);
        let expected = [("7".to_owned(), "Đi đâu?".to_owned()), ("8".to_owned(), "Bình chọn".to_owned())];
        assert_eq!(board_polls(&model, "g1"), expected);
        assert!(board_polls(&model, "g2").is_empty());
    }
}
