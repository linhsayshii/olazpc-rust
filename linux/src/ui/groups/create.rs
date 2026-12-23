//! "Tạo nhóm": the Mac's `CreateGroupSheet`.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use olaz_core::community::{CommunityGate, CommunityPurpose};
use olaz_core::{Command, GroupAvatarUpload, GroupCreateOutcome};

use super::picker::{Picker, Refusal};
use super::{button, clip, column, foot, page, say, wrapped};
use crate::ui::parts::Choice;
use crate::ui::{Ui, rows};

const MAX_MEMBERS: usize = 100;
const MAX_NAME: usize = 50;
const RECENT: usize = 5;

const KINDS: [(&str, &str); 2] = [
    ("Nhóm", "Tối đa 100 thành viên · Dành cho các trò chuyện với gia đình, bạn bè, đồng nghiệp"),
    ("Cộng đồng", "Tối đa 1000 thành viên · Dành cho các trò chuyện kinh doanh, giúp tiếp cận khách hàng hiệu quả hơn"),
];

/// Official `groupNameRegex`.
fn is_valid_name(name: &str) -> bool {
    !name.contains(['`', '~', '!', '@', '#', '%', '*', '^', '$'])
}

struct Sheet {
    dialog: glib::WeakRef<adw::Dialog>,
    community: gtk::ToggleButton,
    name: gtk::Entry,
    hint: gtk::Label,
    face: adw::Avatar,
    no_picture: gio::SimpleAction,
    picker: Rc<Picker>,
    count: gtk::Label,
    notice: gtk::Label,
    go: gtk::Button,
    picture: RefCell<Option<GroupAvatarUpload>>,
    busy: Cell<bool>,
}

impl Sheet {
    fn t(&self, text: &str) -> String {
        say(self.community.is_active(), text)
    }

    fn refresh(&self) {
        let (chosen, valid) = (self.picker.chosen().len(), is_valid_name(&self.name.text()));
        let ready = chosen >= 2;
        self.count.set_label(&if ready {
            format!("Đã chọn {chosen}/{MAX_MEMBERS}")
        } else {
            "Chọn ít nhất 2 người".to_owned()
        });
        self.hint.set_label(if valid {
            "Để trống để dùng tên các thành viên"
        } else {
            "Tên nhóm chứa ký tự không hợp lệ. Vui lòng thử lại."
        });
        self.hint.set_css_classes(if valid { &["small", "dim"] } else { &["small", "danger"] });
        self.name.set_placeholder_text(Some(&self.t("Nhập tên nhóm...")));
        self.go.set_label(&if self.busy.get() { "Đang tạo…".to_owned() } else { self.t("Tạo nhóm") });
        self.go.set_sensitive(ready && valid && !self.busy.get());
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.set_title(&self.t("Tạo nhóm"));
            dialog.set_can_close(!ready && !self.busy.get());
        }
    }

    fn show_picture(&self, picture: Option<GroupAvatarUpload>) {
        let texture = picture.as_ref().and_then(|p| gdk::Texture::from_bytes(&glib::Bytes::from(&p.jpeg[..])).ok());
        self.face.set_custom_image(texture.as_ref());
        self.no_picture.set_enabled(picture.is_some());
        self.picture.replace(picture);
    }
}

