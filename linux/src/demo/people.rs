//! Demo of `ui/people`.

use olaz_api::FriendSuggestionRow;
use olaz_core::conversations::{ConversationPreview, ConversationSummary};
use olaz_core::messages::{
    BlockedUserState, ContactSearchState, ContactSearchStatus, FoundUserEntry, FriendEntry, FriendRequestEntry,
    GroupEntry,
};
use olaz_core::suggestions::{FriendSuggestion, say_hi, suggestion_source_text};
use olaz_core::{Command, ContactProfileResult, FriendRequestPrepResult};

use crate::model::{Model, fold};

const MINUTE: i64 = 60_000;
/// Someone who wrote without being a friend.
const STRANGER: (&str, &str) = ("41", "Tiệm hoa Mùa Hạ");

pub fn friend(id: &str, name: &str) -> FriendEntry {
    let sort_key = fold(name);
    let letter = sort_key.chars().next().filter(char::is_ascii_alphabetic);
    FriendEntry {
        id: id.to_owned(),
        name: name.to_owned(),
        zalo_name: String::new(),
        avatar: None,
        last_active_ms: None,
        online: false,
        section: letter.map_or("#".to_owned(), |c| c.to_ascii_uppercase().to_string()),
        sort_key,
    }
}

fn request(id: &str, name: &str, message: &str, minutes_ago: i64) -> FriendRequestEntry {
    FriendRequestEntry {
        id: id.to_owned(),
        name: name.to_owned(),
        avatar: None,
        message: message.to_owned(),
        time_ms: Some(crate::now_ms() - minutes_ago * MINUTE),
    }
}

pub fn fill(model: &mut Model) {
    let now = crate::now_ms();
    model.flags.hidden_known = true;
    let friends = &mut model.contacts.friends;
    let known: Vec<(String, String)> = friends.drain(..).map(|f| (f.id, f.name)).collect();
    friends.extend(known.iter().map(|(id, name)| friend(id, name)));
    for (id, name) in [
        ("21", "Mẹ"),
        ("22", "Lê Hoàng Nam"),
        ("23", "Bùi Thảo Nguyên"),
        ("51", "Anh Thợ Điện"),
        ("52", "Cao Minh Châu"),
        ("53", "Dương Gia Hân"),
        ("54", "Đinh Công Thành"),
        ("55", "🌸 Hoa Nhỏ"),
        ("56", "Lâm Bảo Trân"),
        ("57", "Quách Ngọc Diệp"),
        ("58", "Tạ Đình Phong"),
        ("59", "Vũ Hải Yến"),
        ("60", "Người bạn ẩn"),
    ] {
        friends.push(friend(id, name));
    }
    for f in friends.iter_mut() {
        f.online = ["11", "21", "56"].contains(&f.id.as_str());
        f.last_active_ms = match f.id.as_str() {
            "12" => Some(now - 5 * MINUTE),
            "13" => Some(now - 3 * 60 * MINUTE),
            "22" => Some(now - 26 * 60 * MINUTE),
            _ => None,
        };
        let avatar = |name: &str| Some(format!("demo:wallpaper-{name}"));
        match f.id.as_str() {
            "11" => f.avatar = avatar("lotus"),
            "56" => f.avatar = avatar("silk"),
            "21" => f.zalo_name = "Nguyễn Thị Hạnh".to_owned(),
            _ => {}
        }
    }
    model.aliases.insert("21".to_owned(), "Mẹ".to_owned());
    for c in model.conversations.iter_mut().filter(|c| c.id == "11") {
        c.avatar = Some("demo:wallpaper-lotus".to_owned());
    }
    // A hidden friend stands nowhere.
    model.flags.hidden_ids.insert("60".to_owned());

    let groups = model.conversations.iter().filter(|c| c.is_group).map(|c| GroupEntry {
        id: c.id.clone(),
        name: c.name.clone(),
        avatar: None,
        members: c.members,
        sort_key: fold(&c.name),
    });
    model.contacts.groups = groups.collect();
    model.contacts.groups_loaded = true;

    model.contacts.received = vec![
        request("42", "Mai Quốc Việt", "Chào bạn, mình học cùng lớp 12A1 hồi trước, kết bạn nhé!", 40),
        request("43", "Trịnh Kim Ngân", "", 60 * 30),
    ];
    model.contacts.pending_request_count = 2;
    model.contacts.sent = vec![request("44", "Hồ Anh Khoa", "Xin chào, mình là Tài khoản thử.", 60 * 24 * 4)];
    let blocked = BlockedUserState { id: "45".to_owned(), name: "Bán hàng Online".to_owned(), avatar: None };
    model.contacts.blocked_users = Some(vec![blocked]);

    let messages = super::person_chat(
        STRANGER.0,
        STRANGER,
        &[(false, 75, "Chào anh chị, tiệm em mới khai trương ạ"), (false, 74, "Anh chị xem mẫu hoa bên em nhé 🌷")],
    );
    let last = &messages[messages.len() - 1];
    let preview = Some(ConversationPreview { text: last.text.clone(), date_ms: Some(last.date_ms), from_me: false });
    model.conversations.push(ConversationSummary {
        id: STRANGER.0.to_owned(),
        is_group: false,
        name: STRANGER.1.to_owned(),
        avatar: None,
        pinned: false,
        members: 0,
        unread: 2,
        preview,
    });
    model.windows.insert(STRANGER.0.to_owned(), messages);
    model.extras.stranger_ids.insert(STRANGER.0.to_owned());
    model.extras.stranger_folder_ids.push(STRANGER.0.to_owned());
    model.extras.stranger_box.chats += 1;
    model.extras.stranger_box.unread_chats += 1;
    model.extras.stranger_box.unread_messages += 2;
    model.extras.stranger_box.newest_id = Some(STRANGER.0.to_owned());
}

