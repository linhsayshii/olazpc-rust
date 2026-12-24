//! My own account: the row at the foot of the sidebar, "Cập nhật thông tin" and "Mã QR của tôi".

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use olaz_core::features::{self, ProfileOutcome};
use olaz_core::{Command, Profile};

use super::super::images::WHOLE;
use super::super::parts::{column, waiting};
use super::super::{Ui, rows};
use super::{centred, clear, note};
use crate::demo;

/// Name, gender (0 Nam, 1 Nữ), birthday as `YYYY-MM-DD`.
type Form = (String, i64, String);

/// "05/09/1999" for "1999-09-05"; anything else as it is.
fn shown_day(day: &str) -> String {
    match day.split('-').collect::<Vec<_>>()[..] {
        [y, m, d] => format!("{d}/{m}/{y}"),
        _ => day.to_owned(),
    }
}

/// The other way, with "5/9/1999" allowed. What is no date comes out as no date, and the core refuses it.
fn sent_day(text: &str) -> String {
    match text.trim().split(['/', '-', '.']).map(str::trim).collect::<Vec<_>>()[..] {
        [d, m, y] => format!("{y}-{m:0>2}-{d:0>2}"),
        _ => text.trim().to_owned(),
    }
}

impl Ui {
    /// My picture and name; it opens the account menu.
    pub(in crate::ui) fn account_button(&self, profile: &Profile) -> gtk::MenuButton {
        let name = &profile.display_name;
        let status = self.account_status();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 9);
        content.append(&rows::avatar(profile.avatar.as_deref(), name, 30, &self.images));
        let text = column(1);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        let title = rows::label(name, &["name"]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&title);
        let state = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        state.append(&gtk::Box::builder().css_classes(["connected"]).valign(gtk::Align::Center).build());
        state.append(&rows::label(&status, &["small", "dim"]));
        text.append(&state);
        content.append(&text);
        content.append(&gtk::Image::from_icon_name("pan-up-symbolic"));
        let menu = gio::Menu::new();
        for part in [
            &[("Cập nhật thông tin", "win.my-profile"), ("Mã QR của tôi", "win.my-qr")][..],
            &[("Đồng bộ tin nhắn từ điện thoại…", "win.phone-sync")],
            &[("Khóa màn hình", "win.lock"), ("Cài đặt…", "win.settings")],
            &[("Đăng xuất", "win.sign-out")],
        ] {
            let section = gio::Menu::new();
            part.iter().for_each(|(title, action)| section.append(Some(title), Some(action)));
            menu.append_section(None, &section);
        }
        let button = gtk::MenuButton::builder()
            .child(&content)
            .menu_model(&menu)
            .direction(gtk::ArrowType::Up)
            .tooltip_text("Tài khoản và đồng bộ")
            .hexpand(true)
            .build();
        button.update_property(&[gtk::accessible::Property::Label(&format!("Tài khoản {name}, {status}"))]);
        button
    }

    /// Takes over what the server knows of me after a change.
    fn keep_account(&self, told: &ProfileOutcome) {
        note(told.log.clone());
        if let (Some(engine), Some(account)) = (&self.engine, &told.account) {
            engine.core.send(Command::ApplyAccountProfile(account.clone()));
        }
    }

    // MARK: "Cập nhật thông tin"

    pub(super) fn edit_my_profile(self: &Rc<Self>) {
        let content = column(12);
        content.add_css_class("people");
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.set_margin_bottom(18);
        content.append(&waiting());
        let dialog = Self::sheet("Cập nhật thông tin", 380, 420, &content);
        dialog.present(Some(&self.window));
        let ui = Rc::clone(self);
        glib::spawn_future_local(async move {
            let known = match &ui.engine {
                Some(engine) => {
                    let api = Arc::clone(&engine.api);
                    let told = engine.ask(async move { features::load_my_profile(&api).await }).await.flatten();
                    told.map(|p| (p.name, p.gender, p.dob))
                }
                None => Some(demo::people::my_profile(&ui.model.borrow())),
            };
            clear(&content);
            ui.draw_my_form(&content, &dialog, known.unwrap_or_else(|| (ui.my_name(), 0, String::new())));
        });
    }

    fn my_name(&self) -> String {
        self.model.borrow().session.profile.as_ref().map(|p| p.display_name.clone()).unwrap_or_default()
    }

    fn my_face(self: &Rc<Self>, size: i32) -> gtk::Widget {
        let (name, avatar) = {
            let model = self.model.borrow();
            let profile = model.session.profile.as_ref();
            (profile.map(|p| p.display_name.clone()).unwrap_or_default(), profile.and_then(|p| p.avatar.clone()))
        };
        rows::avatar(avatar.as_deref(), &name, size, &self.images).upcast()
    }

    fn draw_my_form(self: &Rc<Self>, into: &gtk::Box, dialog: &adw::Dialog, old: Form) {
        let tip = "Cập nhật ảnh đại diện";
        let holder = gtk::Overlay::builder().child(&self.my_face(80)).build();
        let camera = gtk::Image::from_icon_name("camera-photo-symbolic");
        camera.add_css_class("camera");
        camera.set_halign(gtk::Align::End);
        camera.set_valign(gtk::Align::End);
        holder.add_overlay(&camera);
        let face = gtk::Button::builder()
            .child(&holder)
            .css_classes(["bare", "face"])
            .halign(gtk::Align::Center)
            .tooltip_text(tip)
            .build();
        face.update_property(&[gtk::accessible::Property::Label(tip)]);
        into.append(&face);

        let fact = |title: &str, field: &gtk::Widget| {
            let out = column(4);
            out.append(&rows::label(title, &["small", "dim"]));
            field.update_property(&[gtk::accessible::Property::Label(title)]);
            out.append(field);
            into.append(&out);
        };
        let name = gtk::Entry::builder().text(&old.0).activates_default(true).build();
        fact("Tên hiển thị", name.upcast_ref());
        let genders = gtk::Box::new(gtk::Orientation::Horizontal, 18);
        let man = gtk::CheckButton::with_label("Nam");
        let woman = gtk::CheckButton::with_label("Nữ");
        woman.set_group(Some(&man));
        if old.1 == 1 { &woman } else { &man }.set_active(true);
        genders.append(&man);
        genders.append(&woman);
        fact("Giới tính", genders.upcast_ref());
        let day = gtk::Entry::builder()
            .text(shown_day(&old.2))
            .placeholder_text("Ngày/tháng/năm")
            .activates_default(true)
            .build();
        fact("Ngày sinh", day.upcast_ref());
        let said = centred("", &["small"]);
        said.set_visible(false);
        into.append(&said);
        let foot = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        let no = gtk::Button::builder().label("Hủy").css_classes(["pill-button"]).build();
        let yes =
            gtk::Button::builder().label("Cập nhật").css_classes(["pill-button", "main"]).sensitive(false).build();
        foot.append(&no);
        foot.append(&yes);
        into.append(&foot);
        dialog.set_default_widget(Some(&yes));
        name.grab_focus();

        let weak = dialog.downgrade();
        no.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.close();
            }
        });
        let form = {
            let (name, woman, day) = (name.downgrade(), woman.downgrade(), day.downgrade());
            move || -> Option<Form> {
                let (name, woman, day) = (name.upgrade()?, woman.upgrade()?, day.upgrade()?);
                Some((name.text().trim().to_owned(), i64::from(woman.is_active()), sent_day(&day.text())))
            }
        };
        let busy = Rc::new(Cell::new(false));
        let check = {
            let (form, yes, busy) = (form.clone(), yes.downgrade(), Rc::clone(&busy));
            Rc::new(move || {
                if let Some(yes) = yes.upgrade() {
                    yes.set_sensitive(!busy.get() && form().is_some_and(|form| form != old));
                }
            })
        };
        let changed = Rc::clone(&check);
        name.connect_changed(move |_| changed());
        let changed = Rc::clone(&check);
        day.connect_changed(move |_| changed());
        let changed = Rc::clone(&check);
        woman.connect_toggled(move |_| changed());
        let say = {
            let (busy, face, check) = (Rc::clone(&busy), face.downgrade(), Rc::clone(&check));
            move |working: bool, ok: bool, text: &str| {
                busy.set(working);
                if let Some(face) = face.upgrade() {
                    face.set_sensitive(!working);
                }
                said.set_label(text);
                said.set_visible(!text.is_empty());
                said.set_css_classes(&["small", if ok { "dim" } else { "problem" }]);
                check();
            }
        };

        let (weak, tell) = (dialog.downgrade(), say.clone());
        self.on_click(&yes, move |ui| {
            let Some(form) = form() else { return };
            tell(true, true, "");
            let (ui, tell, weak) = (Rc::clone(ui), tell.clone(), weak.clone());
            glib::spawn_future_local(async move {
                let told = ui.send_my_form(form).await;
                ui.keep_account(&told);
                tell(false, told.ok, &told.text);
                if let Some(dialog) = weak.upgrade().filter(|_| told.ok) {
                    dialog.close();
                    ui.show_toast(&told.text);
                }
            });
        });
        self.on_click(&face, move |ui| {
            let filter = gtk::FileFilter::new();
            filter.add_pixbuf_formats();
            filter.set_name(Some("Ảnh"));
            let choose = gtk::FileDialog::builder().title(tip).modal(true).default_filter(&filter).build();
            let (ui, say, holder) = (Rc::clone(ui), say.clone(), holder.clone());
            glib::spawn_future_local(async move {
                // An error is the user closing the dialog.
                let Ok(file) = choose.open_future(Some(&ui.window)).await else { return };
                let Some(path) = file.path() else { return };
                say(true, true, "Đang tải ảnh lên…");
                let told = ui.send_my_face(path).await;
                ui.keep_account(&told);
                say(false, told.ok, &told.text);
                if told.ok {
                    // My profile in the model follows later, with the core's next change.
                    let new = told.account.map(|a| a.avatar).filter(|url| !url.is_empty());
                    let face = new.map(|url| rows::avatar(Some(&url), &ui.my_name(), 80, &ui.images).upcast());
                    holder.set_child(Some(&face.unwrap_or_else(|| ui.my_face(80))));
                }
            });
        });
    }

    async fn send_my_form(self: &Rc<Self>, (name, gender, day): Form) -> ProfileOutcome {
        let Some(engine) = &self.engine else {
            return match features::validate_profile(&name, gender, &day) {
                Err(text) => ProfileOutcome { text: text.to_owned(), ..ProfileOutcome::default() },
                Ok(name) => {
                    if let Some(me) = &mut self.model.borrow_mut().session.profile {
                        me.display_name = name;
                    }
                    self.refresh();
                    ProfileOutcome { ok: true, text: features::PROFILE_OK_TEXT.to_owned(), ..ProfileOutcome::default() }
                }
            };
        };
        let api = Arc::clone(&engine.api);
        let told = engine.ask(async move { features::update_my_profile(&api, &name, gender, &day).await }).await;
        told.unwrap_or_else(|| failed(features::PROFILE_FAILED_TEXT))
    }

    async fn send_my_face(self: &Rc<Self>, path: std::path::PathBuf) -> ProfileOutcome {
        let from = path.clone();
        let made = gio::spawn_blocking(move || crate::picture::avatar(&from)).await;
        let made = match made.unwrap_or(Err(features::AVATAR_FAILED_TEXT)) {
            Ok(made) => made,
            Err(text) => return failed(text),
        };
        let Some(engine) = &self.engine else {
            if let Some(me) = &mut self.model.borrow_mut().session.profile {
                me.avatar = Some(format!("demo:{}", path.display()));
            }
            self.refresh();
            return ProfileOutcome { ok: true, text: features::AVATAR_OK_TEXT.to_owned(), ..Default::default() };
        };
        let api = Arc::clone(&engine.api);
        let told =
            engine.ask(async move { features::upload_my_avatar(&api, &made.jpeg, made.side.into()).await }).await;
        told.unwrap_or_else(|| failed(features::AVATAR_FAILED_TEXT))
    }

    // MARK: "Mã QR của tôi"

    pub(super) fn show_my_qr(self: &Rc<Self>) {
        const WAIT: Duration = Duration::from_secs(20);
        let content = column(14);
        content.add_css_class("people");
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.set_margin_bottom(18);
        let who = gtk::Box::builder().spacing(10).halign(gtk::Align::Center).build();
        who.append(&self.my_face(36));
        let name = self.my_name();
        let label = rows::label(&name, &["big-name"]);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        who.append(&label);
        content.append(&who);
        let picture = gtk::Picture::builder()
            .css_classes(["qr"])
            .content_fit(gtk::ContentFit::Contain)
            .alternative_text("Mã QR của tôi")
            .build();
        let failure = centred(features::QR_FAILED_TEXT, &["dim"]);
        failure.set_valign(gtk::Align::Center);
        let states = gtk::Stack::builder().width_request(260).height_request(260).halign(gtk::Align::Center).build();
        states.add_named(&waiting(), Some("waiting"));
        states.add_named(&picture, Some("code"));
        states.add_named(&failure, Some("failed"));
        content.append(&states);
        let foot = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).sensitive(false).build();
        for (button, title) in self.picture_buttons(&picture, "Mã QR của tôi").iter().zip(["Lưu ảnh", "Copy hình ảnh"])
        {
            let icon = button.icon_name().unwrap_or_default();
            button.set_child(Some(&adw::ButtonContent::builder().icon_name(icon).label(title).build()));
            button.add_css_class("pill-button");
            foot.append(button);
        }
        content.append(&foot);
        let dialog = Self::sheet("Mã QR của tôi", 340, -1, &content);
        dialog.present(Some(&self.window));

        let show = {
            let (picture, states, foot) = (picture.downgrade(), states.downgrade(), foot.downgrade());
            move |texture: &gdk::Texture| {
                if let (Some(picture), Some(states), Some(foot)) = (picture.upgrade(), states.upgrade(), foot.upgrade())
                {
                    picture.set_paintable(Some(texture));
                    states.set_visible_child_name("code");
                    foot.set_sensitive(true);
                }
            }
        };
        let ui = Rc::clone(self);
        let states = states.downgrade();
        glib::spawn_future_local(async move {
            let Some(engine) = &ui.engine else {
                if let Some(texture) = super::super::qr_texture("https://example.org/olaz-demo") {
                    show(&texture);
                }
                return;
            };
            let (api, me) = (Arc::clone(&engine.api), ui.model.borrow().my_uid());
            let url = engine.ask(async move { features::my_qr_code(&api, &me).await }).await;
            let fail = move || {
                if let Some(states) = states.upgrade().filter(|s| s.visible_child_name().as_deref() != Some("code")) {
                    states.set_visible_child_name("failed");
                }
            };
            match url {
                Some(Ok(url)) => {
                    ui.images.load(&url, WHOLE, show);
                    // `Images` does not tell of a failure.
                    glib::timeout_future(WAIT).await;
                    fail();
                }
                _ => fail(),
            }
        });
    }
}

fn failed(text: &str) -> ProfileOutcome {
    ProfileOutcome { text: text.to_owned(), ..ProfileOutcome::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_birthday_there_and_back() {
        assert_eq!(shown_day("1999-09-05"), "05/09/1999");
        assert_eq!(shown_day(""), "");
        assert_eq!(sent_day("05/09/1999"), "1999-09-05");
        assert_eq!(sent_day(" 5/9/1999 "), "1999-09-05");
        let ok = |text: &str| features::validate_profile("A", 0, &sent_day(text)).is_ok();
        assert!(ok("29/02/2000") && ok("1.1.1990"));
        assert!(!ok("30/02/2000") && !ok("hôm qua") && !ok("") && !ok("1990/01/02"));
    }
}
