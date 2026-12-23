//! What the window shows, kept from the core's change stream. No GTK here.

use std::collections::{BTreeMap, HashMap, HashSet};

use olaz_core::conversations::{ConversationActionsState, ConversationExtras, ConversationSummary};
use olaz_core::messages::WindowDelta;
use olaz_core::notify::NotificationSettingsSnapshot;
use olaz_core::typing::TypingStatus;
use olaz_core::{CoreChanges, SessionSnapshot};
use olaz_wire::ChatMessage;

use crate::download::Received;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mailbox {
    Inbox,
    Other,
    Unread,
    Strangers,
}

/// One line of the chat: the message and how it joins its neighbours.
#[derive(Clone, PartialEq)]
pub struct MessageRow {
    pub message: ChatMessage,
    /// Set on the first message of a day.
    pub new_day: bool,
    pub first: bool,
    pub last: bool,
    pub is_group: bool,
    /// Only the newest message of mine shows "Đã gửi" / "Đã xem".
    pub shows_status: bool,
    pub received: Option<Received>,
    pub highlighted: bool,
}

#[derive(Default)]
pub struct Model {
    pub session: SessionSnapshot,
    pub conversations: Vec<ConversationSummary>,
    pub flags: ConversationActionsState,
    pub extras: ConversationExtras,
    pub windows: HashMap<String, Vec<ChatMessage>>,
    pub has_more: BTreeMap<String, bool>,
    pub typing: BTreeMap<String, TypingStatus>,
    pub notifications: NotificationSettingsSnapshot,
    /// Files downloaded since the program started, by message id.
    pub received: HashMap<String, Received>,
    /// The message a search or a quote led to.
    pub highlighted: Option<String>,
}

impl Model {
    pub fn apply(&mut self, changes: CoreChanges) {
        if let Some(v) = changes.session {
            self.session = v;
        }
        if let Some(v) = changes.conversations {
            self.conversations = v;
        }
        if let Some(v) = changes.conversation_flags {
            self.flags = v;
        }
        if let Some(v) = changes.conversation_extras {
            self.extras = v;
        }
        if let Some(v) = changes.typing {
            self.typing = v;
        }
        if let Some(v) = changes.notification_settings {
            self.notifications = v;
        }
        if changes.messages_reset_all {
            self.windows.clear();
            self.has_more.clear();
        }
        if let Some(v) = changes.message_meta {
            self.has_more = v.has_more_history;
        }
        for delta in changes.window_deltas {
            self.apply_window(delta);
        }
    }

    /// Same rules as the Mac's `applyCoreChanges`: append skips known ids, patch sorts by (date, id) after an insert.
    fn apply_window(&mut self, delta: WindowDelta) {
        match delta {
            WindowDelta::Reset { conv_id, messages } => {
                self.windows.insert(conv_id, messages);
            }
            WindowDelta::Append { conv_id, messages } => {
                let list = self.windows.entry(conv_id).or_default();
                let known: HashSet<String> = list.iter().map(|m| m.id.clone()).collect();
                list.extend(messages.into_iter().filter(|m| !known.contains(&m.id)));
            }
            WindowDelta::Patch { conv_id, upserts, removed_ids } => {
                let list = self.windows.entry(conv_id).or_default();
                let removed: HashSet<String> = removed_ids.into_iter().collect();
                list.retain(|m| !removed.contains(&m.id));
                let mut index: HashMap<String, usize> =
                    list.iter().enumerate().map(|(i, m)| (m.id.clone(), i)).collect();
                let mut inserted = false;
                for m in upserts {
                    if let Some(&i) = index.get(&m.id) {
                        list[i] = m;
                    } else {
                        index.insert(m.id.clone(), list.len());
                        list.push(m);
                        inserted = true;
                    }
                }
                if inserted {
                    list.sort_by(|a, b| a.date_ms.cmp(&b.date_ms).then_with(|| a.id.cmp(&b.id)));
                }
            }
            WindowDelta::Remove { conv_id } => {
                self.windows.remove(&conv_id);
            }
        }
    }

