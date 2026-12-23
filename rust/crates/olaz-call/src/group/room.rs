//! What a group call is: who is in it, where its media goes, and the signals that say so.
//!
//! Members have a long account id, by which they are invited, and a 32-bit id inside calls, by
//! which everything else names them. The server says which belongs to which.
//!
//! Ported from zalux-r `zalo-app/src/group_call.rs` (GPL-3.0-only, see NOTICE.md).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::event::{CallEvent, embedded, find, media_key, number, short_id, text};
use crate::packet::parse_addr;

/// Members the server is asked to allow when it did not name a number.
const MAX_USERS: u64 = 10;
/// Pictures still on their way after a member switched its camera off.
const CAMERA_OFF_TAIL: Duration = Duration::from_millis(1500);

/// Somebody to invite: account id, name and picture as the app knows them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Person {
    pub user_id: String,
    pub name: String,
    pub avatar: String,
}

/// A group to call and whom of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Group {
    /// The conversation's id, without the `g` in front.
    pub group_id: String,
    pub name: String,
    pub avatar: String,
    pub people: Vec<Person>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberState {
    /// Its phone rings.
    Invited,
    Joined,
    Left,
    /// Never came.
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMember {
    /// The id inside this call, as in `CallHost::member_frame`. 0 until the server named it.
    pub id: u32,
    /// Account id, empty when the server did not say.
    pub user_id: String,
    pub name: String,
    pub avatar: String,
    pub state: MemberState,
    pub muted: bool,
    pub camera: bool,
    /// Started the call. When this one leaves, it is over.
    pub host: bool,
    /// This account.
    pub own: bool,
}

#[derive(Debug)]
struct Member {
    shown: GroupMember,
    /// `timeJoinCall` as the server wrote it.
    joined_at: Option<u64>,
    camera_off: Option<Instant>,
}

/// One media server, with its addresses as the server wrote them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub rtp: SocketAddr,
    pub rtcp: Option<SocketAddr>,
    names: Map<String, Value>,
}

/// What an event changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Nothing,
    Members,
    Ringing,
    Answered(u32),
    Over,
}

pub struct Room {
    call_id: u32,
    group_id: String,
    group_short: u32,
    pub name: String,
    pub avatar: String,
    pub host: u32,
    pub own: u32,
    pub video: bool,
    call_type: u64,
    max_users: u64,
    /// Between two pings.
    pub interval: Duration,
    pub servers: Vec<Server>,
    pub session: String,
    pub key: Option<String>,
    accounts: BTreeMap<u32, String>,
    members: Vec<Member>,
}

/// Compact JSON with sorted names and a line end, as Zalo's own client writes it. The server
/// refuses (114) or never rings with anything else.
fn canonical(value: &Value) -> String {
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::Object(map) => {
                let sorted: BTreeMap<_, _> = map.iter().collect();
                out.push('{');
                for (i, (name, v)) in sorted.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::from(name.as_str()).to_string());
                    out.push(':');
                    write(v, out);
                }
                out.push('}');
            }
            Value::Array(items) => {
                out.push('[');
                for (i, v) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(v, out);
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out.push('\n');
    out
}

fn object(value: &Value) -> Option<Map<String, Value>> {
    match value {
        Value::Object(map) => Some(map.clone()),
        Value::String(s) => object(&embedded(s)?),
        _ => None,
    }
}

fn list(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::Array(items) => Some(items.clone()),
        Value::String(s) => list(&embedded(s)?),
        _ => None,
    }
}

/// An error anywhere in a reply. `status` is one too, except in an invitation's reply.
pub fn refusal(reply: &Value) -> Option<i64> {
    find(
        reply,
        &["error_code", "errorCode", "error", "status"],
        &|v| olaz_json::int64(Some(v)).filter(|code| *code != 0),
    )
}

