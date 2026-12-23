//! Demo of `ui/groups`.

use olaz_api::{GroupInvitation, GroupLink, GroupPendingMember};
use olaz_core::Command;
use olaz_core::composer::{REMINDER_TITLE_MAX_BYTES, REMINDER_TITLE_MAX_CHARS, ReminderComposeInfo};
use olaz_core::conversations::{ConversationPreview, ConversationSummary, message_preview_label};
use olaz_core::messages::GroupEntry;
use olaz_core::notify::{
    GroupInviteMember, GroupInvitePreviewResult, ReminderResponderPerson, ReminderRespondersData, ReminderSnapshotData,
};
use olaz_core::polls::{PollDetail, PollOption, PollPinState, PollVoterGroup, PollVoterUser, PollVoters};
use olaz_wire::{Kind, PollInfo};
use serde_json::{Value, json};

use super::{HUY, LAN, MAI, ME, ME_NAME, TEAM, message, person};
use crate::model::Model;

const POLL: &str = "9001";
const OLD_POLL: &str = "9002";
const DAY: i64 = 86_400_000;

pub fn fill(model: &mut Model) {
    let now = crate::now_ms();
    for (at, (id, question)) in [(OLD_POLL, "Ăn trưa ở đâu?"), (POLL, "Khởi hành lúc mấy giờ?")].into_iter().enumerate()
    {
        let mut m = message(TEAM, &format!("poll{id}"), LAN, now - 50 * 60_000 + i64::try_from(at).unwrap_or(0), "");
        m.kind = poll_kind(id, question, "Nguyễn Ngọc Lan tạo bình chọn");
        let list = model.windows.entry(TEAM.to_owned()).or_default();
        // Before the last messages, so the demo still opens on the plain chat.
        let place = list.iter().position(|x| x.date_ms > m.date_ms).unwrap_or(list.len());
        list.insert(place, m);
    }
    let option = |id: &str, content: &str, votes: i64, voted: bool| PollOption {
        id: id.to_owned(),
        content: content.to_owned(),
        votes,
        voted,
    };
    let poll = PollDetail {
        id: POLL.to_owned(),
        group_id: TEAM.to_owned(),
        question: "Khởi hành lúc mấy giờ?".to_owned(),
        creator: LAN.0.to_owned(),
        creator_name: LAN.1.to_owned(),
        created_ms: Some(now - DAY),
        expires_ms: Some(now + 2 * DAY),
        closed: false,
        joined: true,
        multi: true,
        allow_add: true,
        anonymous: false,
        hide_preview: false,
        voter_count: 4,
        can_close: true,
        options: vec![
            option("1", "6 giờ sáng thứ Bảy", 3, true),
            option("2", "7 giờ sáng thứ Bảy, ăn sáng xong rồi đi cho thong thả", 2, false),
            option("3", "Chiều thứ Sáu", 0, false),
            option("4", "Tùy mọi người", 1, false),
        ],
    };
    let old = PollDetail {
        id: OLD_POLL.to_owned(),
        question: "Ăn trưa ở đâu?".to_owned(),
        expires_ms: None,
        closed: true,
        multi: false,
        anonymous: true,
        voter_count: 5,
        options: vec![option("1", "Bản Rõm", 4, true), option("2", "Trên đỉnh", 1, false)],
        ..poll.clone()
    };
    for poll in [poll, old] {
        model.polls.pins.insert(poll.id.clone(), PollPinState { ready: true, can_pin: true, pinned: false, limit: 5 });
        model.polls.details.insert(poll.id.clone(), poll);
    }
    for group in model.conversations.iter().filter(|c| c.is_group) {
        model.contacts.groups.push(GroupEntry {
            id: group.id.clone(),
            name: group.name.clone(),
            avatar: None,
            members: group.members,
            sort_key: String::new(),
        });
    }
    model.contacts.groups_loaded = true;
    edit(model, TEAM, |d| {
        d["setting"] = json!({"blockName": 0, "joinAppr": 1, "lockSendMsg": 0, "enableMsgHistory": 1})
    });
    for friend in &mut model.contacts.friends {
        friend.sort_key.clone_from(&friend.name);
        // The first letter without its marks, as the core does.
        friend.section = crate::model::fold(&friend.name)
            .chars()
            .next()
            .map_or_else(|| "#".into(), |c| c.to_uppercase().to_string());
    }
}

