//! "Sao lưu tin nhắn từ máy tính" (computer → phone): the backup file's format and cipher. Port of
//! `ZaloPCBackup.swift`; the cipher replaces VNG's `libzproto_backup` WASM.
//!
//! The file is `[u32 LE length][block]*`. A block is one conversation's message chunk (at most
//! [`MESSAGES_PER_BLOCK`]), zstd-compressed, then sealed with [`Cipher`]. The cipher was worked out from the WASM's own
//! SHA-256 calls and is checked against its output (`tests/fixtures/backup_golden.json`).

use std::collections::HashMap;
use std::io::{self, Write};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use olaz_wire::{ChatMessage, Kind, Quote, Status, strip_user_prefix};
use ring::{digest, hmac};
use serde_json::{Map, Value, json};
use url::Url;

use crate::SyncError;
use crate::proto::{SyncAttach, SyncMention, SyncMessage, SyncMeta, SyncQuote, message_chunk};
use crate::seal::{hkdf32, open, random, seal};

/// Official `BackupWorker` block size.
pub const MESSAGES_PER_BLOCK: usize = 5000;
const ZSTD_LEVEL: i32 = 3;

const CLIENT_SECRET: &[u8] = b"ZPROTO_BACKUP_INTERNAL_SECRET_v1_9a8b7c6d";
const KEY_LABEL: &[u8] = b"zproto_backup_key_server_base_v1";
const BLOCK_AAD: &[u8] = b"zproto_backup_encryption_v1";
/// The key the official client passes to its cipher (shared-worker `backup-proto`, `concat(c, a, ta)` XOR `d`).
const CLIENT_KEY: &[u8; 64] = b"zT9kL4pW2vN7mX5qR8jC1fH3bB6gY0dM9wK8cQ2sZ5tF7nV4xP1hJ3rL6yG0bD5j";

/// Seals the blocks of one backup.
pub struct Cipher([u8; 32]);

impl Cipher {
    /// `server_nonce` comes with the backup session (cmd 631), `client_salt` is ours and goes up with the metadata.
    pub fn new(server_nonce: &[u8], client_salt: &[u8]) -> Result<Self, SyncError> {
        Self::with_key(server_nonce, client_salt, CLIENT_KEY)
    }

    fn with_key(server_nonce: &[u8], client_salt: &[u8], key: &[u8]) -> Result<Self, SyncError> {
        if server_nonce.is_empty() || client_salt.is_empty() {
            return Err(SyncError("backup session without nonce or salt"));
        }
        let secret = hmac::Key::new(hmac::HMAC_SHA256, CLIENT_SECRET);
        let salt = hmac::sign(&secret, client_salt);
        hkdf32(salt.as_ref(), &[server_nonce, key].concat(), KEY_LABEL).map(Self)
    }

    fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, SyncError> {
        seal(&self.0, plain, BLOCK_AAD)
    }

    /// Opens a block, as the phone does.
    pub fn open(&self, block: &[u8]) -> Result<Vec<u8>, SyncError> {
        open(&self.0, block, BLOCK_AAD)
    }

    /// One block with its length, ready to append to the file, and its size before compression
    /// (`original_size` of the metadata).
    pub fn record(
        &self,
        partition: &str,
        messages: &[SyncMessage],
    ) -> Result<(Vec<u8>, usize), SyncError> {
        let chunk = message_chunk(partition, messages);
        let packed = zstd::encode_all(&chunk[..], ZSTD_LEVEL)
            .map_err(|_| SyncError("compression failed"))?;
        let block = self.seal(&packed)?;
        let len = u32::try_from(block.len()).map_err(|_| SyncError("block too large"))?;
        Ok(([&len.to_le_bytes()[..], &block].concat(), chunk.len()))
    }
}

/// Writes the file of one backup and counts what its metadata (cmd 630) needs.
pub struct BackupWriter<W> {
    out: W,
    cipher: Cipher,
    client_salt: [u8; 32],
    digest: digest::Context,
    pub size: u64,
    original_size: usize,
    pub messages: usize,
    pub conversations: usize,
}