fn server(value: &Value) -> Option<Server> {
    let map = object(value)?;
    let pick = |names: &[&str]| {
        let found = names.iter().find_map(|n| map.get(*n).and_then(text));
        found.unwrap_or_default()
    };
    let rtp = pick(&["rtpaddr", "rtpAddr", "rtpAddress"]);
    let rtcp = pick(&["rtcpaddr", "rtcpAddr", "rtcpAddress"]);
    let names = json!({
        "rtpAddress": rtp, "rtcpAddress": rtcp,
        "rtpAddressIPv6": pick(&["rtpaddrIPv6", "rtpAddrIPv6", "rtpIPv6"]),
        "rtcpAddressIPv6": pick(&["rtcpaddrIPv6", "rtcpAddrIPv6", "rtcpIPv6"]),
    });
    Some(Server {
        rtp: parse_addr(&rtp).filter(SocketAddr::is_ipv4)?,
        rtcp: parse_addr(&rtcp).filter(SocketAddr::is_ipv4),
        names: object(&names)?,
    })
}

impl Room {
    fn new(call_id: u32) -> Self {
        Self {
            call_id,
            group_id: String::new(),
            group_short: 0,
            name: String::new(),
            avatar: String::new(),
            host: 0,
            own: 0,
            video: false,
            call_type: 0,
            max_users: MAX_USERS,
            interval: Duration::from_secs(10),
            servers: Vec::new(),
            session: String::new(),
            key: None,
            accounts: BTreeMap::new(),
            members: Vec::new(),
        }
    }

    /// A call of ours.
    pub fn start(call_id: u32, group: Group, video: bool) -> Self {
        let mut room = Self {
            group_id: group.group_id,
            name: group.name,
            avatar: group.avatar,
            video,
            call_type: u64::from(video),
            ..Self::new(call_id)
        };
        room.invite(&group.people);
        room
    }

    /// A call from its `group_request`.
    pub fn from_request(event: &CallEvent) -> Self {
        let data = event.data();
        let read = |names: &[&str]| find(data, names, &text).unwrap_or_default();
        let call_type = find(data, &["callType"], &number).unwrap_or(1);
        let mut room = Self {
            group_id: olaz_json::string(data.get("groupNoiseId")),
            name: read(&["groupName", "Dname"]),
            avatar: read(&["groupAvatar"]),
            own: find(data, &["receiverId"], &short_id).unwrap_or_default(),
            // 3 and 6 are the video types of 1-1 calls, seen here too; 0 and 5 are voice.
            video: matches!(call_type, 1 | 3 | 6),
            call_type,
            ..Self::new(event.call_id)
        };
        room.read(data);
        room
    }

    /// How updates name the call's other side.
    pub fn peer_id(&self) -> String {
        format!("g{}", self.group_id)
    }

    /// Takes in what a request, a reply or an event tells about the call.
    pub fn read(&mut self, data: &Value) {
        if let Some(host) = find(data, &["hostCall"], &short_id) {
            self.host = host;
        }
        if let Some(id) = find(data, &["groupId"], &short_id) {
            self.group_short = id;
        }
        if let Some(max) = find(data, &["maxUsers"], &number).filter(|n| *n > 0) {
            self.max_users = max;
        }
        if let Some(n) = find(data, &["interval"], &number).filter(|n| *n > 0) {
            // Seconds, or milliseconds.
            let seconds = if n >= 1000 { n / 1000 } else { n };
            self.interval = Duration::from_secs(seconds.clamp(3, 30));
        }
        if let Some(servers) = find(data, &["servers"], &list) {
            for server in servers.iter().filter_map(server) {
                if !self.servers.iter().any(|s| s.rtp == server.rtp) {
                    self.servers.push(server);
                }
            }
        }
        if let Some(session) = find(data, &["session", "sessId"], &text)
            && session.len() > self.session.len()
        {
            self.session = session;
        }
        self.key = find(data, &["srtpKey", "srtp_key"], &media_key).or(self.key.take());
        self.read_accounts(data);
        for info in find(data, &["partnerInfo"], &list).unwrap_or_default() {
            self.merge(&info);
        }
        self.settle();
    }

    /// Which account is which member: a map, or two lists in the same order.
    fn read_accounts(&mut self, data: &Value) {
        let map = find(data, &["mapNoiseId", "noise"], &object);
        let lists = || {
            let long = find(data, &["noise"], &list)?;
            let short = find(data, &["toId"], &list)?;
            (long.len() == short.len()).then(|| long.into_iter().zip(short))
        };
        let pairs: Vec<(String, Value)> = match map {
            Some(map) => map.into_iter().collect(),
            None => lists()
                .into_iter()
                .flatten()
                .map(|(long, short)| (olaz_json::string(Some(&long)), short))
                .collect(),
        };
        for (long, short) in pairs {
            // -1 stands for an account that cannot be called.
            if let Some(short) = short_id(&short).filter(|_| !long.is_empty()) {
                self.accounts.insert(short, long);
            }
        }
    }