impl Ui {
    /// `members`: people already chosen; who is not a friend is left out.
    pub(super) fn create_group(self: &Rc<Self>, members: Vec<String>) {
        if !self.model.borrow().contacts.friends_loaded
            && let Some(engine) = &self.engine
        {
            engine.core.send(Command::RefreshContacts);
        }
        let kinds = KINDS.map(|k| gtk::ToggleButton::builder().label(k.0).width_request(110).build());
        kinds[1].set_group(Some(&kinds[0]));
        kinds[0].set_active(true);
        let switch = gtk::Box::builder().css_classes(["linked"]).halign(gtk::Align::Center).build();
        kinds.iter().for_each(|k| switch.append(k));
        let about = wrapped(KINDS[0].1, &["small", "dim"]);
        about.set_justify(gtk::Justification::Center);
        about.set_xalign(0.5);

        let face = adw::Avatar::builder().size(52).icon_name("camera-photo-symbolic").build();
        let (pictures, change, no_picture) = (
            gio::SimpleActionGroup::new(),
            gio::SimpleAction::new("change", None),
            gio::SimpleAction::new("remove", None),
        );
        pictures.add_action(&change);
        pictures.add_action(&no_picture);
        no_picture.set_enabled(false);
        let menu = gio::Menu::new();
        menu.append(Some("Đổi ảnh đại diện"), Some("picture.change"));
        menu.append(Some("Xoá ảnh đại diện"), Some("picture.remove"));
        let picture = gtk::MenuButton::builder()
            .child(&face)
            .menu_model(&menu)
            .css_classes(["face"])
            .tooltip_text("Chọn ảnh đại diện cho nhóm (hoặc kéo ảnh vào đây)")
            .valign(gtk::Align::Start)
            .build();
        picture.update_property(&[gtk::accessible::Property::Label("Ảnh đại diện nhóm")]);
        picture.insert_action_group("picture", Some(&pictures));
        let name = gtk::Entry::builder().hexpand(true).css_classes(["search"]).build();
        name.update_property(&[gtk::accessible::Property::Label("Tên nhóm")]);
        let hint = wrapped("", &["small", "dim"]);
        hint.set_margin_start(12);
        let named = column(4);
        named.set_hexpand(true);
        named.append(&name);
        named.append(&hint);
        let identity = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        identity.append(&picture);
        identity.append(&named);

        let blocked: HashSet<String> =
            self.model.borrow().contacts.blocked_users.iter().flatten().map(|u| u.id.clone()).collect();
        let picker = Picker::new(self, "Nhập tên bạn bè", MAX_MEMBERS, members, blocked);
        picker.root.set_vexpand(true);
        let (count, notice) = (rows::label("", &["small", "dim"]), wrapped("", &["small", "notice-line"]));
        notice.set_visible(false);
        let (cancel, go) = (button("Hủy", ""), button("Tạo nhóm", "suggested-action"));

        let content = page();
        content.append(&switch);
        content.append(&about);
        content.append(&identity);
        content.append(&picker.root);
        content.append(&notice);
        content.append(&foot(Some(&count), &[&cancel, &go]));
        let dialog = Self::sheet("Tạo nhóm", 440, 640, &content);
        dialog.set_default_widget(Some(&go));
        let sheet = Rc::new(Sheet {
            dialog: dialog.downgrade(),
            community: kinds[1].clone(),
            name,
            hint,
            face,
            no_picture: no_picture.clone(),
            picker,
            count,
            notice,
            go,
            picture: RefCell::default(),
            busy: Cell::new(false),
        });

        let s = Rc::downgrade(&sheet);
        kinds[1].connect_toggled(move |on| {
            about.set_label(KINDS[usize::from(on.is_active())].1);
            s.upgrade().into_iter().for_each(|s| s.refresh());
        });
        let s = Rc::downgrade(&sheet);
        sheet.name.connect_changed(move |field| {
            let (typed, fits) = (field.text(), clip(&field.text(), MAX_NAME));
            if typed != fits {
                // Not from inside the change itself.
                let field = field.clone();
                glib::idle_add_local_once(move || {
                    field.set_text(&fits);
                    field.set_position(-1);
                });
            }
            s.upgrade().into_iter().for_each(|s| s.refresh());
        });
        let s = Rc::downgrade(&sheet);
        sheet.picker.on_change(move |refusal| {
            let Some(s) = s.upgrade() else { return };
            s.refresh();
            s.notice.set_visible(refusal.is_some());
            match refusal {
                Some(Refusal::Full) => {
                    s.notice.set_label(&format!("Bạn chỉ có thể tạo nhóm với {MAX_MEMBERS} người khác"));
                }
                Some(Refusal::Blocked) => s.notice.set_label("Bỏ chặn để thêm người này"),
                None => {}
            }
        });
        let (s, ui) = (Rc::downgrade(&sheet), Rc::downgrade(self));
        change.connect_activate(move |_, _| {
            let (Some(s), Some(ui)) = (s.upgrade(), ui.upgrade()) else { return };
            glib::spawn_future_local(async move {
                if let Some(path) = ui.choose_picture().await
                    && let Some(new) = ui.read_avatar(path).await
                {
                    s.show_picture(Some(new));
                }
            });
        });
        let s = Rc::downgrade(&sheet);
        no_picture.connect_activate(move |_, _| s.upgrade().into_iter().for_each(|s| s.show_picture(None)));
        let target = gtk::DropTarget::new(gio::File::static_type(), gdk::DragAction::COPY);
        let (s, ui) = (Rc::downgrade(&sheet), Rc::downgrade(self));
        target.connect_drop(move |_, file, _, _| {
            let path = file.get::<gio::File>().ok().and_then(|f| f.path());
            let (Some(s), Some(ui), Some(path)) = (s.upgrade(), ui.upgrade(), path) else { return false };
            glib::spawn_future_local(async move {
                if let Some(new) = ui.read_avatar(path).await {
                    s.show_picture(Some(new));
                }
            });
            true
        });
        picture.add_controller(target);

        super::closes(&cancel, &dialog);
        let (s, ui) = (Rc::downgrade(&sheet), Rc::downgrade(self));
        dialog.connect_close_attempt(move |_| {
            let (Some(s), Some(ui)) = (s.upgrade().filter(|s| !s.busy.get()), ui.upgrade()) else { return };
            glib::spawn_future_local(async move {
                if ui.question(&s.t("Bạn muốn hủy tạo nhóm này?"), "", "Có", "Không", true).await {
                    super::close(&s.dialog);
                }
            });
        });
        let s = Rc::downgrade(&sheet);
        self.on_click(&sheet.go, move |ui| {
            if let Some(s) = s.upgrade() {
                let ui = Rc::clone(ui);
                glib::spawn_future_local(async move { ui.finish_group(&s).await });
            }
        });

        sheet.refresh();
        dialog.present(Some(&self.window));
        sheet.name.grab_focus();
        // The friends can still be on their way. The sheet lives as long as this handler.
        let filled = Cell::new(None);
        self.keep_drawn(&dialog, move |ui| {
            let loaded = ui.model.borrow().contacts.friends_loaded;
            if filled.replace(Some(loaded)) == Some(loaded) {
                return;
            }
            let empty = if loaded {
                "Chưa có bạn bè\nNhóm được tạo từ danh sách bạn bè của bạn."
            } else {
                "Đang tải danh sách bạn bè…"
            };
            sheet.picker.show(ui.compose_sections(), empty);
            if loaded {
                let model = ui.model.borrow();
                let friends: HashSet<&String> = model.contacts.friends.iter().map(|f| &f.id).collect();
                let blocked = |id: &String| model.is_blocked(id) == Some(true);
                sheet.picker.keep(|id| friends.contains(id) && !blocked(id));
            }
        });
    }