impl<W: Write> BackupWriter<W> {
    /// `server_nonce`: base64, from the backup session (cmd 631).
    pub fn new(out: W, server_nonce: &str) -> Result<Self, SyncError> {
        let nonce = STANDARD
            .decode(server_nonce)
            .map_err(|_| SyncError("bad backup nonce"))?;
        let client_salt = random()?;
        Ok(Self {
            out,
            cipher: Cipher::new(&nonce, &client_salt)?,
            client_salt,
            digest: digest::Context::new(&digest::SHA256),
            size: 0,
            original_size: 0,
            messages: 0,
            conversations: 0,
        })
    }

    /// Appends one conversation, oldest message first.
    pub fn add(&mut self, partition: &str, messages: &[SyncMessage]) -> io::Result<()> {
        for block in messages.chunks(MESSAGES_PER_BLOCK) {
            let sealed = self.cipher.record(partition, block);
            let (record, original_size) = sealed.map_err(io::Error::other)?;
            self.out.write_all(&record)?;
            self.digest.update(&record);
            self.size += record.len() as u64;
            self.original_size += original_size;
        }
        self.messages += messages.len();
        self.conversations += usize::from(!messages.is_empty());
        Ok(())
    }

    /// Ends the file. Returns the body of cmd 630.
    pub fn finish(mut self, bkid: &str, device_name: &str) -> io::Result<Map<String, Value>> {
        self.out.flush()?;
        let sha256 = self.digest.finish();
        let checksum: String = sha256.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let body = [
            ("pc_device_name", json!(device_name)),
            ("min_msg_ts", json!(0)),
            ("size", json!(self.size)),
            ("original_size", json!(self.original_size)),
            ("msg_count", json!(self.messages)),
            ("thread_count", json!(self.conversations)),
            ("crypto_version", json!(1)),
            ("db_format_version", json!(1)),
            ("checksum", json!(checksum)),
            ("bkid", json!(bkid)),
            ("client_salt", json!(STANDARD.encode(self.client_salt))),
        ];
        Ok(body.map(|(k, v)| (k.to_owned(), v)).into_iter().collect())
    }
}

/// Global ids of the people the messages mention.
pub struct GlobalIds<'a> {
    pub my_uid: &'a str,
    pub my_global_id: &'a str,
    /// uid → global id.
    pub users: &'a HashMap<String, String>,
}

impl GlobalIds<'_> {
    fn of(&self, uid: &str) -> Option<String> {
        let id = match strip_user_prefix(uid).as_str() {
            "-1" => "-1",
            uid if uid.is_empty() || uid == "0" || uid == self.my_uid => self.my_global_id,
            uid => self.users.get(uid)?,
        };
        (!id.is_empty()).then(|| id.to_owned())
    }
}

/// The uids a message refers to, for one batched `/api/gid/encrypt` lookup.
pub fn referenced_uids(m: &ChatMessage, quoted_sender: Option<&str>) -> Vec<String> {
    let mut out = vec![m.sender_id.clone()];
    out.extend(
        m.mentions
            .iter()
            .filter(|x| !x.is_all)
            .map(|x| x.uid.clone()),
    );
    out.extend(quoted_sender.map(str::to_owned));
    if let Kind::ContactCard(card) = &m.kind
        && !card.uid.is_empty()
    {
        out.push(card.uid.clone());
    }
    out
}