    /// Joins what we know by account id with what the server knows by short id.
    fn settle(&mut self) {
        for (short, long) in &self.accounts {
            let known = self.members.iter().position(|m| m.shown.id == *short);
            let invited = self
                .members
                .iter()
                .position(|m| m.shown.id == 0 && m.shown.user_id == *long);
            match (known, invited) {
                (Some(known), Some(invited)) => {
                    let person = self.members[invited].shown.clone();
                    let member = &mut self.members[known].shown;
                    member.user_id = person.user_id;
                    // The app's names are the ones the user gave.
                    member.name = person.name;
                    member.avatar = person.avatar;
                    self.members.remove(invited);
                }
                (Some(known), None) => self.members[known].shown.user_id.clone_from(long),
                (None, Some(invited)) => self.members[invited].shown.id = *short,
                (None, None) => {}
            }
        }
    }

    /// The member with this id, new if it was not known.
    fn member(&mut self, id: u32) -> &mut Member {
        let at = self.members.iter().position(|m| m.shown.id == id);
        let at = at.unwrap_or_else(|| {
            self.members.push(Member {
                shown: GroupMember {
                    id,
                    user_id: self.accounts.get(&id).cloned().unwrap_or_default(),
                    name: String::new(),
                    avatar: String::new(),
                    state: MemberState::Invited,
                    muted: false,
                    camera: false,
                    host: false,
                    own: false,
                },
                joined_at: None,
                camera_off: None,
            });
            self.members.len() - 1
        });
        &mut self.members[at]
    }

    /// One entry of `partnerInfo`, or a `group_broadcast`.
    fn merge(&mut self, info: &Value) {
        let Some(id) = info.get("userId").and_then(short_id) else {
            return;
        };
        let own = id == self.own;
        let member = self.member(id);
        for (slot, name) in [
            (&mut member.shown.name, "name"),
            (&mut member.shown.avatar, "avatar"),
        ] {
            if slot.is_empty() {
                *slot = info.get(name).and_then(text).unwrap_or_default();
            }
        }
        let field = |names: [&str; 2]| names.iter().find_map(|n| number(info.get(*n)?));
        if let Some(at) = field(["timeJoinCall"; 2]).filter(|at| *at > 0) {
            member.joined_at = Some(at);
        }
        if own {
            // We know better, see `set_own`.
            return;
        }
        match field(["callState"; 2]) {
            Some(0) => member.shown.state = MemberState::Left,
            Some(1) => member.shown.state = MemberState::Invited,
            Some(2 | 3) => member.shown.state = MemberState::Joined,
            Some(4) => member.shown.state = MemberState::Absent,
            _ => {}
        }
        if let Some(audio) = field(["audioState", "audiostate"]) {
            member.shown.muted = audio == 1;
        }
        // The wrong way round: 0 is on.
        if let Some(video) = field(["videoState", "videostate"]) {
            if member.shown.camera && video != 0 {
                member.camera_off = Some(Instant::now());
            }
            member.shown.camera = video == 0;
        }
    }

    pub fn invite(&mut self, people: &[Person]) {
        for person in people {
            let known = self
                .members
                .iter_mut()
                .find(|m| m.shown.user_id == person.user_id);
            if let Some(member) = known {
                if matches!(member.shown.state, MemberState::Left | MemberState::Absent) {
                    member.shown.state = MemberState::Invited;
                }
                continue;
            }
            self.members.push(Member {
                shown: GroupMember {
                    id: 0,
                    user_id: person.user_id.clone(),
                    name: person.name.clone(),
                    avatar: person.avatar.clone(),
                    state: MemberState::Invited,
                    muted: false,
                    camera: false,
                    host: false,
                    own: false,
                },
                joined_at: None,
                camera_off: None,
            });
        }
    }

    /// The server would not call this account.
    pub fn not_added(&mut self, user_id: &str) {
        let member = self.members.iter_mut().map(|m| &mut m.shown);
        for m in member.filter(|m| m.user_id == user_id && m.state == MemberState::Invited) {
            m.state = MemberState::Absent;
        }
    }

