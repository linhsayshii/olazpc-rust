//! "Gửi tin đồng thời": one text to several friends, one after the other. The Mac's `BroadcastSheet`.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::PoisonError;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use olaz_core::Command;
use olaz_core::broadcast::{MAX_RECIPIENTS, Period, Quota, SEND_DELAY_MS, over_limit_text, refusal};

use super::picker::{Picker, Refusal};
use super::{button, foot, page, wrapped};
use crate::engine::Outgoing;
use crate::ui::parts::Choice;
use crate::ui::{Ui, rows};

/// The Mac's key and form: "day,week,month,dayCount,weekCount,monthCount".
const QUOTA_KEY: &str = "broadcastQuota";

fn read_quota(text: &str) -> Quota {
    let n: Vec<i64> = text.split(',').filter_map(|part| part.trim().parse().ok()).collect();
    match n[..] {
        [day, week, month, day_count, week_count, month_count] => {
            Quota { day, week, month, day_count, week_count, month_count }
        }
        _ => Quota::default(),
    }
}

fn write_quota(q: &Quota) -> String {
    [q.day, q.week, q.month, q.day_count, q.week_count, q.month_count].map(|n| n.to_string()).join(",")
}

fn period(now: &glib::DateTime) -> Period {
    let (year, month, day) = (now.year(), now.month(), now.day_of_month());
    // Days since the year 1, as the Mac counts them.
    let days = (glib::DateTime::from_utc(year, month, day, 0, 0, 0.0).map_or(0, |d| d.to_unix())) / 86_400 + 719_163;
    Period {
        day: days,
        week: i64::from(now.week_numbering_year() * 100 + now.week_of_year()),
        month: i64::from(year * 12 + month),
    }
}

impl Ui {
    async fn broadcast_quota(&self) -> Quota {
        let Some(engine) = &self.engine else { return self.groups.demo_quota.get() };
        let slot = engine.store.clone();
        let read = move || {
            let store = slot.lock().unwrap_or_else(PoisonError::into_inner).clone()?;
            let store = store.lock().unwrap_or_else(PoisonError::into_inner);
            store.get_preference_string(QUOTA_KEY).ok().flatten()
        };
        let text = engine.handle().spawn_blocking(read).await.ok().flatten();
        text.map(|t| read_quota(&t)).unwrap_or_default()
    }

    async fn keep_broadcast_quota(&self, quota: Quota) {
        let Some(engine) = &self.engine else { return self.groups.demo_quota.set(quota) };
        let slot = engine.store.clone();
        let write = move || {
            let store = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let mut store = store.as_ref().map(|s| s.lock().unwrap_or_else(PoisonError::into_inner));
            store.as_mut().is_some_and(|s| s.set_preference_string(QUOTA_KEY, &write_quota(&quota)).is_ok())
        };
        if !engine.handle().spawn_blocking(write).await.unwrap_or(false) {
            tracing::warn!("broadcast: the quota was not saved");
        }
    }