/// What the server would tell of a person: the short profile and a row of the long ones.
pub fn profile(model: &Model, id: &str) -> (ContactProfileResult, serde_json::Value) {
    let friend = model.contacts.friends.iter().find(|f| f.id == id);
    let found = suggestions().into_iter().find(|s| s.row.uid == id);
    let profile = ContactProfileResult {
        uid: id.to_owned(),
        name: found.map(|s| s.row.name).unwrap_or_default(),
        zalo_name: friend.map(|f| f.zalo_name.clone()).unwrap_or_default(),
        avatar: None,
        bio: String::new(),
        is_self: id == super::ME,
        is_friend: friend.is_some(),
        is_oa: false,
    };
    let row = match id {
        "11" => serde_json::json!({"phoneNumber": "0000 000 011", "sdob": "05/09/1995", "status": "Đi để trở về 🌿"}),
        "21" => serde_json::json!({"phoneNumber": "0000 000 021", "sdob": "12/02/1968"}),
        _ => serde_json::Value::Null,
    };
    (profile, row)
}

pub fn groups_of(model: &Model, id: &str) -> Vec<String> {
    let of = |c: &&ConversationSummary| {
        c.is_group && model.groups.member_cache.get(&c.id).is_some_and(|all| all.iter().any(|m| m.id == id))
    };
    model.conversations.iter().filter(of).map(|c| c.id.clone()).collect()
}

fn greeting() -> String {
    say_hi("Tài khoản thử", 0)
}

pub fn prepare(model: &Model, id: &str) -> FriendRequestPrepResult {
    let among = |list: &[FriendRequestEntry]| list.iter().any(|r| r.id == id);
    let state = match () {
        () if model.is_friend(id) => "friend",
        () if among(&model.contacts.sent) => "requested",
        () if among(&model.contacts.received) => "requesting",
        () => "ready",
    };
    FriendRequestPrepResult { state: state.to_owned(), default_message: greeting(), max_message: 150 }
}

pub fn suggestions() -> Vec<FriendSuggestion> {
    let one = |uid: &str, name: &str, source: i64, groups: &[&str]| FriendSuggestion {
        row: FriendSuggestionRow {
            uid: uid.to_owned(),
            name: name.to_owned(),
            zalo_name: name.to_owned(),
            avatar: String::new(),
            source,
            recomm_src: source,
            recomm_type: 1,
        },
        group_ids: groups.iter().map(|&g| g.to_owned()).collect(),
        source_text: suggestion_source_text(source).to_owned(),
        default_message: greeting(),
    };
    vec![
        one("46", "Phan Nhật Minh", 90, &["100", "300"]),
        one("47", "Tô Thuỳ Dương", 41, &[]),
        one("48", "Lý Gia Huy", 90, &[]),
    ]
}

