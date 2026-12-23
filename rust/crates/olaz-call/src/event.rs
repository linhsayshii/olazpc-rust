//! What the server and the peer say about a call, and the description of ourselves sent back.
//!
//! The interesting fields sit at any depth, often inside JSON written as a string inside JSON,
//! and each Zalo client names them a little differently, so they are searched for by name.
//!
//! Ported from zalux-r `zalo-core/src/call/{events,session}.rs` and
//! `zalo-app/src/call_engine.rs` (GPL-3.0-only, see NOTICE.md).

use std::net::SocketAddr;

use serde_json::{Map, Value, json};

use crate::packet::parse_addr;
use crate::srtp::KEY_LEN;

const MAX_RELAYS: usize = 16;

/// A realtime `voip` event, as `CoreHost::voip_control` hands it over. Its values are never
/// logged: they hold keys and addresses.
#[derive(Clone)]
pub struct CallEvent {
    pub act: String,
    pub call_id: u32,
    data: Value,
}

impl std::fmt::Debug for CallEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallEvent")
            .field("act", &self.act)
            .field("call_id", &self.call_id)
            .finish_non_exhaustive()
    }
}

/// JSON kept in a string, `None` for ordinary text.
pub fn embedded(text: &str) -> Option<Value> {
    let text = text.trim();
    text.starts_with(['{', '['])
        .then(|| serde_json::from_str(text).ok())?
}

/// First value named one of `keys` that `pick` takes; outer levels first, `keys` in order.
pub fn find<T>(value: &Value, keys: &[&str], pick: &impl Fn(&Value) -> Option<T>) -> Option<T> {
    match value {
        Value::Object(map) => keys
            .iter()
            .filter_map(|k| map.get(*k))
            .find_map(pick)
            .or_else(|| map.values().find_map(|v| find(v, keys, pick))),
        Value::Array(items) => items.iter().find_map(|v| find(v, keys, pick)),
        Value::String(s) => find(&embedded(s)?, keys, pick),
        _ => None,
    }
}

pub fn text(value: &Value) -> Option<String> {
    Some(value.as_str()?.trim().to_owned()).filter(|s| !s.is_empty())
}

pub fn number(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.trim().parse().ok())
}

/// Ids inside a call are 32-bit; the 19-digit account ids must not be cut into one.
pub fn short_id(value: &Value) -> Option<u32> {
    u32::try_from(number(value)?).ok().filter(|id| *id != 0)
}

pub fn media_key(value: &Value) -> Option<String> {
    text(value).filter(|k| k.len() >= KEY_LEN)
}

fn push_unique(out: &mut Vec<SocketAddr>, addr: Option<SocketAddr>) {
    if let Some(addr) = addr
        && out.len() < MAX_RELAYS
        && !out.contains(&addr)
    {
        out.push(addr);
    }
}

/// Every address under `value`, those under the names of relay addresses first.
fn collect_relays(value: &Value, out: &mut Vec<SocketAddr>) {
    const NAMES: [&str; 10] = [
        "serverAddr",
        "serverResult",
        "rtpaddr",
        "rtpSerIp",
        "rtpSerIP",
        "rtpIP",
        "rtpAddress",
        "rtcpAddress",
        "rtp",
        "rtcp",
    ];
    match value {
        Value::String(s) => match embedded(s) {
            Some(inner) => collect_relays(&inner, out),
            None => push_unique(out, parse_addr(s)),
        },
        Value::Array(items) => items.iter().for_each(|v| collect_relays(v, out)),
        Value::Object(map) => {
            for name in NAMES {
                if let Some(v) = map.get(name) {
                    collect_relays(v, out);
                }
            }
            for (name, v) in map {
                if !NAMES.contains(&name.as_str()) {
                    collect_relays(v, out);
                }
            }
        }
        _ => {}
    }
}

