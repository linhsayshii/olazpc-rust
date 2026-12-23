//! Who reacted to a message and who has read it.

use std::collections::BTreeMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use olaz_core::Command;
use olaz_wire::{ChatMessage, Reaction, Status, UNKNOWN_NAME, sanitize_profile_uid, strip_user_prefix};

use crate::model::{Model, Seen};
use crate::ui::parts::{column, list, scrolled};
use crate::ui::rows::{Paint, avatar, label};
use crate::ui::{Ui, parts};

/// Larger groups do not say who has read what.
const FEW: i64 = 20;

/// The name and picture of someone, as this account knows them.
pub(super) fn person(model: &Model, uid: &str) -> Seen {
    let clean = strip_user_prefix(uid);
    let clean = sanitize_profile_uid(&clean).unwrap_or(clean);
    if clean == strip_user_prefix(&model.my_uid()) {
        let avatar = model.session.profile.as_ref().and_then(|p| p.avatar.clone());
        return Seen { name: "Bạn".to_owned(), avatar };
    }
    let friend = model.contacts.friends.iter().find(|f| f.id == clean);
    let known = model.profiles.get(&clean);
    let member = || model.groups.member_cache.values().flatten().find(|m| strip_user_prefix(&m.id) == clean);
    let member = if friend.is_none() && known.is_none() { member() } else { None };
    let name = [model.aliases.get(&clean), friend.map(|f| &f.name), known.map(|p| &p.name), member.map(|m| &m.name)];
    Seen {
        name: name.into_iter().flatten().find(|n| !n.trim().is_empty()).map_or(UNKNOWN_NAME, |n| n).to_owned(),
        avatar: friend
            .and_then(|f| f.avatar.clone())
            .or_else(|| known.map(|p| p.avatar.clone()))
            .or_else(|| member.and_then(|m| m.avatar.clone()))
            .filter(|a| !a.is_empty()),
    }
}

// MARK: Đã xem

#[derive(Default, Debug, PartialEq)]
pub(super) struct Readers {
    pub(super) seen: Vec<String>,
    pub(super) delivered: Vec<String>,
    names: bool,
    everyone: bool,
}

/// What the receipts say about a message of mine. Its number is compared: a mark covers everything before it.
pub(super) fn readers(model: &Model, m: &ChatMessage, is_group: bool) -> Readers {
    let mut out = Readers::default();
    let (Ok(id), true) = (m.id.parse::<i64>(), m.is_mine) else { return out };
    let Some(marks) = model.receipts.get(&m.conversation_id) else { return out };
    let mut marks: Vec<_> = marks.iter().collect();
    marks.sort_by(|a, b| b.1.seen.cmp(&a.1.seen).then_with(|| a.0.cmp(b.0)));
    for (uid, mark) in marks {
        if mark.seen >= id {
            out.seen.push(uid.clone());
        } else if mark.deliver >= id {
            out.delivered.push(uid.clone());
        }
    }
    let total = model.conversation(&m.conversation_id).map_or(0, |c| c.members);
    out.names = is_group && (1..=FEW).contains(&total);
    out.everyone = is_group && i64::try_from(out.seen.len()).unwrap_or(0) + 1 >= total;
    out
}

impl Readers {
    pub(super) fn status(&self) -> Option<Status> {
        if self.seen.is_empty() {
            (!self.delivered.is_empty()).then_some(Status::Delivered)
        } else {
            Some(Status::Seen)
        }
    }

    pub(super) fn faces(&self, model: &Model) -> Vec<Seen> {
        if self.names { self.seen.iter().map(|uid| person(model, uid)).collect() } else { Vec::new() }
    }
}

/// The small faces under my last message.
pub(in crate::ui) fn faces(seen: &[Seen], id: &str, paint: &Paint) -> gtk::Widget {
    let shown = if seen.len() <= 3 { seen.len() } else { 2 };
    let out = gtk::Box::builder().css_classes(["seen"]).build();
    for one in &seen[..shown] {
        out.append(&avatar(one.avatar.as_deref(), &one.name, 14, &paint.images));
    }
    if seen.len() > shown {
        out.append(&label(&format!("+{}", seen.len() - shown), &["more"]));
    }
    let names: Vec<&str> = seen.iter().map(|s| s.name.as_str()).collect();
    let button = gtk::Button::builder().child(&out).css_classes(["bare"]).focus_on_click(false).build();
    let tip = format!("Đã xem:\n{}", names.join(", "));
    button.set_tooltip_text(Some(&tip));
    button.update_property(&[gtk::accessible::Property::Label(&tip)]);
    let (ui, id) = (paint.ui.clone(), id.to_owned());
    button.connect_clicked(move |button| {
        if let Some(ui) = ui.upgrade() {
            ui.show_readers(&id, button);
        }
    });
    button.upcast()
}