fn poll_kind(id: &str, question: &str, header: &str) -> Kind {
    Kind::Poll(PollInfo {
        question: question.to_owned(),
        header: header.to_owned(),
        anonymous: false,
        poll_id: id.to_owned(),
        conversation_id: TEAM.to_owned(),
    })
}

/// Changes what the server told about a group.
fn edit(model: &mut Model, group: &str, change: impl FnOnce(&mut Value)) {
    let key = group.trim_start_matches('g').to_owned();
    let old = model.groups.details_json.get(&key).and_then(|d| serde_json::from_str(d).ok());
    let mut details = old.unwrap_or_else(|| json!({"creatorId": ME}));
    change(&mut details);
    model.groups.details_json.insert(key, details.to_string());
}

/// Adds a message of mine at the end of a chat.
fn say(model: &mut Model, conv_id: &str, text: &str, kind: Option<Kind>) {
    let now = crate::now_ms();
    let list = model.windows.entry(conv_id.to_owned()).or_default();
    let mut m = message(conv_id, &format!("{conv_id}m{}{now}", list.len()), ME_NAME, now, text);
    if let Some(kind) = kind {
        m.kind = kind;
    }
    let preview = ConversationPreview { text: message_preview_label(&m), date_ms: Some(now), from_me: true };
    list.push(m);
    model.conversations.iter_mut().filter(|c| c.id == conv_id).for_each(|c| c.preview = Some(preview.clone()));
}

fn system(model: &mut Model, conv_id: &str, text: &str) {
    say(model, conv_id, text, Some(Kind::System));
}

fn add_group(model: &mut Model, id: &str, name: &str, members: i64) {
    let chat = ConversationSummary {
        id: id.to_owned(),
        is_group: true,
        name: name.to_owned(),
        avatar: None,
        pinned: false,
        members,
        unread: 0,
        preview: None,
    };
    let at = model.conversations.iter().take_while(|c| c.pinned).count();
    model.conversations.insert(at, chat);
    let (id, name, sort_key) = (id.to_owned(), name.to_owned(), String::new());
    model.contacts.groups.push(GroupEntry { id, name, avatar: None, members, sort_key });
}