    pub fn conversation(&self, id: &str) -> Option<&ConversationSummary> {
        self.conversations.iter().find(|c| c.id == id)
    }

    fn in_mailbox(&self, c: &ConversationSummary, mailbox: Mailbox, strangers: &HashSet<&str>) -> bool {
        const ARCHIVED: i32 = olaz_core::conversations::FLAG_ARCHIVED;
        let archived = self.flags.flags_for(&c.id) & ARCHIVED != 0;
        let stranger = strangers.contains(c.id.as_str());
        !self.flags.is_hidden(&c.id)
            && match mailbox {
                Mailbox::Inbox => !archived && !stranger,
                Mailbox::Other => archived,
                Mailbox::Unread => c.unread > 0 || self.flags.has_unread_mark(&c.id),
                Mailbox::Strangers => stranger,
            }
    }

    /// The conversations of a mailbox, or every one whose name matches while searching. The core already sorted them.
    pub fn listing(&self, mailbox: Mailbox, query: &str) -> Vec<ConversationSummary> {
        let strangers: HashSet<&str> = self.extras.stranger_folder_ids.iter().map(String::as_str).collect();
        let query = fold(query);
        self.conversations
            .iter()
            .filter(|c| {
                if query.is_empty() {
                    self.in_mailbox(c, mailbox, &strangers)
                } else {
                    !self.flags.is_hidden(&c.id) && fold(&c.name).contains(&query)
                }
            })
            .cloned()
            .collect()
    }

    /// Chats (not messages) with something unread, as beside the Mac's sidebar rows.
    pub fn unread_chats(&self, mailbox: Mailbox) -> usize {
        self.listing(mailbox, "").iter().filter(|c| c.unread > 0).count()
    }

    pub fn is_pinned(&self, c: &ConversationSummary) -> bool {
        c.pinned || self.flags.is_pinned(&c.id)
    }

    pub fn is_muted(&self, id: &str, now_ms: i64) -> bool {
        self.notifications.mutes.get(id).is_some_and(|m| m.is_active(now_ms))
    }

    pub fn typing_text(&self, c: &ConversationSummary) -> Option<String> {
        let who = self.typing.get(&c.id)?;
        let device = if who.on_pc { " trên máy tính" } else { "" };
        Some(if c.is_group {
            format!("{} đang soạn tin{device}", who.name)
        } else {
            format!("Đang soạn tin{device}")
        })
    }

    /// `day_of` maps a time in ms to its local day; injected so the rule is testable.
    pub fn rows(&self, conv_id: &str, day_of: impl Fn(i64) -> i64) -> Vec<MessageRow> {
        let Some(messages) = self.windows.get(conv_id) else { return Vec::new() };
        let is_group = self.conversation(conv_id).is_some_and(|c| c.is_group);
        let last_mine = messages.iter().rposition(|m| m.is_mine && is_bubble(m));
        let joins = |a: &ChatMessage, b: &ChatMessage| {
            a.sender_id == b.sender_id
                && a.is_mine == b.is_mine
                && is_bubble(a)
                && is_bubble(b)
                && (b.date_ms - a.date_ms).abs() < 300_000
                && day_of(a.date_ms) == day_of(b.date_ms)
        };
        messages
            .iter()
            .enumerate()
            .map(|(i, m)| MessageRow {
                message: m.clone(),
                new_day: i == 0 || day_of(messages[i - 1].date_ms) != day_of(m.date_ms),
                first: i == 0 || !joins(&messages[i - 1], m),
                last: i + 1 == messages.len() || !joins(m, &messages[i + 1]),
                is_group,
                shows_status: Some(i) == last_mine,
                received: self.received.get(&m.id).cloned(),
                highlighted: self.highlighted.as_ref() == Some(&m.id),
            })
            .collect()
    }
}

/// Everything except the centred lines ("… đã thêm …", notices).
pub fn is_bubble(m: &ChatMessage) -> bool {
    !matches!(m.kind, olaz_wire::Kind::System | olaz_wire::Kind::Notice { .. })
}