/// Hangs a bubble with `content` on `at` until it is closed.
pub(super) fn popover(
    at: &impl IsA<gtk::Widget>,
    content: &impl IsA<gtk::Widget>,
    canvas: &gtk::Overlay,
) -> gtk::Popover {
    let out = gtk::Popover::builder().child(content).css_classes(["olaz", "people-list"]).build();
    // On the chat, not on the row: a row can be drawn again while this is open.
    out.set_parent(canvas);
    if let Some(place) = at.compute_bounds(canvas) {
        #[expect(clippy::cast_possible_truncation, reason = "a place on the screen")]
        out.set_pointing_to(Some(&gtk::gdk::Rectangle::new(
            place.x() as i32,
            place.y() as i32,
            place.width() as i32,
            place.height() as i32,
        )));
    }
    out.connect_closed(|out| {
        let out = out.clone();
        glib::idle_add_local_once(move || out.unparent());
    });
    out.popup();
    out
}

impl Ui {
    fn show_readers(self: &Rc<Self>, id: &str, at: &gtk::Button) {
        let content = column(10);
        content.set_width_request(252);
        {
            let model = self.model.borrow();
            let shown = self.shown_messages.borrow();
            let Some(row) = shown.iter().find(|r| r.message.id == id) else { return };
            let read = readers(&model, &row.message, row.is_group);
            for (title, uids) in [("Đã xem", &read.seen), ("Đã nhận", &read.delivered)] {
                if uids.is_empty() {
                    continue;
                }
                let part = column(6);
                let all = if read.everyone && title == "Đã xem" { " Tất cả" } else { "" };
                part.append(&label(&format!("{title} ({}){all}", uids.len()), &["small", "name"]));
                for uid in uids {
                    let one = person(&model, uid);
                    let line = gtk::Box::builder().spacing(8).build();
                    line.append(&avatar(one.avatar.as_deref(), &one.name, 24, &self.images));
                    line.append(&label(&one.name, &["small"]));
                    part.append(&line);
                }
                content.append(&part);
            }
        }
        let note =
            format!("(*) Thông tin chi tiết \"Đã xem\", \"Đã nhận\" chỉ hiển thị với nhóm không quá {FEW} người");
        let note = label(&note, &["status", "dim"]);
        note.set_wrap(true);
        note.set_width_chars(30);
        note.set_max_width_chars(38);
        content.append(&note);
        popover(at, &content, &self.canvas);
    }

    /// Asks the server who has read my last message, at most twice a minute.
    pub(super) fn ask_who_read(self: &Rc<Self>) {
        let Some(engine) = &self.engine else { return };
        let Some(m) = self.shown_messages.borrow().iter().rfind(|r| r.shows_status).map(|r| r.message.clone()) else {
            return;
        };
        if m.id.parse::<i64>().is_err() {
            return;
        }
        let now = crate::now_ms();
        let asked = self.cards.seen.borrow().as_ref().is_some_and(|(id, at)| *id == m.id && now - at < 30_000);
        if asked {
            return;
        }
        let mut members = Vec::new();
        {
            let model = self.model.borrow();
            let Some(chat) = model.conversation(&m.conversation_id) else { return };
            if chat.is_group {
                let me = model.my_uid();
                let known = model.groups.member_cache.get(&chat.id).into_iter().flatten();
                members = known.map(|p| strip_user_prefix(&p.id)).filter(|id| *id != me).collect();
                // The members come a moment after the chat; then this is asked again.
                if chat.members > FEW || members.is_empty() {
                    return;
                }
            }
        }
        self.cards.seen.replace(Some((m.id, now)));
        let (api, core, conv_id) = (engine.api.clone(), engine.core.clone(), m.conversation_id);
        engine.handle().spawn(async move {
            if let Ok(entries) = api.fetch_message_status(&conv_id, &members).await
                && !entries.is_empty()
            {
                let entries = entries.into_iter().map(|e| (e.uid, e.seen, e.deliver)).collect();
                core.send(Command::ApplyMessageStatus { conv_id, entries });
            }
        });
    }
}

// MARK: Biểu cảm

