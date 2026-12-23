//! A zalo.me/g/… link opened inside Olaz: the group behind it and "Tham gia". The Mac's `GroupInviteSheet`.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib, pango};
use olaz_core::effect::OpResult;
use olaz_core::notify::{GroupInvitePreviewResult, GroupJoinResultData};
use olaz_core::Command;

use super::{button, clear, clip, column, foot, members, page, say, wrapped};
use crate::ui::{Ui, rows};

const FAILED: &str = "Đã có lỗi xảy ra. Vui lòng thử lại";
const NOT_JOINED: &str = "Vào nhóm không thành công.";
const MEMBERS: usize = 12;

/// Official `groupLinkRegEx`: `^https?://(zaloapp.com|zalo.me)/g/`.
pub(super) fn is_group_link(url: &str) -> bool {
    let Ok(url) = glib::Uri::parse(url.trim(), glib::UriFlags::NONE) else { return false };
    matches!(url.scheme().as_str(), "http" | "https")
        && url.userinfo().is_none()
        && url.host().is_some_and(|h| matches!(h.to_ascii_lowercase().as_str(), "zalo.me" | "zaloapp.com"))
        && url.path().strip_prefix("/g/").is_some_and(|code| !code.is_empty())
}

fn is_group_id(id: &str) -> bool {
    id.len() <= 25 && id.strip_prefix('g').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

impl Ui {
    /// Shows the group of an invite link. Any other web address goes to the browser.
    pub(in crate::ui) fn open_group_link(self: &Rc<Self>, url: &str) {
        let url = url.trim();
        if !is_group_link(url) {
            let web = url.starts_with("https://") || url.starts_with("http://");
            if web {
                gtk::UriLauncher::new(url).launch(Some(&self.window), gio::Cancellable::NONE, |_| {});
            }
            return;
        }
        let body = column(10);
        let spinner = gtk::Spinner::builder().spinning(true).height_request(160).build();
        body.append(&spinner);
        let content = page();
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&body);
        content.append(&scroll.vexpand(true).build());
        let (leave, join) = (button("Đóng", ""), button("Tham gia", "suggested-action"));
        join.set_sensitive(false);
        content.append(&foot(None, &[&leave, &join]));
        let dialog = Self::sheet("Thông tin nhóm", 400, 520, &content);
        super::closes(&leave, &dialog);
        dialog.present(Some(&self.window));

        let (ui, weak, url) = (Rc::clone(self), dialog.downgrade(), url.to_owned());
        glib::spawn_future_local(async move {
            let found = match &ui.engine {
                Some(engine) => match engine.core.request(Command::GroupInvitePreview { url: url.clone() }).await {
                    Some(OpResult::GroupInvitePreview(found)) => found,
                    _ => GroupInvitePreviewResult::default(),
                },
                None => crate::demo::groups::invite_preview(),
            };
            let Some(dialog) = weak.upgrade() else { return };
            if found.state == "member" && is_group_id(&found.group_id) {
                dialog.force_close();
                return ui.select(&found.group_id);
            }
            clear(&body);
            if found.state != "preview" || !is_group_id(&found.group_id) {
                let text = if found.text.is_empty() { FAILED } else { &found.text };
                return body.append(&wrapped(text, &["dim"]));
            }
            dialog.set_title(&say(found.community, "Thông tin nhóm"));
            ui.draw_invite(&body, &found);
            join.set_sensitive(true);
            join.grab_focus();
            let group_id = found.group_id.clone();
            ui.on_click(&join, move |ui| {
                let (ui, weak, url, group_id) = (Rc::clone(ui), weak.clone(), url.clone(), group_id.clone());
                glib::spawn_future_local(async move { ui.join_by_link(&weak, url, group_id).await });
            });
        });
    }

    fn draw_invite(self: &Rc<Self>, into: &gtk::Box, g: &GroupInvitePreviewResult) {
        let name = clip(&g.name, 200);
        into.append(&rows::avatar(g.avatar.as_deref(), &name, 84, &self.images));
        let centred = |text: &str, classes: &[&str]| {
            let label = wrapped(text, classes);
            label.set_xalign(0.5);
            label.set_justify(gtk::Justification::Center);
            into.append(&label);
        };
        centred(&name, &["big-name"]);
        let by = if g.creator_name.is_empty() { String::new() } else { format!(" • Tạo bởi {}", g.creator_name) };
        centred(&format!("{}{by}", members(g.total_member)), &["small", "dim"]);
        let waiting = say(
            g.community,
            "Bạn đang ở phòng chờ. Hãy tham gia chat để cùng trò chuyện với mọi người trong nhóm.",
        );
        let about = clip(g.desc.trim(), 2000);
        centred(if about.is_empty() { &waiting } else { &about }, &[]);
        if g.members.is_empty() {
            return;
        }
        let list = column(0);
        list.add_css_class("group-list");
        for person in g.members.iter().take(MEMBERS) {
            let line = gtk::Box::builder().spacing(10).css_classes(["row"]).build();
            line.append(&rows::avatar(person.avatar.as_deref(), &person.name, 30, &self.images));
            let name = rows::label(&person.name, &[]);
            name.set_ellipsize(pango::EllipsizeMode::End);
            name.set_hexpand(true);
            line.append(&name);
            if person.admin {
                let tip = say(g.community, "Trưởng/phó nhóm");
                let key = gtk::Image::builder().icon_name("security-high-symbolic").tooltip_text(&tip).build();
                key.update_property(&[gtk::accessible::Property::Label(&tip)]);
                line.append(&key);
            }
            list.append(&line);
        }
        into.append(&list);
    }

    async fn join_by_link(self: &Rc<Self>, dialog: &glib::WeakRef<adw::Dialog>, url: String, group_id: String) {
        if let Some(dialog) = dialog.upgrade() {
            dialog.set_sensitive(false);
        }
        let command = Command::JoinGroup { url, preview_group_id: Some(group_id) };
        let answer = match &self.engine {
            Some(engine) => match engine.core.request(command).await {
                Some(OpResult::JoinGroup(answer)) => answer,
                _ => GroupJoinResultData::error(NOT_JOINED),
            },
            None => {
                self.run(command).await;
                GroupJoinResultData { state: "joined".to_owned(), group_id: "g900".to_owned(), text: String::new() }
            }
        };
        if let Some(dialog) = dialog.upgrade() {
            dialog.set_sensitive(true);
        }
        match answer.state.as_str() {
            "joined" | "already" => {
                super::close(dialog);
                if is_group_id(&answer.group_id) {
                    self.select(&answer.group_id);
                }
            }
            "pending" => {
                super::close(dialog);
                self.show_toast(&answer.text);
            }
            _ => {
                let text = if answer.text.is_empty() { NOT_JOINED } else { &answer.text };
                self.tell("Tham gia nhóm", text, "OK").await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_zalos_own_group_links_open_here() {
        for good in ["https://zalo.me/g/abcdef123", "http://zaloapp.com/g/xyz?utm=1", " https://ZALO.me/g/a "] {
            assert!(is_group_link(good), "{good}");
        }
        for bad in [
            "https://zalo.me/0900000000",
            "https://zalo.me/g/",
            "https://zalo.me.example.org/g/abc",
            "https://zalo.me@example.org/g/abc",
            "https://example.org/zalo.me/g/abc",
            "javascript:alert(1)",
            "file:///g/abc",
            "",
        ] {
            assert!(!is_group_link(bad), "{bad}");
        }
        assert!(is_group_id("g123") && !is_group_id("g") && !is_group_id("123") && !is_group_id("g12a"));
    }
}