/// A stored message as the phone takes it. `None` for what a backup leaves out: pending, failed and end-to-end
/// encrypted messages, info lines and cards kept only as text, and senders without a global id (the official client
/// drops those too).
pub fn sync_message(
    m: &ChatMessage,
    ids: &GlobalIds<'_>,
    quoted_sender: Option<&str>,
) -> Option<SyncMessage> {
    if matches!(m.status, Status::Sending | Status::Failed) || m.is_e2ee {
        return None;
    }
    m.id.parse::<u64>().ok().filter(|id| *id > 0)?;
    let sender = ids.of(if m.is_mine { ids.my_uid } else { &m.sender_id })?;
    let (msg_type, content, attach) = payload(m, ids)?;
    let mentions = m.mentions.iter().filter_map(|x| {
        let uid = if x.is_all {
            Some("-1".to_owned())
        } else {
            ids.of(&x.uid)
        };
        Some(SyncMention {
            uid: uid?,
            pos: i32::try_from(x.pos).ok()?,
            len: i32::try_from(x.len).ok()?,
            kind: i32::from(x.is_all),
        })
    });
    let quote = |q: &Quote| {
        Some(SyncQuote {
            owner_id: ids.of(quoted_sender?)?,
            from_name: q.sender_name.clone(),
            cli_msg_id: q.cli_msg_id.parse().unwrap_or(0),
            global_msg_id: q.msg_id.clone(),
            text: q.text.clone(),
            cli_msg_type: 1,
            ..SyncQuote::default()
        })
    };
    Some(SyncMessage {
        sender_id: sender,
        client_id: m.client_id.parse().unwrap_or(0),
        // Official `Li`: sent, or received.
        status: if m.is_mine { 3 } else { 4 },
        msg_type,
        timestamp: u64::try_from(m.date_ms).unwrap_or(0),
        global_id: m.id.clone(),
        content,
        meta: Some(SyncMeta {
            attaches: attach.into_iter().collect(),
            mentions: mentions.collect(),
            quote: m.quote.as_ref().and_then(quote),
            ttl: u64::try_from(m.ttl_ms).unwrap_or(0),
        }),
    })
}