    pub fn set_own(&mut self, state: MemberState, muted: bool, camera: bool) {
        let own = self.own;
        let member = self.member(own);
        member.shown.state = state;
        (member.shown.muted, member.shown.camera) = (muted, camera);
    }

    /// Pictures of these members arrive. A client may never say that its camera is on.
    pub fn note_pictures(&mut self, from: &[u32]) -> bool {
        let mut changed = false;
        for m in &mut self.members {
            let tail = m
                .camera_off
                .is_some_and(|at| at.elapsed() < CAMERA_OFF_TAIL);
            if from.contains(&m.shown.id) && !m.shown.camera && !tail {
                m.shown.camera = true;
                m.shown.state = MemberState::Joined;
                changed = true;
            }
        }
        changed
    }

    pub fn apply(&mut self, event: &CallEvent) -> Change {
        let data = event.data();
        let from = find(data, &["fromId", "userId"], &short_id);
        let before = self.members();
        // Another device of this account answers or refuses: the server tells the ones that still
        // ring with a `group_end_call`, not with a `group_answer`. In a call it is no news.
        let own = ["fromId", "userId"]
            .iter()
            .any(|name| find(data, &[*name], &short_id).is_some_and(|id| id == self.own));
        let joined = || find(data, &["callState"], &number) == Some(3);
        match event.act.as_str() {
            "group_end_call" | "group_endcall" if own => return Change::Answered(self.own),
            "group_broadcast" if own && joined() => return Change::Answered(self.own),
            "group_cancel" | "group_finish" | "group_end" => return Change::Over,
            "group_end_call" | "group_endcall" => match from {
                Some(from) if from != self.host => {
                    let member = self.member(from);
                    member.shown.state = MemberState::Left;
                    member.shown.camera = false;
                    member.camera_off = Some(Instant::now());
                }
                _ => return Change::Over,
            },
            "group_ring_ring" => return Change::Ringing,
            "group_answer" => {
                let Some(from) = from else {
                    return Change::Nothing;
                };
                if from == self.own {
                    return Change::Answered(from);
                }
                // 1: busy, 3: refused.
                if matches!(find(data, &["status"], &number), Some(1 | 3)) {
                    self.member(from).shown.state = MemberState::Absent;
                } else {
                    self.member(from).shown.state = MemberState::Joined;
                    return Change::Answered(from);
                }
            }
            "group_add_user" | "group_adduser" | "group_add_member" => {
                self.read(data);
                let added = find(data, &["toId"], &list).unwrap_or_default();
                for id in added.iter().filter_map(short_id) {
                    self.member(id);
                }
                self.settle();
            }
            "group_broadcast" => {
                self.merge(data);
                if let Some(params) = data.get("params").and_then(object) {
                    self.merge(&Value::Object(params));
                }
            }
            _ => return Change::Nothing,
        }
        if self.members() == before {
            Change::Nothing
        } else {
            Change::Members
        }
    }

    /// The reply to a ping. `false` when the server refused it.
    pub fn apply_ping(&mut self, reply: &Value) -> bool {
        // -3 is an empty list: nobody has answered yet.
        if refusal(reply).is_some_and(|code| code != -3) {
            return false;
        }
        self.read(reply);
        let Some(infos) = find(reply, &["partnerInfo"], &list) else {
            return true;
        };
        let present: Vec<u32> = infos
            .iter()
            .filter_map(|i| i.get("userId").and_then(short_id))
            .collect();
        let count = find(reply, &["num_members", "numMembers"], &number);
        let count = count.and_then(|n| usize::try_from(n).ok());
        if count.unwrap_or(present.len()) >= self.members.len() {
            return true;
        }
        for m in &mut self.members {
            if m.shown.id != 0 && m.shown.id != self.own && !present.contains(&m.shown.id) {
                m.shown.camera = false;
                m.shown.state = if m.shown.state == MemberState::Joined || m.joined_at.is_some() {
                    MemberState::Left
                } else {
                    MemberState::Absent
                };
            }
        }
        true
    }