/// The addresses under `p2p: [{ip, port}]`.
fn collect_direct(value: &Value, out: &mut Vec<SocketAddr>) {
    match value {
        Value::String(s) => {
            if let Some(inner) = embedded(s) {
                collect_direct(&inner, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|v| collect_direct(v, out)),
        Value::Object(map) => {
            for item in map
                .get("p2p")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let addr = || {
                    let port = u16::try_from(number(item.get("port")?)?).ok()?;
                    let ip = item.get("ip")?.as_str()?.parse().ok()?;
                    Some(SocketAddr::new(ip, port))
                };
                push_unique(out, addr());
            }
            map.values().for_each(|v| collect_direct(v, out));
        }
        _ => {}
    }
}

/// The names of the fields in `value`, for the log: no values, apart from small numbers, which
/// tell a state. A name that could be an id is left out.
fn field_names(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (name, v) in map {
                if out.len() >= 200 {
                    return;
                }
                if name.len() <= 24
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    && name.bytes().filter(u8::is_ascii_digit).count() < 4
                {
                    let state = number(v).filter(|n| *n < 100);
                    let known = state.map_or_else(|| name.clone(), |n| format!("{name}={n}"));
                    if !out.contains(&known) {
                        out.push(known);
                    }
                }
                field_names(v, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|v| field_names(v, out)),
        Value::String(s) => {
            if let Some(inner) = embedded(s) {
                field_names(&inner, out);
            }
        }
        _ => {}
    }
}

/// Which fields an event has, to learn what the clients send. See [`field_names`].
pub fn shape(raw_data: &Value) -> String {
    let mut out = Vec::new();
    field_names(raw_data, &mut out);
    out.join(" ")
}

impl CallEvent {
    /// `raw_data` is the event's `data`, an object or JSON text. `None` without a call id.
    pub fn new(act: &str, raw_data: &Value) -> Option<Self> {
        let data = match raw_data {
            Value::String(s) => embedded(s)?,
            other => other.clone(),
        };
        let names: &[_] = if act.starts_with("group_") {
            &["id", "callId"]
        } else {
            &["callId"]
        };
        let call_id = find(&data, names, &short_id)?;
        Some(Self {
            act: act.to_owned(),
            call_id,
            data,
        })
    }

    /// The peer hung up, refused or gave up.
    pub fn is_end(&self) -> bool {
        matches!(
            self.act.as_str(),
            "end_call"
                | "endcall"
                | "cancel"
                | "reject"
                | "busy"
                | "group_cancel"
                | "group_finish"
                | "group_end"
        )
    }

    /// About a group call. `group_end_call` is no end by itself: it can be one member's.
    pub fn is_group(&self) -> bool {
        self.act.starts_with("group_")
    }

    pub fn data(&self) -> &Value {
        &self.data
    }

    pub fn is_ring(&self) -> bool {
        matches!(self.act.as_str(), "request" | "ring_ring" | "ringring")
    }

    /// The parameters come before the fields around them.
    fn find<T>(&self, keys: &[&str], pick: impl Fn(&Value) -> Option<T>) -> Option<T> {
        self.data
            .get("params")
            .and_then(|p| find(p, keys, &pick))
            .or_else(|| find(&self.data, keys, &pick))
    }

    /// A number that tells a state, such as `status` or `type`.
    pub fn number(&self, keys: &[&str]) -> Option<u64> {
        self.find(keys, number)
    }

    pub fn is_video(&self) -> bool {
        self.number(&["callType", "videoCallType"]).map_or_else(
            || {
                self.find(&["video", "videoCall"], Value::as_bool)
                    .unwrap_or(false)
            },
            |kind| kind != 0,
        )
    }

    pub fn relays(&self) -> Vec<SocketAddr> {
        let mut out = Vec::new();
        if let Some(params) = self.data.get("params") {
            collect_relays(params, &mut out);
        }
        collect_relays(&self.data, &mut out);
        out
    }

    pub fn direct(&self) -> Vec<SocketAddr> {
        let mut out = Vec::new();
        collect_direct(&self.data, &mut out);
        out
    }

    pub fn session(&self) -> Option<String> {
        self.find(&["session", "sessId", "session_id"], text)
    }

    pub fn key(&self) -> Option<String> {
        self.find(&["srtpKey", "srtp_key", "mediaKey"], media_key)
    }
}

/// An incoming call, filled in by its `ring_ring` and `request` events in either order.
#[derive(Debug, Clone, Default)]
pub struct Offer {
    pub call_id: u32,
    /// Account id of the caller.
    pub peer_id: String,
    /// The caller's and our own id inside this call, 0 while unknown.
    pub peer_short: u32,
    pub own_short: u32,
    pub video: bool,
    pub name: String,
    pub avatar: String,
    pub media: PeerMedia,
}

/// How to reach the peer and read its media.
#[derive(Clone, Default)]
pub struct PeerMedia {
    pub relays: Vec<SocketAddr>,
    pub direct: Vec<SocketAddr>,
    pub session: String,
    pub key: Option<String>,
}

impl std::fmt::Debug for PeerMedia {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerMedia")
            .field("relays", &self.relays.len())
            .field("direct", &self.direct.len())
            .field("session_len", &self.session.len())
            .field("has_key", &self.key.is_some())
            .finish()
    }
}