/// Does what the core would do. Gives back a command that is not of this part.
pub fn act(model: &mut Model, command: Command) -> Option<Command> {
    match command {
        Command::CreateGroup { name, members, community, .. } => {
            let chosen: Vec<_> = model.contacts.friends.iter().filter(|f| members.contains(&f.id)).cloned().collect();
            let names: Vec<&str> = chosen.iter().map(|f| f.name.as_str()).collect();
            let name = if name.is_empty() { names.join(", ") } else { name };
            let id = format!("g8{}", crate::now_ms());
            add_group(model, &id, &name, i64::try_from(chosen.len() + 1).unwrap_or(0));
            edit(model, &id, |d| d["type"] = json!(if community { 2 } else { 1 }));
            let people = chosen.iter().map(|f| person(&f.id, &f.name));
            let people = std::iter::once(person(ME, ME_NAME.1)).chain(people).collect();
            model.groups.member_cache.insert(id.clone(), people);
            system(model, &id, "Bạn đã tạo nhóm");
            model.groups.navigation_request = Some(id);
        }
        Command::JoinGroup { .. } => {
            if model.conversation("g900").is_none() {
                add_group(model, "g900", "Câu lạc bộ chạy bộ", 58);
            }
            system(model, "g900", "Bạn đã tham gia nhóm bằng link");
        }
        Command::SendText { conv_id, text, .. } => say(model, &conv_id, &text, None),
        Command::SetGroupAdmin { group_id, uid, admin, .. } => edit(model, &group_id, |d| {
            let mut all: Vec<String> = serde_json::from_value(d["adminIds"].clone()).unwrap_or_default();
            all.retain(|a| *a != uid);
            if admin {
                all.push(uid);
            }
            d["adminIds"] = json!(all);
        }),
        Command::ChangeGroupOwner { group_id, uid, .. } => edit(model, &group_id, |d| d["creatorId"] = json!(uid)),
        Command::SetGroupSetting { group_id, key, on, .. } => {
            edit(model, &group_id, |d| d["setting"][key] = json!(i64::from(on)));
        }
        Command::UpgradeGroupToCommunity { group_id, .. } => edit(model, &group_id, |d| d["type"] = json!(2)),
        Command::ReviewGroupPending { .. } | Command::UnblockGroupMember { .. } | Command::RespondReminder { .. } => {
            if let Command::RespondReminder { accept, .. } = command {
                model.aliases.insert("demo-reminder".to_owned(), if accept { "accept" } else { "reject" }.to_owned());
            }
        }
        Command::VotePoll { id, draft, .. } => {
            let poll = model.polls.details.get_mut(&id)?;
            let was = poll.joined;
            *poll = draft.applied(poll);
            for new in draft.added.iter().filter(|a| !a.text.trim().is_empty()) {
                poll.options.push(PollOption {
                    id: (poll.options.len() + 1).to_string(),
                    content: new.text.trim().to_owned(),
                    votes: i64::from(new.voted),
                    voted: new.voted,
                });
            }
            poll.joined = poll.options.iter().any(|o| o.voted);
            poll.voter_count += i64::from(poll.joined) - i64::from(was);
            let question = poll.question.clone();
            say(model, TEAM, "", Some(poll_kind(&id, &question, "Bạn đã bình chọn")));
        }
        Command::LockPoll { id, .. } => {
            let poll = model.polls.details.get_mut(&id)?;
            poll.closed = true;
            let question = poll.question.clone();
            say(model, TEAM, "", Some(poll_kind(&id, &question, "Bạn đã khóa bình chọn")));
        }
        Command::SharePoll { id, .. } => {
            let question = model.polls.details.get(&id).map(|p| p.question.clone()).unwrap_or_default();
            say(model, TEAM, "", Some(poll_kind(&id, &question, "Bạn đã gửi bình chọn vào nhóm")));
        }
        Command::PinPoll { id, .. } => model.polls.pins.entry(id).or_default().pinned = true,
        Command::UnpinPoll { id, .. } => model.polls.pins.entry(id).or_default().pinned = false,
        Command::CreatePoll { conv_id, draft, .. } => {
            let id = crate::now_ms().to_string();
            let options = draft.filled_options().into_iter().enumerate();
            let options =
                options.map(|(at, content)| PollOption { id: at.to_string(), content, votes: 0, voted: false });
            let poll = PollDetail {
                id: id.clone(),
                group_id: conv_id.clone(),
                question: draft.trimmed_question().to_owned(),
                creator: ME.to_owned(),
                creator_name: ME_NAME.1.to_owned(),
                created_ms: Some(crate::now_ms()),
                expires_ms: draft.has_deadline.then_some(draft.deadline_ms),
                closed: false,
                joined: false,
                multi: draft.multi,
                allow_add: draft.effective_allow_add(),
                anonymous: draft.anonymous,
                hide_preview: draft.hide_preview,
                voter_count: 0,
                can_close: true,
                options: options.collect(),
            };
            say(model, &conv_id, "", Some(poll_kind(&id, &poll.question, "Bạn đã tạo bình chọn")));
            let pin = PollPinState { ready: true, can_pin: true, pinned: draft.pin, limit: 5 };
            model.polls.pins.insert(id.clone(), pin);
            model.polls.details.insert(id, poll);
        }
        Command::CreateReminder { conv_id, title, .. } => {
            system(model, &conv_id, &format!("Bạn đã tạo nhắc hẹn: {title}"));
        }
        command => return Some(command),
    }
    None
}

pub fn note(model: &mut Model, conv_id: &str, text: &str) {
    system(model, conv_id, &format!("Bạn đã tạo ghi chú: {text}"));
}

pub fn invitations() -> Vec<GroupInvitation> {
    let now = crate::now_ms();
    [
        ("901", "Lớp yoga buổi sáng", 24, LAN, 5 * DAY, false),
        ("902", "Hội mê cây cảnh Hà Nội", 312, HUY, 7 * 3_600_000, false),
        ("903", "Dự án vườn trường", 9, MAI, 2 * DAY, true),
    ]
    .map(|(id, name, total_member, who, left, pending_review)| GroupInvitation {
        group_id: id.to_owned(),
        name: name.to_owned(),
        avatar: String::new(),
        total_member,
        inviter_id: who.0.to_owned(),
        inviter_name: who.1.to_owned(),
        inviter_avatar: String::new(),
        expired_ts: now + left,
        pending_review,
    })
    .into()
}