    /// For the app: whoever started the call first, we last.
    pub fn members(&self) -> Vec<GroupMember> {
        let mut out: Vec<GroupMember> = self
            .members
            .iter()
            .map(|m| GroupMember {
                host: m.shown.id != 0 && m.shown.id == self.host,
                own: m.shown.id != 0 && m.shown.id == self.own,
                ..m.shown.clone()
            })
            .collect();
        out.sort_by_key(|m| (m.own, !m.host));
        out
    }

    /// The others who may send something, and those among them with a camera on.
    pub fn senders(&self) -> (Vec<u32>, Vec<u32>) {
        let others = || {
            self.members.iter().map(|m| &m.shown).filter(|m| {
                m.id != 0
                    && m.id != self.own
                    && matches!(m.state, MemberState::Invited | MemberState::Joined)
            })
        };
        let cameras = others().filter(|m| m.state == MemberState::Joined && m.camera);
        (
            others().map(|m| m.id).collect(),
            cameras.map(|m| m.id).collect(),
        )
    }

    pub fn anybody_joined(&self) -> bool {
        self.members
            .iter()
            .any(|m| m.shown.id != self.own && m.shown.state == MemberState::Joined)
    }

    // ------------------------------------------------------------ signals

    /// Account ids of the members `wanted` picks.
    fn account_ids(&self, wanted: impl Fn(&GroupMember) -> bool) -> Vec<&str> {
        self.members
            .iter()
            .map(|m| &m.shown)
            .filter(|m| !m.user_id.is_empty() && wanted(m))
            .map(|m| m.user_id.as_str())
            .collect()
    }

    /// 12433: makes the call on the server.
    pub fn request_room(&self) -> Value {
        let partners = canonical(&json!(self.account_ids(|_| true)));
        json!({
            "groupId": self.group_id, "callId": self.call_id, "typeRequest": 1,
            "data": canonical(&json!({
                "extraData": "", "groupAvatar": self.avatar, "groupId": self.group_id,
                "groupName": self.name, "maxUsers": self.max_users, "noiseId": partners
            })),
            "partners": partners
        })
    }

    /// 12434: rings everybody's phone. `server` is the one we are on.
    pub fn request_people(&self, server: &Server) -> Value {
        let partners = json!(self.account_ids(|m| m.id != self.own));
        let about = json!({
            "groupAvatar": self.avatar, "groupName": self.name, "hostCall": self.host,
            "maxUsers": self.max_users, "noiseId": partners
        });
        let mut data = server.names.clone();
        data.insert("codec".to_owned(), json!(""));
        data.insert("extendData".to_owned(), json!(""));
        data.insert("data".to_owned(), json!(canonical(&about)));
        json!({
            "callId": self.call_id, "callType": self.call_type, "session": self.session,
            "data": canonical(&Value::Object(data)), "partners": canonical(&partners),
            "groupId": self.group_id
        })
    }

    /// 12435: one more person in a running call.
    pub fn add_person(&self, user_id: &str) -> Value {
        json!({
            "calleeId": user_id, "callId": self.call_id, "callType": self.call_type,
            "hostCall": self.host, "data": "", "session": self.session,
            "partners": self.account_ids(|m| {
                matches!(m.state, MemberState::Invited | MemberState::Joined)
            })
        })
    }

    fn partners(&self) -> Vec<u32> {
        let ids = self.members.iter().map(|m| m.shown.id);
        ids.filter(|id| *id != 0).collect()
    }

    /// 12436 to answer, 12438 to leave.
    pub fn about_us(&self) -> Value {
        json!({
            "calleeId": self.host, "callId": self.call_id, "callType": self.call_type,
            "hostCall": self.host, "data": "", "partners": self.partners()
        })
    }

    /// 12436 with status 3: we do not come.
    pub fn refuse(&self) -> Value {
        json!({
            "callId": self.call_id, "hostCall": self.host,
            "data": canonical(&json!({
                "callType": u8::from(self.video), "codec": "", "extendData": "",
                "groupId": self.group_short, "status": 3
            }))
        })
    }

    /// 12437: gives up before anybody came.
    pub fn cancel(&self) -> Value {
        let mut out = self.about_us();
        out["data"] = json!(canonical(&json!({
            "callType": self.call_type, "duration": 0, "extraData": "",
            "groupId": self.group_short
        })));
        out
    }

