//! Opens the ciphers inside a received message (Swift `decryptFields`). Works on one message at a time.

use olaz_json::{int64, string};
use olaz_wire::message::normalized_msg_type;
use olaz_wire::signal::{is_signal_ciphertext, removing_percent_encoding};
use serde_json::{Map, Value};

use crate::wire::{JsonObject, uid};

/// First four base64 characters of `[type 1..3][0x33][protobuf tag]`.
const PREFIXES: [&str; 10] = [
    "AzM", "AjM", "ATMI", "ATMK", "ATMQ", "ATMS", "ATMY", "ATMi", "ATMo", "ATMw",
];

/// A cheap look for something that may be a cipher, so ordinary messages never wait for the Signal store.
pub fn may_hold_cipher(node: &Value) -> bool {
    match node {
        Value::String(s) => PREFIXES.iter().any(|p| s.contains(p)),
        Value::Array(a) => a.iter().any(may_hold_cipher),
        Value::Object(m) => m.values().any(may_hold_cipher),
        _ => false,
    }
}

pub fn is_message(m: &JsonObject) -> bool {
    m.contains_key("content")
        && ["msgId", "cliMsgId", "msgType"]
            .iter()
            .any(|k| m.contains_key(*k))
}

/// Devices to try: the one the message names, then phone (0), PC (2), web (1).
pub fn candidate_devices(preferred: Option<i64>) -> Vec<u32> {
    let mut list: Vec<u32> = preferred
        .and_then(|p| u32::try_from(p).ok())
        .filter(|p| *p <= 3)
        .into_iter()
        .collect();
    for d in [0, 2, 1] {
        if !list.contains(&d) {
            list.push(d);
        }
    }
    list
}

/// The cipher in a field: as it stands or percent-encoded.
fn cipher_in(raw: &str) -> Option<String> {
    if is_signal_ciphertext(raw) {
        return Some(raw.to_owned());
    }
    removing_percent_encoding(raw).filter(|s| is_signal_ciphertext(s))
}

pub struct Opened {
    pub message: JsonObject,
    /// Owner of the quoted message as a global id, still to be turned into a uid.
    pub quote_owner: Option<String>,
}

/// `(sender uid, preferred device, cipher)` -> plaintext.
pub type Open<'a> = dyn FnMut(&str, Option<i64>, &str) -> Option<Vec<u8>> + 'a;

/// Replaces every cipher `open(sender, preferred device, cipher)` can read. What it cannot read stays as it came, and
/// the wire parser shows it locked.
pub fn open_message(raw: JsonObject, me: &str, open: &mut Open<'_>) -> Opened {
    let from = uid(raw.get("uidFrom").or_else(|| raw.get("fromUid")));
    let sender = if from.is_empty() || from == "0" {
        me.to_owned()
    } else {
        from
    };
    let device = int64(raw.get("paramsExt").and_then(|p| p.get("platformType")));
    let mut bytes = |cipher: &str| open(&sender, device, cipher);
    let mut text = |cipher: &str| bytes(cipher).map(|b| String::from_utf8_lossy(&b).into_owned());

    let mut message = raw;
    let mut opened = false;
    let mut quote_owner = None;

    if let Some(quote) = message.get_mut("quote").and_then(Value::as_object_mut) {
        for key in ["msg", "fromD", "attach"] {
            let value = string(quote.get(key));
            if is_signal_ciphertext(&value)
                && let Some(plain) = text(&value)
            {
                quote.insert(key.to_owned(), plain.into());
                opened = true;
            }
        }
        // Official `decryptMsgFromServer`: the owner is an encrypted global id. Until it is mapped to a uid the cipher
        // is dropped, so the name in `fromD` is shown.
        let owner = string(quote.get("gOwnerId"));
        if is_signal_ciphertext(&owner)
            && let Some(gid) = text(&owner)
        {
            quote.insert("ownerId".to_owned(), "".into());
            quote.remove("gOwnerId");
            quote_owner = Some(gid).filter(|g| !g.is_empty());
            opened = true;
        }
    }

    let kind = normalized_msg_type(&string(message.get("msgType")));
    match message.get_mut("content") {
        Some(Value::String(content)) => {
            if let Some(plain) = cipher_in(content).and_then(|c| text(&c)) {
                *content = plain;
                opened = true;
            }
        }
        Some(Value::Object(content)) if kind == "chat.sticker" => {
            opened |= open_sticker(content, &mut bytes);
        }
        Some(Value::Object(content)) => {
            for key in ["href", "thumb", "normalUrl", "hdUrl", "oriUrl", "fileUrl"] {
                let value = string(content.get(key));
                let plain = match cipher_in(&value) {
                    Some(cipher) => text(&cipher),
                    None => open_session_url(&value, &mut text),
                };
                if let Some(plain) = plain {
                    content.insert(key.to_owned(), plain.into());
                    opened = true;
                }
            }
            for key in ["params", "title", "description", "type"] {
                if let Some(plain) = cipher_in(&string(content.get(key))).and_then(|c| text(&c)) {
                    content.insert(
                        key.to_owned(),
                        if plain == "null" {
                            "".into()
                        } else {
                            plain.into()
                        },
                    );
                    opened = true;
                }
            }
        }
        _ => {}
    }
    if opened {
        message.insert("isE2EE".to_owned(), true.into());
    }
    Opened {
        message,
        quote_owner,
    }
}

fn open_sticker(
    content: &mut Map<String, Value>,
    open: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
) -> bool {
    let mut number = |content: &Map<String, Value>, key: &str| {
        let value = string(content.get(key));
        let bytes = if is_signal_ciphertext(&value) {
            open(&value)?
        } else {
            return None;
        };
        Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))
    };
    let Some(id) = number(content, "id") else {
        return false;
    };
    content.insert("id".to_owned(), id.into());
    content.insert("stickerId".to_owned(), id.into());
    if let Some(category) = number(content, "catId") {
        content.insert("catId".to_owned(), category.into());
        content.insert("cateId".to_owned(), category.into());
    }
    if let Some(kind) = number(content, "type") {
        content.insert("type".to_owned(), kind.into());
    }
    true
}

/// A media link carries its file key as an encrypted `e2esession` query item.
fn open_session_url(url: &str, open: &mut dyn FnMut(&str) -> Option<String>) -> Option<String> {
    let (head, query) = url.split_once('?')?;
    let (query, fragment) = query
        .split_once('#')
        .map_or((query, None), |(q, f)| (q, Some(f)));
    let mut items: Vec<String> = query.split('&').map(str::to_owned).collect();
    let item = items.iter_mut().find(|i| i.starts_with("e2esession="))?;
    let cipher = removing_percent_encoding(item.strip_prefix("e2esession=")?)?;
    if !is_signal_ciphertext(&cipher) {
        return None;
    }
    // Only what would end or split the item is escaped, as `URLComponents` does.
    let key = open(&cipher)?
        .replace('%', "%25")
        .replace('&', "%26")
        .replace('=', "%3D")
        .replace('#', "%23");
    *item = format!("e2esession={key}");
    let fragment = fragment.map(|f| format!("#{f}")).unwrap_or_default();
    Some(format!("{head}?{}{fragment}", items.join("&")))
}
