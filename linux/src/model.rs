//! What the window shows, kept from the core's change stream. No GTK here.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use olaz_core::conversations::{
    CachedGroup, CachedProfile, ConversationActionUI, ConversationActionsState, ConversationExtras, ConversationPrompt,
    ConversationSummary,
};
use olaz_core::groups::{GroupRoles, GroupsState};
use olaz_core::media::SharedMediaKind;
use olaz_core::messages::{ContactsState, WindowDelta};
use olaz_core::notify::{NotificationSettingsSnapshot, ReminderSnapshotData};
use olaz_core::pins::PinsSnapshot;
use olaz_core::polls::{PollDetail, PollsState};
use olaz_core::read_receipts::ReadReceipts;
use olaz_core::typing::TypingStatus;
use olaz_core::{
    CloudSnapshotState, ComposerConfirm, CoreChanges, DeleteUndoSnapshot, ForwardRequest, MessageConfirmState,
    SessionSnapshot, StickerSuggestSetting,
};
use olaz_wire::{ChatMessage, Kind, Status, normalize_contact_uid, sanitize_profile_uid, strip_user_prefix};

use crate::download::Received;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mailbox {
    Inbox,
    Other,
    Unread,
    Strangers,
    /// Locked away behind a PIN.
    Hidden,
    /// "Nhắc bạn": messages, not chats.
    Mentions,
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
    /// The state of the poll of a poll message, once the server told it.
    pub poll: Option<PollDetail>,
    pub poll_look: PollLook,
    pub extra: RowExtra,
}

/// What else decides how a poll message looks.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct PollLook {
    /// No later message is about the same poll.
    pub newest: bool,
    pub failed: bool,
    pub pinned: bool,
}

/// What `ui/cards` adds to a row (`cards::dress`).
#[derive(Clone, Default, PartialEq)]
pub struct RowExtra {
    /// `Some` while several messages are being chosen.
    pub selected: Option<bool>,
    /// The upload was cancelled; it can be sent again.
    pub cancelled: bool,
    /// Who has read my last message, in a small group.
    pub seen: Vec<Seen>,
    /// What the receipts say of my last message, when they know more than the message.
    pub read: Option<Status>,
    pub reminder: Option<ReminderSnapshotData>,
}

#[derive(Clone, PartialEq)]
pub struct Seen {
    pub name: String,
    pub avatar: Option<String>,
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
    pub contacts: ContactsState,
    pub groups: GroupsState,
    /// Lifetime of new messages by chat, in ms; `None` until the server was asked.
    pub auto_delete: Option<BTreeMap<String, i64>>,
    pub ui: ConversationActionUI,
    pub prompt: Option<ConversationPrompt>,
    pub receipts: ReadReceipts,
    pub forward: Option<ForwardRequest>,
    pub delete_undo: Option<DeleteUndoSnapshot>,
    pub message_confirm: Option<MessageConfirmState>,
    pub starred: BTreeSet<String>,
    pub profiles: BTreeMap<String, CachedProfile>,
    pub aliases: BTreeMap<String, String>,
    pub pins: PinsSnapshot,
    pub cached_groups: BTreeMap<String, CachedGroup>,
    pub polls: PollsState,
    pub cloud: CloudSnapshotState,
    pub sticker_suggest: Option<StickerSuggestSetting>,
    pub composer_confirm: Option<ComposerConfirm>,
    pub queued_confirms: Vec<ComposerConfirm>,
    /// Client ids of the uploads the user cancelled.
    pub cancelled_uploads: Vec<String>,
    /// Goes up each time the core ends a selection of messages (a forward of several went out).
    pub selections_ended: u64,
    /// Someone whose chat was opened from a member list before they ever wrote.
    pub newcomer: Option<ConversationSummary>,
    /// Files downloaded since the program started, by message id.
    pub received: HashMap<String, Received>,
    /// The message a search or a quote led to.
    pub highlighted: Option<String>,
}