    /// 12446: how long we were in it, `entered` in milliseconds since 1970.
    pub fn finish(&self, talked: Duration, entered: u64) -> Value {
        let own = self.members.iter().find(|m| m.shown.id == self.own);
        json!({
            "callId": self.call_id, "callType": self.call_type,
            "data": json!({
                "Codec": "opus/16000/1", "NewZRTC": 1, "SrtpMode": 1, "Group": 1
            }).to_string(),
            "duration": talked.as_secs(), "hostCall": self.host, "partners": self.partners(),
            "status": if talked.as_secs() > 0 { 50 } else { 103 },
            "joinTime": own.and_then(|m| m.joined_at).unwrap_or(entered)
        })
    }

    /// 12097 to say that we are still there, 12098 when something changed.
    pub fn own_state(&self, muted: bool, camera: bool) -> Value {
        json!({
            "callId": self.call_id, "hostCall": self.host, "userId": self.own, "callState": 3,
            "audioState": u8::from(muted), "videoState": u8::from(!camera), "params": ""
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAN: &str = "3000000000000000001";
    const MINH: &str = "3000000000000000002";

    fn event(act: &str, data: &Value) -> CallEvent {
        CallEvent::new(act, data).unwrap()
    }

    fn states(room: &Room) -> Vec<(u32, MemberState)> {
        room.members().iter().map(|m| (m.id, m.state)).collect()
    }

    fn request() -> Value {
        json!({
            "id": 77, "groupId": 555, "groupNoiseId": "123456789012345678",
            "groupName": "Nhà", "Dname": "Lan", "hostCall": 11, "fromId": 11, "receiverId": "22",
            "callType": 1, "interval": 5000, "maxUsers": 20,
            "partnerInfo": [
                {"userId": 22, "name": "Me", "callState": 1},
                {"userId": 11, "name": "Lan", "callState": 3, "videoState": 0, "audioState": 1},
                {"userId": 33, "name": "Minh", "callState": 1, "videoState": 1}
            ],
            "mapNoiseId": {LAN: 11, MINH: "33"},
            "callSetting": json!({
                "servers": [
                    {"rtpaddr": "203.0.113.7:4200", "rtcpaddr": "203.0.113.7|4201"},
                    {"rtpaddr": "203.0.113.8:4200"}
                ],
                "session": "S".repeat(154), "zrtcConfig": {"srtpKey": "k".repeat(30)}
            }).to_string()
        })
    }

    #[test]
    fn a_request_describes_the_whole_call() {
        let room = Room::from_request(&event("group_request", &request()));
        assert_eq!((room.call_id, room.host, room.own), (77, 11, 22));
        assert_eq!(room.peer_id(), "g123456789012345678");
        assert_eq!((room.name.as_str(), room.video), ("Nhà", true));
        assert_eq!(room.interval, Duration::from_secs(5));
        assert_eq!(room.session.len(), 154);
        assert_eq!(room.key.as_deref(), Some("k".repeat(30).as_str()));
        assert_eq!(room.servers.len(), 2);
        assert_eq!(room.servers[0].rtcp, "203.0.113.7:4201".parse().ok());
        assert_eq!(room.servers[1].rtcp, None);
        let members = room.members();
        assert_eq!(
            members.iter().map(|m| m.id).collect::<Vec<_>>(),
            [11, 33, 22]
        );
        let lan = &members[0];
        assert!(lan.host && lan.camera && lan.muted && !lan.own);
        assert_eq!(lan.user_id, LAN);
        assert!(members[2].own);
        assert_eq!(room.senders(), (vec![11, 33], vec![11]));
        assert_eq!(
            room.about_us(),
            json!({"calleeId": 11, "callId": 77, "callType": 1, "hostCall": 11, "data": "",
                "partners": [22, 11, 33]})
        );
    }

    #[test]
    fn events_move_the_members() {
        let mut room = Room::from_request(&event("group_request", &request()));
        let mut apply = |act: &str, data: Value| {
            let change = room.apply(&event(act, &data));
            (change, states(&room))
        };
        use MemberState::{Absent, Invited, Joined, Left};
        let (change, now) = apply("group_answer", json!({"id": 77, "fromId": 33, "status": 3}));
        assert_eq!((change, now[1]), (Change::Members, (33, Absent)));
        let (change, now) = apply("group_answer", json!({"id": 77, "fromId": 33, "status": 0}));
        assert_eq!(change, Change::Answered(33));
        assert_eq!(now, [(11, Joined), (33, Joined), (22, Invited)]);
        let camera = json!({"id": 77, "userId": 33, "videoState": 0, "callState": 3});
        assert_eq!(apply("group_broadcast", camera.clone()).0, Change::Members);
        assert_eq!(apply("group_broadcast", camera).0, Change::Nothing);
        let left = json!({"id": 77, "fromId": 33});
        let (change, now) = apply("group_end_call", left);
        assert_eq!((change, now[1]), (Change::Members, (33, Left)));
        let added = json!({
            "id": 77, "toId": [44], "mapNoiseId": {"3000000000000000004": 44},
            "partnerInfo": [{"userId": 44, "name": "Hoa", "callState": 1}]
        });
        let (change, now) = apply("group_add_user", added);
        assert_eq!((change, now[2]), (Change::Members, (44, Invited)));
        let host = json!({"id": 77, "fromId": 11});
        assert_eq!(apply("group_end_call", host).0, Change::Over);

        // A ping that names fewer than we know.
        let ping = json!({"data": {"num_members": 2, "partnerInfo": [
            {"userId": 11, "callState": 3}, {"userId": 22, "callState": 3}
        ]}});
        assert!(room.apply_ping(&ping));
        assert_eq!(
            states(&room),
            [(11, Joined), (33, Absent), (44, Absent), (22, Invited)]
        );
        assert!(room.apply_ping(&json!({"error_code": -3})));
        assert!(!room.apply_ping(&json!({"data": "{\"error_code\":-106}"})));
    }

    #[test]
    fn our_own_call() {
        let people = [(LAN, "Lan"), (MINH, "Minh")].map(|(id, name)| Person {
            user_id: id.to_owned(),
            name: name.to_owned(),
            avatar: String::new(),
        });
        let group = Group {
            group_id: "123456789012345678".to_owned(),
            name: "Nhà".to_owned(),
            avatar: String::new(),
            people: people.to_vec(),
        };
        let mut room = Room::start(5, group, true);
        let partners = format!("[\"{LAN}\",\"{MINH}\"]\n");
        let request = room.request_room();
        assert_eq!(request["partners"], partners.as_str());
        let data = request["data"].as_str().unwrap();
        assert!(data.starts_with(r#"{"extraData":"","groupAvatar":"","groupId":"12345"#));
        assert!(data.ends_with("\"}\n"));

        let reply = json!({"data": json!({
            "hostCall": 22, "groupId": 555, "noise": [LAN, MINH], "toId": "[\"11\",\"-1\"]",
            "servers": [{"rtpaddr": "203.0.113.7:4200", "rtcpaddr": "203.0.113.7:4201"}],
            "session": "S".repeat(154)
        }).to_string()});
        assert_eq!(refusal(&reply), None);
        room.read(&reply);
        room.own = room.host;
        room.set_own(MemberState::Joined, false, false);
        let members = room.members();
        assert_eq!(
            members.iter().map(|m| m.id).collect::<Vec<_>>(),
            [11, 0, 22]
        );
        assert!(!room.anybody_joined());

        let invitation = room.request_people(&room.servers[0]);
        assert_eq!(invitation["groupId"], "123456789012345678");
        let data = embedded(invitation["data"].as_str().unwrap()).unwrap();
        assert_eq!(data["rtcpAddress"], "203.0.113.7:4201");
        assert_eq!(data["rtpAddressIPv6"], "");
        let about = embedded(data["data"].as_str().unwrap()).unwrap();
        assert_eq!(about["noiseId"], json!([LAN, MINH]));
        assert_eq!(room.partners(), [11, 22]);
        let cancel = embedded(room.cancel()["data"].as_str().unwrap()).unwrap();
        assert_eq!(cancel["groupId"], 555);
        assert_eq!(room.finish(Duration::ZERO, 9)["status"], 103);
        assert_eq!(room.finish(Duration::from_secs(3), 9)["joinTime"], 9);
        assert_eq!(room.own_state(true, true)["videoState"], 0);
    }
}
