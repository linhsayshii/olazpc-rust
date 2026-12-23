//! "Định danh tài khoản" and "Nâng cấp lên cộng đồng": the Mac's `CommunitySheets`.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use olaz_core::Command;
use olaz_core::community::{self, CommunityGate, CommunityPurpose};

use super::{button, foot, page, wrapped};
use crate::ui::Ui;

impl Ui {
    /// Before a community is made (`group` is `None`) or a group becomes one.
    pub(super) async fn community_gate(&self, group: Option<String>) -> CommunityGate {
        let Some(engine) = &self.engine else { return CommunityGate::Ready };
        let api = std::sync::Arc::clone(&engine.api);
        let gate = engine.ask(async move {
            match group {
                Some(id) => community::check_upgrade(&api, &id).await,
                None => community::check_create(&api).await,
            }
        });
        gate.await.unwrap_or(CommunityGate::Refused { text: community::COMMUNITY_ERROR_TEXT.to_owned() })
    }

    /// Zalo wants to know who makes a community; the user proves it on the phone.
    pub(super) fn verify_account(self: &Rc<Self>, text: &str, name: Option<String>, purpose: CommunityPurpose) {
        let content = page();
        content.append(&wrapped(text, &[]));
        content.append(&wrapped("1. Nhấn \"Gửi tin nhắn định danh\"", &["dim"]));
        content.append(&wrapped(
            "2. Trên Zalo điện thoại, trong tin nhắn từ Zalo Định danh Tài khoản, nhấn \"Định danh tài khoản\"",
            &["dim"],
        ));
        let (leave, send) = (button("Đóng", ""), button("Gửi tin nhắn định danh", "suggested-action"));
        content.append(&foot(None, &[&leave, &send]));
        let dialog = Self::sheet("Định danh tài khoản", 440, -1, &content);
        super::closes(&leave, &dialog);
        self.on_click(&send, move |ui| {
            let (ui, name) = (Rc::clone(ui), name.clone());
            glib::spawn_future_local(async move {
                let uid = ui.model.borrow().my_uid();
                let sent = match &ui.engine {
                    Some(engine) => {
                        let api = std::sync::Arc::clone(&engine.api);
                        let work =
                            async move { community::send_verification(&api, &uid, name.as_deref(), purpose).await };
                        engine.ask(work).await
                    }
                    None => Some((true, community::VERIFY_SENT_TEXT.to_owned())),
                };
                ui.show_toast(&sent.map_or_else(|| community::VERIFY_SEND_FAILED_TEXT.to_owned(), |s| s.1));
            });
        });
        dialog.present(Some(&self.window));
    }

    pub(super) fn upgrade_group(self: &Rc<Self>, id: &str) {
        let content = page();
        for line in [
            "Mở rộng quy mô đến 1000 thành viên.",
            "Dành cho các trò chuyện kinh doanh, giúp tiếp cận khách hàng hiệu quả hơn",
            "Hỗ trợ các tính năng giúp nâng cao quyền riêng tư",
        ] {
            content.append(&wrapped(&format!("•  {line}"), &[]));
        }
        let (cancel, go) = (button("Hủy", ""), button("Xác nhận nâng cấp", "suggested-action"));
        content.append(&foot(None, &[&cancel, &go]));
        let dialog = Self::sheet("Nâng cấp lên cộng đồng", 440, -1, &content);
        super::closes(&cancel, &dialog);
        let (weak, id, button) = (dialog.downgrade(), id.to_owned(), go.downgrade());
        self.on_click(&go, move |ui| {
            let (ui, weak, group_id, button) = (Rc::clone(ui), weak.clone(), id.clone(), button.clone());
            glib::spawn_future_local(async move {
                let busy = |on: bool| button.upgrade().into_iter().for_each(|b| b.set_sensitive(!on));
                busy(true);
                match ui.community_gate(Some(group_id.clone())).await {
                    CommunityGate::Ready => {
                        let command = Command::UpgradeGroupToCommunity { group_id, now_ms: crate::now_ms() };
                        if ui.run(command).await {
                            super::close(&weak);
                        } else {
                            ui.explain("Nâng cấp lên cộng đồng", community::COMMUNITY_ERROR_TEXT, "OK").await;
                        }
                    }
                    CommunityGate::Verify { text, .. } => {
                        let name = ui.model.borrow().conversation(&group_id).map(|c| c.name.clone());
                        ui.verify_account(&text, name, CommunityPurpose::Upgrade);
                    }
                    CommunityGate::Refused { text } => {
                        ui.explain(community::CANNOT_UPGRADE_TEXT, &text, "Đã hiểu").await;
                    }
                }
                busy(false);
            });
        });
        dialog.present(Some(&self.window));
    }
}