/// The reactions on the corner of a bubble.
pub(in crate::ui) fn chips(m: &ChatMessage) -> gtk::Box {
    let out = gtk::Box::builder().spacing(3).build();
    for reaction in &m.reactions {
        let text = if reaction.count > 1 {
            format!("{} {}", reaction.icon.emoji, short(reaction.count))
        } else {
            reaction.icon.emoji.clone()
        };
        let chip = gtk::Button::builder().label(text).css_classes(["reaction"]).focus_on_click(false).build();
        chip.set_action_target_value(Some(&m.id.to_variant()));
        chip.set_action_name(Some("win.reactions"));
        if reaction.includes_me {
            chip.add_css_class("me");
        }
        let tip = names(reaction);
        chip.set_tooltip_text(Some(&tip));
        chip.update_property(&[gtk::accessible::Property::Label(&format!("{} {tip}", reaction.icon.emoji))]);
        out.append(&chip);
    }
    out
}

/// "A, B và C", "A, B, C và 4 người khác".
fn names(r: &Reaction) -> String {
    let shown = &r.names[..r.names.len().min(3)];
    let others = r.people - i64::try_from(shown.len()).unwrap_or(0);
    match shown {
        [] => format!("{} người", r.people.max(1)),
        _ if others > 0 => format!("{} và {others} người khác", shown.join(", ")),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} và {last}", rest.join(", ")),
    }
}

fn short(count: i64) -> String {
    match count {
        ..=999 => count.to_string(),
        _ => format!("{}k{}", (count / 1000).min(9), if count % 1000 > 0 || count > 9999 { "+" } else { "" }),
    }
}

/// One person and what they reacted with.
#[derive(Debug, Default, PartialEq)]
struct Reactor {
    uid: String,
    me: bool,
    /// Kept only when the server gave a name and no id.
    name: Option<String>,
    /// Kind of reaction, its picture, how often.
    icons: Vec<(String, String, i64)>,
}

impl Reactor {
    fn total(&self) -> i64 {
        self.icons.iter().map(|i| i.2).sum()
    }
}