impl Model {
    pub fn apply(&mut self, changes: CoreChanges) {
        macro_rules! take {
            ($($field:ident = $change:ident),* $(,)?) => {
                $(if let Some(v) = changes.$change { self.$field = v; })*
            };
        }
        take!(
            session = session,
            conversations = conversations,
            flags = conversation_flags,
            extras = conversation_extras,
            typing = typing,
            notifications = notification_settings,
            contacts = contacts,
            groups = groups,
            auto_delete = auto_delete,
            ui = conversation_ui,
            prompt = conversation_prompt,
            receipts = read_receipts,
            forward = forward_request,
            delete_undo = delete_undo,
            message_confirm = message_confirm,
            starred = starred_ids,
            profiles = cached_profiles,
            aliases = aliases,
            pins = pins,
            cached_groups = cached_groups,
            polls = polls,
            cloud = cloud,
            sticker_suggest = sticker_suggest,
            composer_confirm = composer_confirm,
            queued_confirms = queued_composer_confirms,
            cancelled_uploads = cancelled_upload_ids,
        );
        self.selections_ended += u64::from(changes.clear_selection);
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
        self.conversations.iter().chain(&self.newcomer).find(|c| c.id == id)
    }

    pub fn my_uid(&self) -> String {
        self.session.profile.as_ref().map(|p| strip_user_prefix(&p.user_id)).unwrap_or_default()
    }

    /// "Cloud của tôi": the chat with myself.
    pub fn self_chat(&self) -> Option<&str> {
        self.session.self_conversation_id.as_deref().or(self.cloud.self_id.as_deref())
    }

    pub fn roles(&self, group: &str) -> GroupRoles {
        GroupRoles::from_info(&self.groups.detail_object(group).unwrap_or_default())
    }

    pub fn is_friend(&self, id: &str) -> bool {
        let id = normalize_contact_uid(id);
        self.contacts.friends.iter().any(|f| normalize_contact_uid(&f.id) == id)
    }

    /// Whether I may give this person a name of my own ("Đặt tên gợi nhớ"): only a friend, never myself.
    pub fn can_name(&self, id: &str) -> bool {
        let me = normalize_contact_uid(&self.my_uid());
        self.is_friend(id)
            && normalize_contact_uid(id) != me
            && self.session.self_conversation_id.as_deref() != Some(id)
    }

    /// My own name for this person.
    pub fn alias(&self, id: &str) -> Option<&str> {
        let alias = self.aliases.get(&normalize_contact_uid(id)).or_else(|| self.aliases.get(id));
        alias.map(String::as_str).filter(|a| !a.is_empty())
    }

    /// `None` while the blocked list is not known.
    pub fn is_blocked(&self, id: &str) -> Option<bool> {
        let clean = |id: &str| sanitize_profile_uid(id).unwrap_or_else(|| strip_user_prefix(id));
        self.contacts.blocked_users.as_ref().map(|all| all.iter().any(|u| clean(&u.id) == clean(id)))
    }

    /// The chats that may be on the screen. Which ones are hidden comes a moment after the list: until then, none.
    pub fn visible(&self) -> impl Iterator<Item = &ConversationSummary> {
        self.conversations.iter().filter(|c| self.flags.hidden_known && !self.flags.is_hidden(&c.id))
    }

    /// Hidden, and its PIN was not typed for it.
    pub fn is_locked(&self, id: &str) -> bool {
        self.flags.is_hidden(id) && !self.ui.is_unlocked(id)
    }

    /// The conversations of a mailbox, or every one whose name matches while searching. The core already sorted them.
    /// Hidden chats and mentions are not chosen here (`ui/lists`).
    pub fn listing(&self, mailbox: Mailbox, query: &str) -> Vec<ConversationSummary> {
        let strangers: HashSet<&str> = self.extras.stranger_folder_ids.iter().map(String::as_str).collect();
        let query = fold(query);
        let wanted = |c: &&ConversationSummary| {
            if !query.is_empty() {
                return fold(&c.name).contains(&query);
            }
            match mailbox {
                Mailbox::Hidden | Mailbox::Mentions => false,
                Mailbox::Inbox => !self.is_archived(&c.id) && (!strangers.contains(c.id.as_str()) || self.is_pinned(c)),
                Mailbox::Other => self.is_archived(&c.id),
                Mailbox::Unread => c.unread > 0 || self.flags.has_unread_mark(&c.id),
                Mailbox::Strangers => strangers.contains(c.id.as_str()),
            }
        };
        self.visible().filter(wanted).cloned().collect()
    }

