//! Shared golden vectors for the small id / format helpers Swift keeps for synchronous UI use (ADR-033,
//! decision C): `tests/golden/helpers.json` pins `olaz-wire` here and the Swift `ZaloWireParser` helpers in
//! `Tests/OlazTests/HelperGoldenTests.swift` to the same answers. `OLAZ_WRITE_GOLDEN=1` rewrites the file from
//! the Rust functions (only when adding inputs; a changed answer is a behavior change).

#![expect(
    clippy::unwrap_used,
    reason = "integration test: a missing or malformed golden file must fail loudly"
)]

use std::path::PathBuf;

use olaz_wire::{
    clean_group_id, group_conv_id, is_group_id, is_signal_ciphertext, normalize_contact_uid,
    normalized_msg_type, sanitize_profile_uid, sticker_cdn_url, strip_user_prefix,
    url_has_undecrypted_signal_cipher,
};
use serde_json::{Value, json};

const ID_INPUTS: &[&str] = &[
    "",
    " ",
    "0",
    "000",
    "-1",
    "1",
    "123",
    " 123 ",
    "u",
    "u0",
    "u000",
    "u123",
    " u123 ",
    "U123",
    "u_abc",
    "unknown",
    "123_0",
    "123_",
    "123_abc",
    "u123_12",
    "3000901_15",
    "u3000901_2",
    "g",
    "g0",
    "g123",
    "G123",
    "g500101",
    " g777 ",
    "group_123",
    "gg123",
    "stranger_box",
    "2000.globalEncryptedId==",
    "9999999999999999999999999",
    "777777777777777777777777",
    "u123456789012345678901234",
    "u1234567890123456789012345",
    "cloud_me",
    "8000000000000000001",
];

const MSG_TYPES: &[&str] = &[
    "",
    "webchat",
    "chat.photo",
    "chat.sticker",
    "chat.gif",
    "chat.video.msg",
    "chat.voice",
    "chat.recommended",
    "chat.link",
    "share.file",
    "chat.location.new",
    "chat.doodle",
    "chat.ecard",
    "chat.undo",
    "chat.todo",
    "group.poll",
    "1",
    "2",
    "7",
    "19",
    "31",
    "32",
    "36",
    "38",
    "43",
    "44",
    "46",
    "49",
    "unknown.type",
];

const PREKEY: &str =
    "AzMIAQgPFh0kKzI5QEdOVVxjanF4f4aNlJuiqbC3vsXM09rh6O/2/QQLEhkgJy41PENKUVhfZm10e4KJ";
const WHISPER: &str =
    "AjMKAw4ZJC86RVBbZnF8h5KdqLO+ydTf6vUACxYhLDdCTVhjbnmEj5qlsLvG0dzn8v0IEx4pND9KVWBr";

fn signal_inputs() -> Vec<String> {
    vec![
        PREKEY.to_owned(),
        WHISPER.to_owned(),
        format!(" {PREKEY} "),
        PREKEY.replace('+', "%2B").replace('/', "%2F"),
        "xin chào bạn".to_owned(),
        "AzM".to_owned(),
        format!("https://api.zaloapp.com/api/emoticon/sticker/webpc?eid={PREKEY}&size=130"),
        format!("https://cdn.example/f.jpg?e2esession={WHISPER}"),
        "https://api.zaloapp.com/api/emoticon/sticker/webpc?eid=34840&size=130".to_owned(),
        "https://cdn.example/a.jpg#eid=AzM".to_owned(),
        String::new(),
    ]
}

fn compute() -> Value {
    let ids: Vec<Value> = ID_INPUTS
        .iter()
        .map(|s| {
            json!({
                "in": s,
                "clean_group_id": clean_group_id(s),
                "group_conv_id": group_conv_id(s),
                "is_group_id": is_group_id(s),
                "strip_user_prefix": strip_user_prefix(s),
                "normalize_contact_uid": normalize_contact_uid(s),
                "sanitize_profile_uid": sanitize_profile_uid(s),
            })
        })
        .collect();
    let msg_types: Vec<Value> = MSG_TYPES
        .iter()
        .map(|s| json!({"in": s, "normalized_msg_type": normalized_msg_type(s)}))
        .collect();
    let signal: Vec<Value> = signal_inputs()
        .iter()
        .map(|s| {
            json!({
                "in": s,
                "is_signal_ciphertext": is_signal_ciphertext(s),
                "url_has_undecrypted_signal_cipher": url_has_undecrypted_signal_cipher(s),
            })
        })
        .collect();
    let stickers: Vec<Value> = [(1_i64, "2"), (10_150, "21431"), (0, ""), (7, " 9 ")]
        .iter()
        .map(|(c, s)| json!({"cate_id": c, "sticker_id": s, "url": sticker_cdn_url(*c, s)}))
        .collect();
    json!({"ids": ids, "msg_types": msg_types, "signal": signal, "sticker_urls": stickers})
}

#[test]
fn helpers_match_shared_golden() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/helpers.json");
    let computed = compute();
    if std::env::var_os("OLAZ_WRITE_GOLDEN").is_some() {
        let text = serde_json::to_string_pretty(&computed).unwrap() + "\n";
        std::fs::write(&path, text).unwrap();
        return;
    }
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        computed, golden,
        "olaz-wire helpers drifted from tests/golden/helpers.json"
    );
}