/// Everyone who reacted, the most eager first. Same rules as the Mac's `reactors(for:)`.
fn reactors(m: &ChatMessage, me: &str) -> Vec<Reactor> {
    let mut people: BTreeMap<String, Reactor> = BTreeMap::new();
    let mut add = |uid: String, me: bool, name: Option<String>, r: &Reaction, count: i64| {
        let one = people.entry(uid.clone()).or_insert_with(|| Reactor { uid, me, name, icons: Vec::new() });
        match one.icons.iter_mut().find(|i| i.0 == r.icon.r#type) {
            Some(icon) => icon.2 += count,
            None => one.icons.push((r.icon.r#type.clone(), r.icon.emoji.clone(), count)),
        }
    };
    for r in &m.reactions {
        for (uid, count) in r.user_counts.iter().filter(|(_, count)| **count > 0) {
            let uid = uid.trim();
            if ["", "__legacy__", "unknown", "-1"].contains(&uid) {
                continue;
            }
            let clean = sanitize_profile_uid(uid).unwrap_or_else(|| uid.to_owned());
            let mine = clean == me || uid == "0" || uid == "me";
            add(if mine { me.to_owned() } else { clean }, mine, None, r, *count);
        }
        if !r.user_counts.is_empty() {
            continue;
        }
        if r.includes_me {
            add(me.to_owned(), true, None, r, 1);
        }
        let named = r.names.iter().filter(|n| !n.trim().is_empty() && *n != "Bạn" && *n != UNKNOWN_NAME);
        let mut known = i64::from(r.includes_me);
        for name in named {
            add(format!("name:{name}"), false, Some(name.clone()), r, 1);
            known += 1;
        }
        if known == 0 {
            add(format!("type:{}", r.icon.r#type), false, Some(UNKNOWN_NAME.to_owned()), r, r.count.max(1));
        }
    }
    let mut out: Vec<Reactor> = people.into_values().collect();
    let first = |r: &Reactor| r.icons.iter().filter_map(|i| i.0.parse::<i64>().ok()).min().unwrap_or(i64::MAX);
    out.sort_by(|a, b| {
        (b.total().cmp(&a.total())).then(b.me.cmp(&a.me)).then(first(a).cmp(&first(b))).then(a.uid.cmp(&b.uid))
    });
    out
}

impl Ui {
    /// "Biểu cảm": who reacted, all together and by kind.
    pub(in crate::ui) fn show_reactions(self: &Rc<Self>, m: &ChatMessage) {
        let everyone = reactors(m, &strip_user_prefix(&self.model.borrow().my_uid()));
        let mut kinds: Vec<(String, String, i64)> =
            m.reactions.iter().map(|r| (r.icon.r#type.clone(), r.icon.emoji.clone(), r.count)).collect();
        kinds.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        let stack = gtk::Stack::new();
        let all = m.reactions.iter().map(|r| r.count).sum::<i64>();
        for (kind, title) in std::iter::once((None, format!("Tất cả {}", short(all))))
            .chain(kinds.iter().map(|(t, emoji, n)| (Some(t.as_str()), format!("{emoji} {}", short(*n)))))
        {
            let page = column(0);
            let people = list(&page);
            people.remove_css_class("group-list");
            let mut any = false;
            for one in &everyone {
                let icons: Vec<_> = one.icons.iter().filter(|i| kind.is_none_or(|k| k == i.0)).collect();
                if icons.is_empty() {
                    continue;
                }
                any = true;
                let who = match &one.name {
                    Some(name) => Seen { name: name.clone(), avatar: None },
                    None => person(&self.model.borrow(), &one.uid),
                };
                let line = gtk::Box::builder().spacing(10).css_classes(["reactor"]).build();
                line.append(&avatar(who.avatar.as_deref(), &who.name, 32, &self.images));
                let name = label(&who.name, &[]);
                name.set_hexpand(true);
                name.set_ellipsize(gtk::pango::EllipsizeMode::End);
                line.append(&name);
                let used: String = icons.iter().take(6).map(|i| i.1.as_str()).collect();
                line.append(&label(&used, &[]));
                line.append(&label(&short(icons.iter().map(|i| i.2).sum()), &["small", "dim"]));
                people.append(&line);
            }
            if !any {
                people.append(&parts::nothing("Chưa có biểu cảm nào"));
            }
            let id = kind.map_or_else(|| "all".to_owned(), |k| format!("kind-{k}"));
            stack.add_titled(&scrolled(&page), Some(&id), &title);
        }
        let content = column(8);
        let tabs = gtk::StackSwitcher::builder().stack(&stack).halign(gtk::Align::Center).build();
        content.append(&tabs);
        stack.set_vexpand(true);
        content.append(&stack);
        Self::sheet("Biểu cảm", 340, 400, &content).present(Some(&self.window));
    }
}

#[cfg(test)]
mod tests {
    use olaz_core::conversations::ConversationSummary;
    use olaz_core::read_receipts::Receipt;
    use olaz_wire::ReactionIcon;

    use super::*;
    use crate::demo::message;

    fn reaction(kind: &str, emoji: &str, counts: &[(&str, i64)]) -> Reaction {
        Reaction {
            icon: ReactionIcon::new(kind, "", emoji),
            count: counts.iter().map(|c| c.1).sum(),
            includes_me: false,
            names: Vec::new(),
            people: 1,
            user_counts: counts.iter().map(|(uid, n)| ((*uid).to_owned(), *n)).collect(),
        }
    }

    #[test]
    fn people_are_counted_once_and_sorted() {
        let mut m = message("c", "5", ("2", "An"), 0, "x");
        m.reactions = vec![
            reaction("5", "❤️", &[("22", 1), ("0", 2), ("unknown", 9), ("33", 1)]),
            reaction("3", "👍", &[("33", 1), ("44", 2)]),
        ];
        let out = reactors(&m, "1");
        let shape: Vec<_> = out.iter().map(|r| (r.uid.as_str(), r.me, r.total())).collect();
        assert_eq!(shape, [("1", true, 2), ("33", false, 2), ("44", false, 2), ("22", false, 1)]);
        m.reactions = vec![Reaction { names: vec!["Bạn".into(), "Lan".into()], ..reaction("5", "❤️", &[]) }];
        assert_eq!(reactors(&m, "1")[0].name.as_deref(), Some("Lan"));
        assert_eq!((short(999), short(4200), short(12_000)), ("999".into(), "4k+".into(), "9k+".into()));
    }

    #[test]
    fn a_mark_covers_the_messages_before_it() {
        let mut model = Model::default();
        let chat = |members| ConversationSummary {
            id: "g1".into(),
            is_group: true,
            name: String::new(),
            avatar: None,
            pinned: false,
            members,
            unread: 0,
            preview: None,
        };
        model.conversations = vec![chat(3)];
        let marks = [("2", 100, 100), ("3", 40, 120)];
        let marks = marks.map(|(uid, seen, deliver)| (uid.to_owned(), Receipt { seen, deliver }));
        model.receipts.insert("g1".into(), marks.into());
        let mut m = message("g1", "90", ("1", "Tôi"), 0, "x");
        m.is_mine = true;
        let read = readers(&model, &m, true);
        assert_eq!((read.seen.len(), read.delivered.len(), read.names, read.everyone), (1, 1, true, false));
        assert_eq!(read.status(), Some(Status::Seen));
        model.conversations = vec![chat(21)];
        assert!(readers(&model, &m, true).faces(&model).is_empty());
        m.id = "sent1".into();
        assert_eq!(readers(&model, &m, true), Readers::default());
    }
}