pub fn invite_preview() -> GroupInvitePreviewResult {
    let member = |(id, name): (&str, &str), admin| GroupInviteMember {
        id: id.to_owned(),
        name: name.to_owned(),
        avatar: None,
        admin,
    };
    GroupInvitePreviewResult {
        state: "preview".to_owned(),
        group_id: "g900".to_owned(),
        name: "Câu lạc bộ chạy bộ".to_owned(),
        avatar: Some("demo:wallpaper-lotus".to_owned()),
        total_member: 57,
        desc: "Chạy cùng nhau mỗi sáng Chủ Nhật quanh hồ.".to_owned(),
        community: false,
        creator_name: HUY.1.to_owned(),
        members: vec![member(HUY, true), member(LAN, false), member(MAI, false)],
        text: String::new(),
    }
}

pub fn link(command: &Command) -> GroupLink {
    let (link, enabled) = match command {
        Command::SetGroupLink { renew: false, .. } => ("", false),
        Command::SetGroupLink { .. } => ("https://zalo.me/g/olazdemo02", true),
        _ => ("https://zalo.me/g/olazdemo01", true),
    };
    GroupLink { link: link.to_owned(), enabled }
}

fn people(list: &[(&str, &str)]) -> Vec<GroupPendingMember> {
    list.iter().map(|(id, name)| GroupPendingMember { id: (*id).into(), name: (*name).into(), avatar: None }).collect()
}

pub fn waiting() -> Vec<GroupPendingMember> {
    people(&[("41", "Tạ Minh Đức"), ("42", "Cao Thùy Dung")])
}

pub fn blocked() -> Vec<GroupPendingMember> {
    people(&[("43", "Đinh Văn Phúc")])
}

pub fn voters(model: &Model, id: &str) -> PollVoters {
    let Some(poll) = model.polls.details.get(id) else { return PollVoters { restricted: false, groups: Vec::new() } };
    let user = |(uid, name): (&str, &str)| PollVoterUser {
        uid: uid.to_owned(),
        name: name.to_owned(),
        avatar: None,
        is_me: uid == ME,
    };
    let groups = poll.options.iter().filter(|o| o.votes > 0).map(|o| {
        let others = usize::try_from(o.votes - i64::from(o.voted)).unwrap_or(0);
        let me = o.voted.then(|| user(ME_NAME));
        let users = me.into_iter().chain([LAN, HUY, MAI].into_iter().take(others).map(user)).collect();
        PollVoterGroup { id: o.id.clone(), content: o.content.clone(), votes: o.votes, users }
    });
    PollVoters { restricted: poll.anonymous, groups: groups.collect() }
}

pub fn reminder_info(conv_id: &str) -> ReminderComposeInfo {
    let is_group = conv_id.starts_with('g');
    ReminderComposeInfo {
        allowed: true,
        hidden: false,
        text: String::new(),
        is_group,
        can_pin: is_group,
        pin_toggle: is_group,
        title_max_chars: REMINDER_TITLE_MAX_CHARS,
        title_max_bytes: REMINDER_TITLE_MAX_BYTES,
    }
}

pub fn reminder(model: &Model, id: &str) -> ReminderSnapshotData {
    let mine = model.aliases.get("demo-reminder").cloned().unwrap_or_default();
    ReminderSnapshotData {
        variant: "invite".to_owned(),
        id: id.to_owned(),
        title: "Tập trung ở hồ Gươm, mang theo áo mưa".to_owned(),
        start_ms: Some(crate::now_ms() + 2 * DAY),
        repeat_label: String::new(),
        creator_name: LAN.1.to_owned(),
        only_me: false,
        is_group: true,
        accepted_count: 2 + i64::from(mine == "accept"),
        rejected_count: 1 + i64::from(mine == "reject"),
        mine,
        can_rsvp: true,
        can_view: true,
        deleted: false,
        sig: String::new(),
    }
}

pub fn responders(model: &Model, id: &str) -> ReminderRespondersData {
    let now = reminder(model, id);
    let one = |(uid, name): (&str, &str)| ReminderResponderPerson {
        uid: uid.to_owned(),
        name: name.to_owned(),
        avatar: None,
        is_me: uid == ME,
    };
    let me = |answer: &str| (now.mine == answer).then(|| one(ME_NAME));
    ReminderRespondersData {
        accept: me("accept").into_iter().chain([one(LAN), one(HUY)]).collect(),
        reject: me("reject").into_iter().chain([one(MAI)]).collect(),
        accept_total: now.accepted_count,
        reject_total: now.rejected_count,
        accept_more: 0,
        reject_more: 0,
    }
}
