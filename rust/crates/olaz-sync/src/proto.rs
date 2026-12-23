//! `proto.Sync2.Conversation.SyncChunk` and `proto.Sync2.Message.SyncChunk`, both ways.
//!
//! Field numbers come from the official shared-worker (`sync2-data-encoder`). A broken nested message is dropped and
//! a broken chunk reads as empty, as in Swift (`ZaloSyncProtobufParser`).

use crate::pb::{Malformed, Reader, Value, Writer};

/// `PlatformType` of a chunk written by a computer.
const PLATFORM_PC: u64 = 3;

/// One conversation on the phone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncConversation {
    /// Global (noised) id: of the group, or of the other person.
    pub global_id: String,
    pub is_group: bool,
    pub responded_by_me: bool,
    pub last_ts: u64,
    pub last_global_id: String,
    pub last_client_id: u64,
}

/// The messages of one conversation (`oneone/<gid>` or `group/<gid>`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncPartition {
    pub id: String,
    pub messages: Vec<SyncMessage>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncMessage {
    pub sender_id: String,
    pub client_id: u64,
    pub status: i32,
    pub msg_type: i32,
    pub timestamp: u64,
    pub global_id: String,
    pub content: String,
    pub meta: Option<SyncMeta>,
}

impl SyncMessage {
    pub fn attach(&self) -> Option<&SyncAttach> {
        self.meta.as_ref()?.attaches.first()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncMeta {
    pub attaches: Vec<SyncAttach>,
    pub mentions: Vec<SyncMention>,
    pub quote: Option<SyncQuote>,
    pub ttl: u64,
}

/// All fields are proto2 optionals: an empty string on the wire is not the same as a missing one, but only the writer
/// cares ([`message_chunk`] writes every `Some`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncAttach {
    pub type_name: Option<String>,
    pub action: Option<String>,
    pub params: Option<String>,
    pub title: Option<String>,
    pub href: Option<String>,
    pub thumb: Option<String>,
    pub description: Option<String>,
    pub cat_id: Option<i32>,
    pub id: Option<i32>,
    pub child_number: Option<i32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncMention {
    pub uid: String,
    pub pos: i32,
    pub len: i32,
    pub kind: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncQuote {
    pub attach: String,
    pub owner_id: String,
    pub ts: i64,
    pub from_name: String,
    pub cli_msg_id: i64,
    pub global_msg_id: String,
    pub text: String,
    pub cli_msg_type: i32,
}

/// The conversations of a chunk; ones without an id are left out.
pub fn parse_conversations(chunk: &[u8]) -> Vec<SyncConversation> {
    let items = repeated(chunk, parse_conversation);
    items
        .into_iter()
        .filter(|c| !c.global_id.is_empty())
        .collect()
}

pub fn parse_partitions(chunk: &[u8]) -> Vec<SyncPartition> {
    repeated(chunk, parse_partition)
}

/// Field 2 of either chunk is its list.
fn repeated<T>(chunk: &[u8], item: fn(&[u8]) -> Option<T>) -> Vec<T> {
    let mut out = Vec::new();
    each(chunk, |field| {
        if let (2, Value::Bytes(b)) = field {
            out.extend(item(b));
        }
    })
    .map(|()| out)
    .unwrap_or_default()
}

/// Calls `f` with every field; `None` when the message is malformed anywhere.
fn each<'a>(bytes: &'a [u8], mut f: impl FnMut((u64, Value<'a>))) -> Option<()> {
    let mut reader = Reader::new(bytes);
    loop {
        match reader.next() {
            Ok(Some(field)) => f(field),
            Ok(None) => return Some(()),
            Err(Malformed) => return None,
        }
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// An id sent as `int64` varint; 0 is none.
fn id_text(v: u64) -> String {
    if v == 0 { String::new() } else { v.to_string() }
}

fn parse_conversation(bytes: &[u8]) -> Option<SyncConversation> {
    let mut c = SyncConversation::default();
    each(bytes, |field| match field {
        (1, Value::Bytes(b)) => c.global_id = text(b),
        (2, Value::Varint(v)) => c.is_group = v as i32 == 2,
        (3, Value::Varint(v)) => c.responded_by_me = v != 0,
        (4, Value::Varint(v)) => c.last_ts = v,
        (5, Value::Varint(v)) => c.last_global_id = id_text(v),
        (5, Value::Bytes(b)) => c.last_global_id = text(b),
        (6, Value::Varint(v)) => c.last_client_id = v,
        _ => {}
    })?;
    Some(c)
}

fn parse_partition(bytes: &[u8]) -> Option<SyncPartition> {
    let mut p = SyncPartition::default();
    each(bytes, |field| match field {
        (1, Value::Bytes(b)) => p.id = text(b),
        (2, Value::Bytes(b)) => p.messages.extend(parse_message(b)),
        _ => {}
    })?;
    Some(p)
}

fn parse_message(bytes: &[u8]) -> Option<SyncMessage> {
    let mut m = SyncMessage::default();
    each(bytes, |field| match field {
        (1, Value::Bytes(b)) => m.sender_id = text(b),
        (2, Value::Varint(v)) => m.client_id = v,
        (3, Value::Varint(v)) => m.status = v as i32,
        (4, Value::Varint(v)) => m.msg_type = v as i32,
        (5, Value::Varint(v)) => m.timestamp = v,
        (6, Value::Varint(v)) => m.global_id = id_text(v),
        (6, Value::Bytes(b)) => m.global_id = text(b),
        (7, Value::Bytes(b)) => m.content = text(b),
        (8, Value::Bytes(b)) => m.meta = parse_meta(b),
        _ => {}
    })?;
    Some(m)
}

fn parse_meta(bytes: &[u8]) -> Option<SyncMeta> {
    let mut m = SyncMeta::default();
    each(bytes, |field| match field {
        (1, Value::Bytes(b)) => m.attaches.extend(parse_attach(b)),
        (2, Value::Bytes(b)) => m.mentions.extend(parse_mention(b)),
        (4, Value::Bytes(b)) => m.quote = parse_quote(b),
        (6, Value::Varint(v)) => m.ttl = v,
        _ => {}
    })?;
    Some(m)
}

fn parse_attach(bytes: &[u8]) -> Option<SyncAttach> {
    let mut a = SyncAttach::default();
    each(bytes, |field| match field {
        (1, Value::Bytes(b)) => a.type_name = Some(text(b)),
        (3, Value::Bytes(b)) => a.action = Some(text(b)),
        (4, Value::Bytes(b)) => a.params = Some(text(b)),
        (5, Value::Bytes(b)) => a.title = Some(text(b)),
        (6, Value::Bytes(b)) => a.href = Some(text(b)),
        (7, Value::Bytes(b)) => a.thumb = Some(text(b)),
        (8, Value::Bytes(b)) => a.description = Some(text(b)),
        (9, Value::Varint(v)) => a.cat_id = Some(v as i32),
        (10, Value::Varint(v)) => a.id = Some(v as i32),
        (11, Value::Varint(v)) => a.child_number = Some(v as i32),
        _ => {}
    })?;
    Some(a)
}

fn parse_mention(bytes: &[u8]) -> Option<SyncMention> {
    let mut m = SyncMention::default();
    each(bytes, |field| match field {
        (1, Value::Bytes(b)) => m.uid = text(b),
        (2, Value::Varint(v)) => m.pos = v as i32,
        (3, Value::Varint(v)) => m.len = v as i32,
        (4, Value::Varint(v)) => m.kind = v as i32,
        _ => {}
    })?;
    Some(m)
}

fn parse_quote(bytes: &[u8]) -> Option<SyncQuote> {
    let mut q = SyncQuote::default();
    each(bytes, |field| match field {
        (1, Value::Bytes(b)) => q.attach = text(b),
        (2, Value::Bytes(b)) => q.owner_id = text(b),
        (3, Value::Varint(v)) => q.ts = v as i64,
        (4, Value::Bytes(b)) => q.from_name = text(b),
        (5, Value::Varint(v)) => q.cli_msg_id = v as i64,
        (6, Value::Varint(v)) => q.global_msg_id = id_text(v),
        (6, Value::Bytes(b)) => q.global_msg_id = text(b),
        (7, Value::Bytes(b)) => q.text = text(b),
        (8, Value::Varint(v)) => q.cli_msg_type = v as i32,
        _ => {}
    })?;
    Some(q)
}

/// Writes one message chunk with the messages of one conversation, as the computer's backup and the phone both do.
pub fn message_chunk(partition_id: &str, messages: &[SyncMessage]) -> Vec<u8> {
    let mut w = Writer::default();
    w.uint(1, PLATFORM_PC);
    w.message(2, |p| {
        p.nonempty(1, partition_id);
        for m in messages {
            p.message(2, |w| write_message(w, m));
        }
    });
    w.out
}

fn write_message(w: &mut Writer, m: &SyncMessage) {
    // int32 fields are sign-extended to 64 bits, as protobuf wants.
    w.nonempty(1, &m.sender_id);
    w.nonzero(2, m.client_id);
    w.nonzero(3, i64::from(m.status) as u64);
    w.nonzero(4, i64::from(m.msg_type) as u64);
    w.nonzero(5, m.timestamp);
    w.nonzero(6, m.global_id.parse().unwrap_or(0));
    w.nonempty(7, &m.content);
    w.message(8, |w| {
        let Some(meta) = &m.meta else { return };
        for a in &meta.attaches {
            w.message(1, |w| write_attach(w, a));
        }
        for x in &meta.mentions {
            w.message(2, |w| {
                w.nonempty(1, &x.uid);
                w.nonzero(2, i64::from(x.pos) as u64);
                w.nonzero(3, i64::from(x.len) as u64);
                w.nonzero(4, i64::from(x.kind) as u64);
            });
        }
        if let Some(q) = &meta.quote {
            w.message(4, |w| {
                w.nonempty(1, &q.attach);
                w.nonempty(2, &q.owner_id);
                w.nonzero(3, q.ts as u64);
                w.nonempty(4, &q.from_name);
                w.nonzero(5, q.cli_msg_id as u64);
                w.nonzero(6, q.global_msg_id.parse().unwrap_or(0));
                w.nonempty(7, &q.text);
                w.nonzero(8, i64::from(q.cli_msg_type) as u64);
            });
        }
        w.nonzero(6, meta.ttl);
    });
}

fn write_attach(w: &mut Writer, a: &SyncAttach) {
    for (field, v) in [
        (1, &a.type_name),
        (3, &a.action),
        (4, &a.params),
        (5, &a.title),
        (6, &a.href),
        (7, &a.thumb),
        (8, &a.description),
    ] {
        if let Some(v) = v {
            w.bytes(field, v.as_bytes());
        }
    }
    for (field, v) in [(9, a.cat_id), (10, a.id), (11, a.child_number)] {
        if let Some(v) = v {
            w.uint(field, i64::from(v) as u64);
        }
    }
}

/// Writes a conversation chunk, for tests that play the phone.
#[cfg(any(test, feature = "fake-phone"))]
pub fn conversation_chunk(conversations: &[SyncConversation]) -> Vec<u8> {
    let mut w = Writer::default();
    for c in conversations {
        w.message(2, |w| {
            w.nonempty(1, &c.global_id);
            w.uint(2, if c.is_group { 2 } else { 1 });
            w.nonzero(3, u64::from(c.responded_by_me));
            w.nonzero(4, c.last_ts);
            w.nonzero(5, c.last_global_id.parse().unwrap_or(0));
            w.nonzero(6, c.last_client_id);
        });
    }
    w.out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_round_trip() {
        let s = |v: &str| Some(v.to_owned());
        let rich = SyncMessage {
            sender_id: "G_ME".into(),
            client_id: 102,
            status: 3,
            msg_type: 3,
            timestamp: 1_700_000_002_000,
            global_id: "7512345678901234567".into(),
            content: "Ảnh".into(),
            meta: Some(SyncMeta {
                attaches: vec![SyncAttach {
                    type_name: s("chat.photo"),
                    href: s("https://cdn.example/photo.jpg"),
                    title: s(""),
                    id: Some(-1),
                    ..SyncAttach::default()
                }],
                mentions: vec![SyncMention {
                    uid: "-1".into(),
                    pos: 0,
                    len: 4,
                    kind: 1,
                }],
                quote: Some(SyncQuote {
                    owner_id: "G_PARTNER".into(),
                    ts: 9,
                    global_msg_id: "5001".into(),
                    text: "xin chào".into(),
                    ..SyncQuote::default()
                }),
                ttl: 60_000,
            }),
        };
        let chunk = message_chunk("oneone/G_PARTNER", std::slice::from_ref(&rich));
        let parts = parse_partitions(&chunk);
        assert_eq!(
            parts,
            [SyncPartition {
                id: "oneone/G_PARTNER".into(),
                messages: vec![rich]
            }]
        );
        // A cut chunk reads as empty, never as half a chunk.
        assert!((0..chunk.len()).all(|n| parse_partitions(&chunk[..n]).is_empty()));

        let group = SyncConversation {
            global_id: "G_GROUP".into(),
            is_group: true,
            last_ts: 1_700_000_009_000,
            last_global_id: "5002".into(),
            ..SyncConversation::default()
        };
        let list = [group, SyncConversation::default()];
        assert_eq!(parse_conversations(&conversation_chunk(&list)), list[..1]);
    }

    /// Ids may come as strings (`wireType` 2), as in the Swift fixtures.
    #[test]
    fn ids_may_be_strings_and_unknown_fields_are_skipped() {
        let mut w = Writer::default();
        w.bytes(6, b"5001");
        w.uint(99, 1);
        w.out.extend([0x7d, 1, 2, 3, 4]); // field 15, fixed32
        assert_eq!(parse_message(&w.out).unwrap().global_id, "5001");
        w.out.push(0x0b); // a group: not something we can skip
        assert_eq!(parse_message(&w.out), None);
    }
}