    /// "Trò chuyện gần đây", then the friends by letter.
    fn compose_sections(&self) -> Vec<(String, Vec<Choice>)> {
        let friends = self.friends_to_choose();
        let recent: Vec<Choice> = {
            let model = self.model.borrow();
            let chats = model.conversations.iter().filter(|c| !c.is_group && c.preview.is_some());
            let friend = |id: &str| friends.iter().find(|(_, f)| f.id == id).map(|(_, f)| f.clone());
            chats.filter_map(|c| friend(&c.id)).take(RECENT).collect()
        };
        let mut out = vec![("Trò chuyện gần đây".to_owned(), recent)];
        for (letter, friend) in friends {
            match out.iter_mut().skip(1).find(|s| s.0 == letter) {
                Some(section) => section.1.push(friend),
                None => out.push((letter, vec![friend])),
            }
        }
        // "#" stands last.
        out[1..].sort_by_key(|s| s.0 == "#");
        out
    }

    async fn finish_group(self: &Rc<Self>, s: &Rc<Sheet>) {
        let busy = |on: bool| {
            s.busy.set(on);
            s.refresh();
        };
        let (community, title) = (s.community.is_active(), s.t("Không thể tạo nhóm"));
        busy(true);
        if community {
            match self.community_gate(None).await {
                CommunityGate::Ready => {}
                CommunityGate::Verify { text, .. } => {
                    busy(false);
                    return self.verify_account(&text, None, CommunityPurpose::Create);
                }
                CommunityGate::Refused { text } => {
                    busy(false);
                    return self.explain(&title, &text, "OK").await;
                }
            }
        }
        let command = Command::CreateGroup {
            name: s.name.text().trim().to_owned(),
            members: s.picker.chosen(),
            avatar: s.picture.borrow().clone(),
            community,
            now_ms: crate::now_ms(),
        };
        let outcome = match &self.engine {
            Some(engine) => engine.core.request_group_create(command).await,
            None => {
                self.run(command).await;
                GroupCreateOutcome::Created { id: String::new(), failed: Vec::new() }
            }
        };
        busy(false);
        match outcome {
            // The core says what there is to say and opens the group (`navigation_request`).
            GroupCreateOutcome::Created { .. }
            | GroupCreateOutcome::Exists { .. }
            | GroupCreateOutcome::Pending { .. } => super::close(&s.dialog),
            GroupCreateOutcome::Invalid { text, dropped } => {
                s.picker.keep(|id| !dropped.contains(id));
                self.explain(&title, &text, "OK").await;
            }
            GroupCreateOutcome::Failed { title: own, message, closes } => {
                self.explain(own.as_deref().unwrap_or(&title), &message, if closes { "Đã hiểu" } else { "OK" }).await;
                if closes {
                    super::close(&s.dialog);
                }
            }
        }
    }

    pub(super) async fn choose_picture(&self) -> Option<PathBuf> {
        let images = gtk::FileFilter::new();
        images.set_name(Some("Ảnh"));
        images.add_pixbuf_formats();
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&images);
        let dialog = gtk::FileDialog::builder().title("Chọn ảnh đại diện").filters(&filters).build();
        dialog.open_future(Some(&self.window)).await.ok()?.path()
    }

    /// Says why when the picture cannot be used.
    pub(super) async fn read_avatar(&self, path: PathBuf) -> Option<GroupAvatarUpload> {
        let read = gio::spawn_blocking(move || crate::picture::avatar(&path)).await;
        match read {
            Ok(Ok(picture)) => Some(picture),
            Ok(Err(why)) => {
                self.explain("Không thể dùng ảnh này", why, "OK").await;
                None
            }
            Err(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_with_signs_are_refused() {
        assert!(super::is_valid_name("Hội phượt 2026 (cuối tuần)") && super::is_valid_name(""));
        assert!(!super::is_valid_name("Nhóm #1") && !super::is_valid_name("a@b"));
    }
}