impl Offer {
    pub fn merge(&mut self, event: &CallEvent) {
        let data = &event.data;
        self.call_id = event.call_id;
        let account =
            |name| Some(olaz_json::string(data.get(name))).filter(|id| !id.is_empty() && id != "0");
        if let Some(id) = account("uidN") {
            self.peer_id = id;
        } else if self.peer_id.is_empty() {
            self.peer_id = account("uidFrom").unwrap_or_default();
        }
        if let Some(id) = data
            .get("uidFrom")
            .and_then(short_id)
            .or_else(|| find(data, &["uidFrom", "callerId", "fromId"], &short_id))
        {
            self.peer_short = id;
        }
        let own = ["uidTo", "receiverId", "calleeId", "toId"];
        if let Some(id) = find(data, &own, &short_id) {
            self.own_short = id;
        }
        self.video |= event.is_video();
        for (slot, names) in [
            (
                &mut self.name,
                ["Dname", "dName", "callerName", "displayName"].as_slice(),
            ),
            (&mut self.avatar, &["avatar", "callerAvatar", "avt"]),
        ] {
            if slot.is_empty() {
                *slot = find(data, names, &text).unwrap_or_default();
            }
        }

        // The newer event's addresses come first.
        let media = &mut self.media;
        for (slot, mut new) in [
            (&mut media.relays, event.relays()),
            (&mut media.direct, event.direct()),
        ] {
            for addr in std::mem::take(slot) {
                push_unique(&mut new, Some(addr));
            }
            *slot = new;
        }
        if let Some(session) = event.session()
            && session.len() >= media.session.len()
        {
            media.session = session;
        }
        media.key = event.key().or(media.key.take());
    }
}

/// The server's reply to our call request.
#[derive(Debug, Clone)]
pub struct CallGrant {
    pub media: PeerMedia,
    pub own_short: u32,
    pub peer_short: u32,
}

impl CallGrant {
    /// `None` when the reply names no session or no relay.
    pub fn parse(reply: &Map<String, Value>) -> Option<Self> {
        let reply = Value::Object(reply.clone());
        let mut relays = Vec::new();
        push_unique(
            &mut relays,
            find(
                &reply,
                &["rtpSerIp", "rtpAddress", "rtpIP", "rtpaddr", "rtp"],
                &|v| parse_addr(v.as_str()?),
            ),
        );
        if let Some(servers) = find(&reply, &["servers"], &|v| Some(v.clone())) {
            collect_relays(&servers, &mut relays);
        }
        let config = find(&reply, &["zrtc_config"], &|v| Some(v.clone()));
        Some(Self {
            media: PeerMedia {
                session: find(&reply, &["session", "session_id", "sessId"], &text)?,
                key: config.and_then(|c| find(&c, &["srtpKey"], &media_key)),
                direct: Vec::new(),
                relays: Some(relays).filter(|r| !r.is_empty())?,
            },
            own_short: find(&reply, &["fromId"], &short_id)?,
            peer_short: find(&reply, &["toId"], &short_id)?,
        })
    }
}