pub fn my_profile(model: &Model) -> (String, i64, String) {
    let name = model.session.profile.as_ref().map(|p| p.display_name.clone());
    (name.unwrap_or_default(), 1, "1996-04-30".to_owned())
}

/// Does what the core would do. Gives back a command that is not of this part.
pub fn act(model: &mut Model, command: Command) -> Option<Command> {
    let contacts = &mut model.contacts;
    match command {
        Command::RefreshContacts | Command::PerformContactsSync | Command::LoadBlockedUsers => {}
        Command::AcceptFriendRequest { uid } => {
            if let Some(at) = contacts.received.iter().position(|r| r.id == uid) {
                let person = contacts.received.remove(at);
                contacts.friends.push(friend(&person.id, &person.name));
            }
            model.extras.stranger_ids.remove(&uid);
            model.extras.stranger_folder_ids.retain(|id| *id != uid);
        }
        Command::DeclineFriendRequest { uid } => contacts.received.retain(|r| r.id != uid),
        Command::CancelFriendRequest { uid } => contacts.sent.retain(|r| r.id != uid),
        Command::SendFriendRequest { uid, message } => {
            let found = contacts.search.user.as_ref().filter(|u| u.id == uid).map(|u| u.name.clone());
            let chat = model.conversations.iter().find(|c| c.id == uid).map(|c| c.name.clone());
            let suggested = || suggestions().into_iter().find(|s| s.row.uid == uid).map(|s| s.row.name);
            let name = found.or(chat).or_else(suggested).unwrap_or_else(|| "Người dùng Zalo".to_owned());
            contacts.sent.push(request(&uid, &name, &message, 0));
        }
        // Any number finds someone; one that starts with 0000 does not.
        Command::FindFriendByPhone { phone } => {
            contacts.search = if phone.starts_with("0000") {
                let error = Some("Số điện thoại chưa đăng ký tài khoản hoặc không cho phép tìm kiếm.".to_owned());
                ContactSearchState { status: ContactSearchStatus::Error, error, user: None }
            } else {
                let user = FoundUserEntry {
                    id: "49".to_owned(),
                    name: "Kiều Thanh Trúc".to_owned(),
                    zalo_name: String::new(),
                    avatar: Some("demo:wallpaper-mist".to_owned()),
                    bio: "Yêu cà phê và những chuyến đi".to_owned(),
                    is_friend: false,
                    is_self: false,
                    requested: contacts.sent.iter().any(|r| r.id == "49"),
                    requesting: false,
                    default_message: greeting(),
                    max_message: 150,
                };
                ContactSearchState { status: ContactSearchStatus::Found, error: None, user: Some(user) }
            };
        }
        Command::ResetFriendSearch => contacts.search = ContactSearchState::default(),
        Command::RemoveFriend { uid } => contacts.friends.retain(|f| f.id != uid),
        Command::SaveAlias { uid, name } => {
            let name = name.trim().to_owned();
            for f in contacts.friends.iter_mut().filter(|f| f.id == uid) {
                if f.zalo_name.is_empty() {
                    f.zalo_name.clone_from(&f.name);
                }
                let shown = if name.is_empty() { f.zalo_name.clone() } else { name.clone() };
                let new = friend(&uid, &shown);
                (f.name, f.section, f.sort_key) = (new.name, new.section, new.sort_key);
                for c in model.conversations.iter_mut().filter(|c| c.id == uid) {
                    c.name.clone_from(&f.name);
                }
            }
            model.aliases.insert(uid, name);
        }
        command => return Some(command),
    }
    model.contacts.pending_request_count = model.contacts.received.len();
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_accepted_and_the_friend_renamed() {
        let mut model = super::super::model(0);
        assert!(act(&mut model, Command::AcceptFriendRequest { uid: "42".to_owned() }).is_none());
        assert_eq!(model.contacts.pending_request_count, 1);
        assert!(model.is_friend("42") && model.can_name("42"));
        act(&mut model, Command::SaveAlias { uid: "42".to_owned(), name: "Việt lớp A1".to_owned() });
        assert_eq!(model.alias("42"), Some("Việt lớp A1"));
        act(&mut model, Command::SaveAlias { uid: "42".to_owned(), name: String::new() });
        assert_eq!(model.alias("42"), None);
        assert_eq!(model.contacts.friends.last().map(|f| f.name.as_str()), Some("Mai Quốc Việt"));
    }
}