    pub(super) fn broadcast(self: &Rc<Self>) {
        let friends: Vec<Choice> = self.friends_to_choose().into_iter().map(|f| f.1).collect();
        let picker = Picker::new(self, "Tìm kiếm", MAX_RECIPIENTS, Vec::new(), Default::default());
        picker.root.set_vexpand(true);
        let count = rows::label("", &["small", "dim"]);
        let notice = wrapped("", &["small", "notice-line"]);
        notice.set_visible(false);
        let (area, text) = super::text_area("Nhập nội dung tin nhắn...", "Nội dung gửi", 84);
        let (cancel, send) = (button("Hủy", ""), button("Gửi", "suggested-action"));
        let content = page();
        content.append(&picker.root);
        content.append(&notice);
        content.append(&rows::label("Nội dung gửi", &["small", "dim"]));
        content.append(&area);
        content.append(&foot(Some(&count), &[&cancel, &send]));
        let dialog = Self::sheet("Gửi tin đồng thời", 440, 640, &content);
        super::closes(&cancel, &dialog);

        let (weak, button, warn) = (Rc::downgrade(&picker), send.downgrade(), notice.clone());
        let changed = move |refusal: Option<Refusal>| {
            let (Some(picker), Some(button)) = (weak.upgrade(), button.upgrade()) else { return };
            let chosen = picker.chosen().len();
            count.set_label(&format!("Đã chọn {chosen}/{MAX_RECIPIENTS}"));
            button.set_sensitive(chosen > 0);
            warn.set_visible(refusal.is_some());
            warn.set_label(&over_limit_text());
        };
        changed(None);
        picker.on_change(changed);
        picker.show(vec![(String::new(), friends)], "Chưa có bạn bè");

        let (weak, busy) = (dialog.downgrade(), Rc::new(Cell::new(false)));
        // The button holds the picker, so it lives as long as the sheet.
        self.on_click(&send, move |ui| {
            if busy.replace(true) {
                return;
            }
            let (ui, to, text) = (Rc::clone(ui), picker.chosen(), super::text_of(&text));
            let (weak, notice, busy) = (weak.clone(), notice.clone(), Rc::clone(&busy));
            glib::spawn_future_local(async move {
                let quota = ui.broadcast_quota().await;
                let Some(now) = glib::DateTime::now_local().ok().map(|d| period(&d)) else { return };
                if let Some(why) = refusal(&quota, now, to.len(), &text) {
                    notice.set_label(&why);
                    notice.set_visible(true);
                    return busy.set(false);
                }
                // Counted before the first message leaves: a crash in between must not give a free round.
                ui.keep_broadcast_quota(quota.recorded(now)).await;
                super::close(&weak);
                ui.send_to_all(to, text).await;
            });
        });
        dialog.present(Some(&self.window));
        area.child_focus(gtk::DirectionType::TabForward);
    }

    async fn send_to_all(self: &Rc<Self>, to: Vec<String>, text: String) {
        let mut failed = 0;
        for id in &to {
            let sent = match &self.engine {
                Some(engine) => {
                    let message = Outgoing { text: text.trim().to_owned(), ..Outgoing::default() };
                    engine.send_text(id.clone(), message).await
                }
                None => {
                    self.run(Command::SendText {
                        conv_id: id.clone(),
                        text: text.trim().to_owned(),
                        quote_id: None,
                        mentions: Vec::new(),
                        styles: Vec::new(),
                        urgency: 0,
                        client_id: 0,
                        now_ms: crate::now_ms(),
                        is_e2ee: None,
                        ttl_ms: None,
                        link: None,
                    })
                    .await
                }
            };
            failed += usize::from(!sent);
            glib::timeout_future(Duration::from_millis(SEND_DELAY_MS)).await;
        }
        if failed > 0 {
            self.show_toast(&format!("Không gửi được cho {failed}/{} người", to.len()));
        }
        let last = {
            let model = self.model.borrow();
            to.iter().rev().find(|id| !model.flags.is_hidden(id) && model.conversation(id).is_some()).cloned()
        };
        if let Some(id) = last {
            self.select(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quota_is_kept_as_on_the_mac() {
        let q = Quota { day: 739_000, week: 202_652, month: 24_324, day_count: 1, week_count: 2, month_count: 3 };
        assert_eq!(write_quota(&q), "739000,202652,24324,1,2,3");
        assert_eq!(read_quota(&write_quota(&q)), q);
        assert_eq!(read_quota("1,2"), Quota::default());
    }

    #[test]
    fn a_new_day_and_week_are_told_apart() {
        let at = |y, m, d, h| period(&glib::DateTime::from_utc(y, m, d, h, 0, 0.0).unwrap());
        assert_eq!(at(1, 1, 1, 9).day, 1);
        assert_eq!(at(2026, 12, 23, 0), at(2026, 12, 23, 23));
        let (sunday, monday) = (at(2026, 12, 27, 12), at(2026, 12, 28, 12));
        assert_eq!(monday.day - sunday.day, 1);
        assert_eq!((sunday.week, monday.week, monday.month), (202_652, 202_653, 2026 * 12 + 12));
    }
}