/// Our side as the peer reads it: `local` and `public` are this machine's addresses for a direct
/// path.
///
/// The values are what zalux-r sends; what most of them switch in the peer is not known.
///
/// `platform` 2 is a computer, as ZaloCall says; phones say 1.
pub fn describe_self(
    relay: SocketAddr,
    local: SocketAddr,
    public: Option<SocketAddr>,
    video: bool,
) -> String {
    let relay = relay.to_string();
    let mut direct = vec![json!({"ip": local.ip().to_string(), "port": local.port(), "type": 0})];
    if let Some(public) = public {
        direct.push(json!({"ip": public.ip().to_string(), "port": public.port(), "type": 1}));
    }
    json!({
        "callType": u8::from(video),
        "fecTP": 0,
        "gccAudio": 1,
        "gccEarlyCall": 0,
        "gccMode": 1,
        "gccSVLR": 1,
        "maxFT": 60,
        "newZrtc": 1,
        "numServers": 0,
        "packetMode": 2,
        "platform": 2,
        "p2p": direct,
        "sP2P": 1,
        "select2side": 1,
        "spTcp": 1,
        "srtcp": 0,
        "srtpMode": 1,
        "supportCallBusy": 0,
        "supportHevcDecode": 0,
        "negoVidQual": 1,
        "tpType": 0,
        "serverAddr": [{
            "bonus": 0.0, "rtp": relay, "rtcp": relay, "rtpIPv6": "", "rtcpIPv6": "", "tpType": 0
        }],
        "serverResult": [{
            "bonus": 0.0, "recv": 14, "rtt": 50, "rtp": relay, "rtcp": relay,
            "rtpIPv6": "", "rtcpIPv6": "", "spTcp": 1, "tpType": 0
        }],
        "video": {"codec": [{"name": "h264", "payload": 97}]}
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addrs(list: &[SocketAddr]) -> Vec<String> {
        list.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn reads_fields_through_layers_of_json_text() {
        let extend = json!({
            "callType": 1,
            "serverAddr": [{"rtp": "198.51.100.1|4200"}],
            "p2p": [{"ip": "192.168.1.25", "port": "51234"}, {"ip": "bad", "port": 1}]
        });
        let params = json!({
            "rtpSerIp": "203.0.113.7:4200",
            "sessId": "abc",
            "status": "3",
            "extraData": json!({"extendData": extend.to_string()}).to_string()
        });
        let data = json!({"callId": "333", "uidFrom": "111", "params": params.to_string()});
        for raw in [data.clone(), json!(data.to_string())] {
            let e = CallEvent::new("answer", &raw).unwrap();
            assert_eq!(e.call_id, 333);
            assert_eq!(
                addrs(&e.relays()),
                ["203.0.113.7:4200", "198.51.100.1:4200"]
            );
            assert_eq!(addrs(&e.direct()), ["192.168.1.25:51234"]);
            assert_eq!(e.session().as_deref(), Some("abc"));
            assert_eq!(e.number(&["status"]), Some(3));
            assert!(e.is_video());
            assert_eq!(e.key(), None);
        }
        assert_eq!(
            shape(&data),
            "callId uidFrom params rtpSerIp sessId status=3 extraData extendData callType=1 \
             serverAddr rtp p2p ip port port=1"
        );
        assert_eq!(shape(&json!({"3000000000000000001": "x"})), "");
        assert!(CallEvent::new("answer", &json!({"act": 1})).is_none());
        assert!(CallEvent::new("answer", &json!("no json")).is_none());
    }

    #[test]
    fn an_offer_grows_with_each_event() {
        let ring = json!({
            "callId": 7, "uidFrom": "111", "uidN": "3000000000000000001",
            "Dname": "Lan", "params": "{\"receiverId\":\"222\",\"sessId\":\"short\"}"
        });
        let mut offer = Offer::default();
        offer.merge(&CallEvent::new("ring_ring", &ring).unwrap());
        assert_eq!((offer.peer_short, offer.own_short), (111, 222));
        assert_eq!(offer.peer_id, "3000000000000000001");
        assert!(!offer.video);
        let key = "k".repeat(30);
        let request = json!({
            "callId": 7, "uidFrom": "3000000000000000001", "session": "a longer session",
            "params": json!({"srtpKey": key, "videoCall": true, "rtpIP": "192.0.2.1:5"}).to_string()
        });
        offer.merge(&CallEvent::new("request", &request).unwrap());
        assert_eq!(offer.peer_short, 111, "a long id is no short id");
        assert_eq!(offer.name, "Lan");
        assert_eq!(offer.media.session, "a longer session");
        assert_eq!(offer.media.key, Some(key));
        assert_eq!(addrs(&offer.media.relays), ["192.0.2.1:5"]);
        assert!(offer.video);
        assert!(!format!("{offer:?}").contains("a longer session"));
    }

    #[test]
    fn reads_the_grant() {
        let reply = json!({"data": {
            "fromId": 100_589_984, "toId": "200456789", "sessId": "SESSION",
            "rtpSerIp": "203.0.113.7:4200",
            "servers": [{"rtpaddr": "203.0.113.8:4200", "rtcpaddr": "203.0.113.8:4201"}],
            "zrtc_config": {"srtpKey": "0123456789abcdefghijklmnopqrst"}
        }});
        let grant = CallGrant::parse(reply.as_object().unwrap()).unwrap();
        assert_eq!(
            (grant.own_short, grant.peer_short),
            (100_589_984, 200_456_789)
        );
        assert_eq!(
            addrs(&grant.media.relays)[..2],
            ["203.0.113.7:4200", "203.0.113.8:4200"]
        );
        assert_eq!(grant.media.key.map(|k| k.len()), Some(30));
        assert!(CallGrant::parse(&Map::new()).is_none());
    }

    #[test]
    fn describes_this_side() {
        let text = describe_self(
            "203.0.113.7:4200".parse().unwrap(),
            "192.168.1.5:45000".parse().unwrap(),
            "192.0.2.9:45001".parse().ok(),
            true,
        );
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["callType"], 1);
        assert_eq!(v["supportHevcDecode"], 0);
        assert_eq!(
            v["p2p"][1],
            json!({"ip": "192.0.2.9", "port": 45001, "type": 1})
        );
        // The peer reads it back with the same code.
        let event = CallEvent::new("answer", &json!({"callId": 1, "extendData": text})).unwrap();
        assert_eq!(addrs(&event.relays()), ["203.0.113.7:4200"]);
        assert_eq!(event.direct().len(), 2);
    }
}