/// Lower case without Vietnamese marks: "Đặng Hạnh" matches "dang hanh".
pub fn fold(s: &str) -> String {
    olaz_core::messages::contact_fold(s.trim())
}

/// The smallest splice turning `old` into `new`: `(position, removed, inserted range of new)`; `None` when equal.
/// The list views keep every untouched row, so the scroll position stays.
pub fn diff<T: PartialEq>(old: &[T], new: &[T]) -> Option<(usize, usize, std::ops::Range<usize>)> {
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if head == old.len() && head == new.len() {
        return None;
    }
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev()).take_while(|(a, b)| a == b).count();
    Some((head, old.len() - head - tail, head..new.len() - tail))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::message;

    const DAY: i64 = 86_400_000;

    fn ids(model: &Model) -> Vec<&str> {
        model.windows["c"].iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn window_deltas() {
        let msg = |id: &str, at: i64, text: &str| message("c", id, ("2", "An"), at, text);
        let mut model = Model::default();
        model.apply_window(WindowDelta::Reset { conv_id: "c".into(), messages: vec![msg("b", 20, "b")] });
        let again = vec![msg("b", 20, "b"), msg("d", 40, "d")];
        model.apply_window(WindowDelta::Append { conv_id: "c".into(), messages: again });
        assert_eq!(ids(&model), ["b", "d"]);
        model.apply_window(WindowDelta::Patch {
            conv_id: "c".into(),
            upserts: vec![msg("c", 30, "c"), msg("a", 10, "a"), msg("d", 40, "sửa")],
            removed_ids: vec!["b".into()],
        });
        assert_eq!(ids(&model), ["a", "c", "d"]);
        assert_eq!(model.windows["c"][2].text, "sửa");
        model.apply_window(WindowDelta::Remove { conv_id: "c".into() });
        assert!(model.windows.is_empty());
    }

    #[test]
    fn neighbours_join_only_same_sender_same_day_within_five_minutes() {
        let mut model = Model::default();
        let from = |id: &str, uid: &str, at: i64| message("c", id, (uid, "x"), at, "x");
        model.windows.insert(
            "c".into(),
            vec![
                from("1", "2", 0),
                from("2", "2", 60_000),
                from("3", "3", 70_000),
                from("4", "3", 70_000 + 300_000),
                from("5", "1", DAY - 1),
                from("6", "1", DAY),
            ],
        );
        let rows = model.rows("c", |ms| ms.div_euclid(DAY));
        let shape: Vec<_> = rows.iter().map(|r| (r.new_day, r.first, r.last, r.shows_status)).collect();
        assert_eq!(
            shape,
            [
                (true, true, false, false),
                (false, false, true, false),
                (false, true, true, false),
                (false, true, true, false),
                (false, true, true, false),
                (true, true, true, true),
            ]
        );
    }

    #[test]
    fn diff_is_the_smallest_splice() {
        assert_eq!(diff(&[1, 2, 3], &[1, 2, 3]), None);
        assert_eq!(diff(&[1, 2, 3], &[1, 9, 3]), Some((1, 1, 1..2)));
        assert_eq!(diff(&[1, 1], &[1, 1, 1]), Some((2, 0, 2..3)));
        assert_eq!(diff(&[2, 3], &[1, 2, 3]), Some((0, 0, 0..1)));
        assert_eq!(diff(&[1, 2], &[]), Some((0, 2, 0..0)));
        // Every splice really turns old into new.
        for old in ["", "a", "ab", "aba", "abab", "bbbb"] {
            for new in ["", "a", "ba", "aab", "ababa", "bb"] {
                let (old, new) = (old.as_bytes(), new.as_bytes());
                let mut out = old.to_vec();
                if let Some((at, removed, range)) = diff(old, new) {
                    out.splice(at..at + removed, new[range].iter().copied());
                }
                assert_eq!(out, new);
            }
        }
    }

    #[test]
    fn search_ignores_marks_and_case() {
        assert!(fold("Nhóm Đặng Hạnh").contains(&fold(" dang HANH")));
    }
}