    fn is_archived(&self, id: &str) -> bool {
        self.flags.flags_for(id) & olaz_core::conversations::FLAG_ARCHIVED != 0
    }

    /// Chats (not messages) with something unread, as beside the Mac's sidebar rows: inbox, "Khác", strangers.
    pub fn unread_chats(&self) -> [usize; 3] {
        let strangers: HashSet<&str> = self.extras.stranger_folder_ids.iter().map(String::as_str).collect();
        let mut out = [0; 3];
        for c in self.visible().filter(|c| c.unread > 0) {
            let stranger = strangers.contains(c.id.as_str());
            out[2] += usize::from(stranger);
            if self.is_archived(&c.id) {
                out[1] += 1;
            } else if !stranger {
                out[0] += 1;
            }
        }
        out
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

    fn poll_look(&self, id: &str, later: &[ChatMessage]) -> PollLook {
        let again = later.iter().any(|m| matches!(&m.kind, Kind::Poll(p) if p.poll_id == id));
        PollLook {
            newest: !again,
            failed: self.polls.failed.contains(id),
            pinned: self.polls.pins.get(id).is_some_and(|p| p.pinned),
        }
    }

    /// `day_of` maps a time in ms to its local day; injected so the rule is testable.
    pub fn rows(&self, conv_id: &str, day_of: impl Fn(i64) -> i64) -> Vec<MessageRow> {
        let Some(messages) = self.windows.get(conv_id) else { return Vec::new() };
        let is_group = self.conversation(conv_id).is_some_and(|c| c.is_group);
        let last_mine = messages.iter().rposition(|m| m.is_mine && is_bubble(m));
        // This runs at every news from the core, and asking for a local day is slow: once for each quarter of an hour
        // (no clock on earth starts its day in the middle of one).
        let quarter = |ms: i64| ms.div_euclid(900_000);
        let mut days: Vec<i64> = Vec::with_capacity(messages.len());
        for (i, m) in messages.iter().enumerate() {
            let same = i > 0 && quarter(messages[i - 1].date_ms) == quarter(m.date_ms);
            days.push(if same { days[i - 1] } else { day_of(m.date_ms) });
        }
        // Whether message `i` goes on from the one before it.
        let joins = |i: usize| {
            let (a, b) = (&messages[i - 1], &messages[i]);
            a.sender_id == b.sender_id
                && a.is_mine == b.is_mine
                && is_bubble(a)
                && is_bubble(b)
                && (b.date_ms - a.date_ms).abs() < 300_000
                && days[i - 1] == days[i]
        };
        messages
            .iter()
            .enumerate()
            .map(|(i, m)| MessageRow {
                message: m.clone(),
                new_day: i == 0 || days[i - 1] != days[i],
                first: i == 0 || !joins(i),
                last: i + 1 == messages.len() || !joins(i + 1),
                is_group,
                shows_status: Some(i) == last_mine,
                received: self.received.get(&m.id).cloned(),
                highlighted: self.highlighted.as_ref() == Some(&m.id),
                poll: match &m.kind {
                    Kind::Poll(poll) => self.polls.details.get(&poll.poll_id).cloned(),
                    _ => None,
                },
                poll_look: match &m.kind {
                    Kind::Poll(poll) => self.poll_look(&poll.poll_id, &messages[i + 1..]),
                    _ => PollLook::default(),
                },
                extra: RowExtra::default(),
            })
            .collect()
    }
}

/// Everything except what stands in the middle ("… đã thêm …", notices, greeting and reminder cards).
pub fn is_bubble(m: &ChatMessage) -> bool {
    !matches!(m.kind, Kind::System | Kind::Notice { .. } | Kind::Ecard(_))
}

/// What a chat shared of one kind, newest first: what the store gave and what the chat has loaded, whose copy counts
/// (a photo recalled a moment ago is still in the store's answer). While the store has `more`, loaded messages older
/// than its answer wait, or a month would look complete.
pub fn shared<'a>(
    kind: SharedMediaKind,
    stored: &'a [ChatMessage],
    more: bool,
    loaded: &'a [ChatMessage],
) -> Vec<&'a ChatMessage> {
    let known: HashSet<&str> = loaded.iter().map(|m| m.id.as_str()).collect();
    let since = stored.last().filter(|_| more).map_or(i64::MIN, |m| m.date_ms);
    let loaded = loaded.iter().filter(|m| m.status != Status::Failed && m.date_ms >= since);
    let mut out: Vec<&ChatMessage> = stored.iter().filter(|m| !known.contains(m.id.as_str())).chain(loaded).collect();
    out.retain(|m| kind.accepts(&m.kind));
    out.sort_by(|a, b| (b.date_ms, b.id.len(), &b.id).cmp(&(a.date_ms, a.id.len(), &a.id)));
    out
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
    fn shared_photos_join_the_store_and_the_chat() {
        let photo = |id: &str, at: i64| {
            let mut m = message("c", id, ("2", "An"), at, "");
            m.kind = Kind::Photo { url: None, width: 1, height: 1 };
            m
        };
        let ids = |more: bool, loaded: &[ChatMessage]| -> Vec<String> {
            let stored = [photo("9", 90), photo("7", 70), photo("5", 50)];
            shared(SharedMediaKind::Images, &stored, more, loaded).iter().map(|m| m.id.clone()).collect()
        };
        let mut failed = photo("95", 95);
        failed.status = Status::Failed;
        // "7" was recalled, "99" was just sent, "1" is older than what the store gave so far.
        let mut recalled = photo("7", 70);
        recalled.kind = Kind::Recalled;
        let loaded = [photo("1", 10), recalled, message("c", "8", ("2", "An"), 80, "chữ"), failed, photo("99", 99)];
        assert_eq!(ids(true, &loaded), ["99", "9", "5"]);
        assert_eq!(ids(false, &loaded), ["99", "9", "5", "1"]);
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
    fn mailboxes() {
        let chat = |id: &str, unread: i64| ConversationSummary {
            id: id.into(),
            is_group: false,
            name: format!("Bạn {id}"),
            avatar: None,
            pinned: id == "pin",
            members: 0,
            unread,
            preview: None,
        };
        let mut model = Model::default();
        model.conversations = ["pin", "a", "old", "lạ", "kín"].map(|id| chat(id, 1)).into();
        model.extras.stranger_folder_ids = vec!["pin".into(), "lạ".into()];
        model.flags.flags.insert("old".into(), olaz_core::conversations::FLAG_ARCHIVED);
        model.flags.hidden_ids.insert("kín".into());
        // Not known yet which chats are hidden: nothing is shown.
        assert!(model.listing(Mailbox::Unread, "").is_empty() && model.listing(Mailbox::Inbox, "ban").is_empty());
        model.flags.hidden_known = true;
        let ids = |mailbox, query| model.listing(mailbox, query).into_iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(ids(Mailbox::Inbox, ""), ["pin", "a"]);
        assert_eq!(ids(Mailbox::Other, ""), ["old"]);
        assert_eq!(ids(Mailbox::Strangers, ""), ["pin", "lạ"]);
        assert_eq!(ids(Mailbox::Unread, ""), ["pin", "a", "old", "lạ"]);
        assert_eq!(ids(Mailbox::Inbox, "BAN"), ["pin", "a", "old", "lạ"]);
        assert_eq!(model.unread_chats(), [1, 1, 2]);
        assert!(model.is_locked("kín"));
        model.ui.unlocked_id = Some("kín".into());
        assert!(!model.is_locked("kín") && model.listing(Mailbox::Inbox, "kin").is_empty());
    }

    #[test]
    fn search_ignores_marks_and_case() {
        assert!(fold("Nhóm Đặng Hạnh").contains(&fold(" dang HANH")));
    }
}