/// (`msgType`, content, attach) in the official shape.
fn payload(m: &ChatMessage, ids: &GlobalIds<'_>) -> Option<(i32, String, Option<SyncAttach>)> {
    let text = |s: &str| Some(s.to_owned());
    let attach = |params: String, title: &str, href: &str, thumb: &str| SyncAttach {
        type_name: text(""),
        action: text(""),
        params: Some(params),
        title: text(title),
        href: text(href),
        thumb: text(thumb),
        description: text(""),
        child_number: Some(0),
        ..SyncAttach::default()
    };
    let (msg_type, attach) = match &m.kind {
        Kind::Text | Kind::BankCard { .. } => {
            return (!m.text.is_empty()).then(|| (0, m.text.clone(), None));
        }
        Kind::Photo { url, width, height } => {
            let url = url.as_ref()?;
            let mut params = json!({"hd": url});
            for (key, value) in [("width", *width), ("height", *height)] {
                if value > 0 {
                    params[key] = json!(value);
                }
            }
            (3, attach(params.to_string(), &m.text, url, url))
        }
        Kind::Gif { url } => {
            let url = url.as_ref()?;
            (23, attach(String::new(), &m.text, url, url))
        }
        Kind::Sticker { url } => {
            let url = Url::parse(url.as_ref()?).ok()?;
            let id = url
                .query_pairs()
                .find(|(key, _)| key == "eid")?
                .1
                .parse()
                .ok()?;
            let mut a = attach(String::new(), "", "", "");
            (a.cat_id, a.id) = (Some(0), Some(id));
            (10, a)
        }
        Kind::Video {
            thumbnail,
            duration,
            url,
        } => {
            let params = json!({"duration": duration * 1000}).to_string();
            let thumb = thumbnail.as_deref().unwrap_or("");
            (19, attach(params, &m.text, url.as_ref()?, thumb))
        }
        Kind::Voice { url, duration } => {
            let params = json!({"duration": duration * 1000}).to_string();
            (6, attach(params, "", url.as_ref()?, ""))
        }
        Kind::File { name, size, url } => {
            let ext = match name.rsplit_once('.') {
                Some((stem, ext)) if !stem.is_empty() && !ext.contains([' ', '/']) => ext,
                _ => "",
            };
            let params = json!({"fileSize": size.to_string(), "fileExt": ext.to_lowercase()});
            (22, attach(params.to_string(), name, url.as_ref()?, ""))
        }
        Kind::Link {
            title,
            url,
            thumbnail,
            description,
            source,
        } => {
            // `title` is what the sender wrote; the page title and site go in `params`.
            let url = url.as_ref()?;
            let written = m.text.trim();
            let bare = written.is_empty() || written.starts_with("[Link]") || written == url;
            let caption = if bare { url } else { &m.text };
            let page = title.trim();
            let page = if page.is_empty() || page == written {
                url
            } else {
                title
            };
            let host = Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned));
            let site = if source.is_empty() {
                host.unwrap_or_default()
            } else {
                source.clone()
            };
            let params = json!({"mediaTitle": page, "src": site}).to_string();
            let mut a = attach(params, caption, url, thumbnail.as_deref().unwrap_or(""));
            a.action = text("recommened.link");
            a.description = text(description);
            (12, a)
        }
        Kind::ContactCard(card) => {
            let avatar = card.avatar.as_deref().unwrap_or("");
            let mut a = attach(ids.of(&card.uid)?, &card.name, "", avatar);
            let action = if card.is_official_account {
                "recommened.vip"
            } else {
                "recommened.user"
            };
            a.action = text(action);
            (12, a)
        }
        Kind::Location(place) => {
            let (latitude, longitude) = place.coordinate?;
            let params = json!({"latitude": latitude, "longitude": longitude}).to_string();
            let thumb = place.thumbnail.as_deref().unwrap_or("");
            let mut a = attach(params, &place.title, "", thumb);
            a.description = text(&place.address);
            (18, a)
        }
        _ => return None,
    };
    Some((msg_type, String::new(), Some(attach)))
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn opens_and_makes_what_the_official_cipher_does() {
        let cases: Vec<HashMap<String, String>> =
            serde_json::from_str(include_str!("../tests/fixtures/backup_golden.json")).unwrap();
        for case in cases {
            let get = |key: &str| crate::zproto::tests::unhex(&case[key]);
            let cipher = Cipher::with_key(&get("nonce"), &get("salt"), &get("key")).unwrap();
            assert_eq!(cipher.open(&get("cipher")).unwrap(), get("plain"));
            let sealed = cipher.seal(&get("plain")).unwrap();
            assert_eq!(cipher.open(&sealed).unwrap(), get("plain"));
        }
    }

    #[test]
    fn client_key_is_the_official_one() {
        let parts: [&[u8]; 3] = [
            &[151, 25, 175, 222, 52, 12, 96, 34, 201, 62, 94],
            &[
                168, 225, 79, 51, 137, 221, 17, 61, 102, 117, 72, 21, 125, 6, 226, 155, 219, 199,
            ],
            &[
                42, 136, 188, 127, 127, 5, 125, 66, 211, 130, 212, 90, 157, 191, 227, 5, 26, 126,
                193, 99, 130, 166, 84, 167, 34, 38, 1, 218, 214, 51, 253, 179, 90, 31, 96,
            ],
        ];
        let mask = [
            237, 77, 150, 181, 120, 56, 16, 117, 251, 72, 16, 159, 140, 23, 6, 248, 143, 41, 87,
            37, 68, 46, 93, 78, 100, 160, 173, 188, 158, 26, 236, 241, 70, 8, 78, 69, 33, 130, 176,
            167, 0, 168, 203, 165, 50, 116, 40, 245, 27, 210, 151, 60, 237, 17, 84, 77, 236, 175,
            116, 205, 209, 30, 42, 10,
        ];
        let key: Vec<u8> = parts
            .concat()
            .iter()
            .zip(mask)
            .map(|(a, b): (&u8, u8)| a ^ b)
            .collect();
        assert_eq!(key, *CLIENT_KEY);
    }

    fn message(id: &str, sender: &str, kind: Value, text: &str) -> ChatMessage {
        let json = json!({
            "id": id, "conversationId": "g900", "senderId": sender, "senderName": "An",
            "isMine": sender == "100", "kind": kind, "text": text, "date": 1_760_000_000_000_i64,
            "status": "sent", "clientId": "55",
        });
        ChatMessage::from_json(json.as_object().unwrap(), "g900").unwrap()
    }

    fn users() -> HashMap<String, String> {
        [("200", "G_PEER"), ("300", "G_OTHER")]
            .map(|(a, b)| (a.into(), b.into()))
            .into()
    }

    /// Port of `PCBackupTests.messagesRoundTripThroughTheSync2Parser`, through the file format as well.
    #[test]
    fn messages_round_trip_through_a_backup_block() {
        let users = users();
        let ids = GlobalIds {
            my_uid: "100",
            my_global_id: "G_ME",
            users: &users,
        };
        let mut text = message("7001", "200", json!({"type": "text"}), "Xin chào");
        text.mentions = [("300", false), ("", true)]
            .map(|(uid, is_all)| olaz_wire::Mention {
                uid: uid.into(),
                pos: 0,
                len: 3,
                is_all,
            })
            .into();
        text.quote = Some(Quote {
            sender_name: "Bạn".into(),
            text: "trước đó".into(),
            msg_id: "6999".into(),
            cli_msg_id: "44".into(),
        });
        let mut photo = message("7002", "100", json!({"type": "text"}), "");
        photo.kind = Kind::Photo {
            url: Some("https://photo.zdn.vn/a.jpg".into()),
            width: 1200,
            height: 900,
        };
        let sent = [
            sync_message(&text, &ids, Some("100")).unwrap(),
            sync_message(&photo, &ids, None).unwrap(),
        ];

        let cipher = Cipher::new(&[1; 32], &[2; 32]).unwrap();
        let (record, _) = cipher.record("group/G_GROUP", &sent).unwrap();
        assert_eq!(record[..4], ((record.len() - 4) as u32).to_le_bytes());
        let chunk = crate::batch::unpack(cipher.open(&record[4..]).unwrap()).unwrap();
        let parts = crate::proto::parse_partitions(&chunk);
        assert_eq!(parts[0].id, "group/G_GROUP");
        assert_eq!(parts[0].messages, sent);

        let first = &sent[0];
        assert_eq!(
            (first.sender_id.as_str(), first.client_id, first.msg_type),
            ("G_PEER", 55, 0)
        );
        let meta = first.meta.as_ref().unwrap();
        let mentions: Vec<_> = meta
            .mentions
            .iter()
            .map(|m| (m.uid.as_str(), m.kind))
            .collect();
        assert_eq!(mentions, [("G_OTHER", 0), ("-1", 1)]);
        assert_eq!(meta.quote.as_ref().unwrap().owner_id, "G_ME");
        assert_eq!((sent[1].sender_id.as_str(), sent[1].msg_type), ("G_ME", 3));
        let params = sent[1].attach().unwrap().params.as_ref().unwrap();
        assert!(params.contains("\"width\":1200"));
    }

    #[test]
    fn leaves_out_what_a_backup_cannot_carry() {
        let users = users();
        let ids = GlobalIds {
            my_uid: "100",
            my_global_id: "G_ME",
            users: &users,
        };
        let ok = message("7001", "200", json!({"type": "text"}), "Xin chào");
        assert!(sync_message(&ok, &ids, None).is_some());
        let without = |change: fn(&mut ChatMessage)| {
            let mut m = ok.clone();
            change(&mut m);
            sync_message(&m, &ids, None)
        };
        assert_eq!(without(|m| m.status = Status::Failed), None);
        assert_eq!(without(|m| m.is_e2ee = true), None);
        assert_eq!(without(|m| m.id = "c-pending".into()), None);
        assert_eq!(without(|m| m.sender_id = "999".into()), None);
        assert_eq!(without(|m| m.kind = Kind::System), None);
        let sticker = without(|m| {
            let url = "https://api.zaloapp.com/api/emoticon/sticker/webpc?eid=34840&size=130";
            m.kind = Kind::Sticker {
                url: Some(url.into()),
            };
        });
        assert_eq!(sticker.unwrap().attach().unwrap().id, Some(34840));
    }
}
