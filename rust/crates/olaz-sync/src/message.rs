//! A synced message → [`ChatMessage`]: the port of `ZaloSyncProtobufParser.buildChatMessage`.
//!
//! The message is rewritten as the wire JSON the servers send and read by [`parse_wire_message`], so a synced
//! message looks exactly like the same one fetched from history. References to the official client are to
//! `shared-worker` (`sync2-data-encoder`) and `compact-app-pc` of Zalo PC 26.11.

use std::collections::HashMap;

use olaz_json::{int64, parse_object_str, string};
use olaz_wire::{
    CardButton, ChatMessage, Kind, NameLookupFn, ParsedWireEvent, StoredMessage, WireParseOptions,
    clean_group_id, encode_chat_message, is_group_id, normalized_msg_type, parse_wire_message,
};
use serde_json::{Map, Value, json};

use crate::proto::{SyncAttach, SyncMessage};

type Object = Map<String, Value>;

/// `ChatInfo`: a group or community event (a member joined, left, …). The official importer drops these; the phone
/// shows them, so Olaz keeps them as info lines.
const CHAT_INFO: i32 = 20;
/// `Webcontent` and `WebcontentV2`: zinstant messages.
const WEBCONTENT: [i32; 2] = [24, 53];
/// `CardButton.reminderOpenPrefix` (`ChatModels.swift`).
const REMINDER_OPEN: &str = "reminder:open:";

/// The wall clock an info line's date is written for.
#[derive(Clone, Copy, Debug, Default)]
pub struct Clock {
    pub now_ms: i64,
    /// shortcut: one offset for every date, so a zone with daylight saving shows old dates an hour off (Việt Nam
    /// has none); pass a zone when Olaz supports such users.
    pub utc_offset_secs: i32,
}

/// Who and where a synced message is.
pub struct Placement<'a> {
    pub conv_id: &'a str,
    pub sender_uid: &'a str,
    pub sender_name: &'a str,
    pub sender_avatar: &'a str,
    pub is_mine: bool,
    pub my_uid: &'a str,
    pub self_conv_id: Option<&'a str>,
    /// Global id → uid, for mentions and quotes.
    pub uid_of: &'a HashMap<String, String>,
    pub name_lookup: Option<&'a NameLookupFn<'a>>,
    pub clock: Clock,
}

/// The wire `msgType` of a `proto.Sync2.Message.msgType`; `None` when the official enum has no such value.
pub fn wire_msg_type(sync_type: i32) -> Option<&'static str> {
    Some(match sync_type {
        0 => "webchat",
        2 => "chat.doodle",
        3 | 4 | 31 => "chat.photo",
        6 => "chat.voice",
        10 => "chat.sticker",
        12 => "chat.recommended",
        15 => "chat.list.action",
        18 => "chat.location.new",
        19 => "chat.video.msg",
        CHAT_INFO => "chat.sys",
        21 => "chat.ecard",
        22 => "share.file",
        23 => "chat.gif",
        24 => "chat.webcontent",
        25 => "chat.video.live.msg",
        26 => "group.poll",
        33 => "chat.delete",
        36 => "chat.undo",
        53 => "chat.webcontent.v2",
        _ => return None,
    })
}

/// `None`: not imported (a delete / undo marker, no timestamp, or nothing the wire parser keeps).
pub fn build_chat_message(
    msg: &SyncMessage,
    at: &Placement<'_>,
) -> Option<(ChatMessage, StoredMessage)> {
    if msg.timestamp == 0 {
        return None;
    }
    let attach = msg.attach();
    let zinstant = WEBCONTENT
        .contains(&msg.msg_type)
        .then(|| zinstant_info(attach))
        .flatten();
    let attach_type = attach.map_or("", |a| val(&a.type_name));
    let msg_type = if zinstant.is_some() {
        "chat.sys".to_owned()
    } else if msg.msg_type == 0 && !attach_type.is_empty() {
        normalized_msg_type(attach_type)
    } else {
        wire_msg_type(msg.msg_type).unwrap_or("webchat").to_owned()
    };
    if msg_type == "chat.delete" || msg_type == "chat.undo" {
        return None;
    }

    let text = msg.content.trim();
    let content = if msg.msg_type == CHAT_INFO {
        let template = attach.and_then(|a| parse_object_text(val(&a.params)));
        json!({"title": info_line(text, template.as_ref(), attach, at.clock)})
    } else if let Some(template) = &zinstant {
        json!({"title": info_line(text, Some(template), attach, at.clock)})
    } else if let Some(attach) = attach {
        Value::Object(attach_content(attach, &msg_type, text))
    } else {
        // A text that is JSON itself stays a text.
        parse_object_text(text)
            .filter(|o| msg_type != "webchat" || o.contains_key("action"))
            .map_or_else(|| json!(text), Value::Object)
    };

    let is_group = is_group_id(at.conv_id);
    let uid_from = match (at.is_mine, at.my_uid) {
        (true, "") => "0",
        (true, me) => me,
        (false, _) => at.sender_uid,
    };
    let id_to = match (is_group, at.is_mine) {
        (true, _) => clean_group_id(at.conv_id),
        (false, true) => at.conv_id.to_owned(),
        (false, false) => at.my_uid.to_owned(),
    };
    let mut raw = Object::new();
    let mut put = |key: &str, value: Value| {
        raw.insert(key.to_owned(), value);
    };
    put(
        "msgId",
        json!(if msg.global_id == "0" {
            ""
        } else {
            &msg.global_id
        }),
    );
    put(
        "cliMsgId",
        json!(if msg.client_id == 0 {
            String::new()
        } else {
            msg.client_id.to_string()
        }),
    );
    put("uidFrom", json!(uid_from));
    put("idTo", json!(id_to));
    put("msgType", json!(msg_type));
    put("ts", json!(msg.timestamp));
    put("content", content);
    put("isMine", json!(at.is_mine));
    put("isGroup", json!(is_group));
    if !at.sender_name.is_empty() {
        put("dName", json!(at.sender_name));
    }
    if !at.sender_avatar.is_empty() {
        put("avt", json!(at.sender_avatar));
    }
    let uid = |global: &str| {
        at.uid_of
            .get(global)
            .map_or(global, String::as_str)
            .to_owned()
    };
    if let Some(meta) = &msg.meta {
        if !meta.mentions.is_empty() {
            let mentions = meta.mentions.iter().map(|m| {
                let all = m.kind == 1 || m.uid == "-1";
                let uid = if all { "-1".to_owned() } else { uid(&m.uid) };
                json!({"uid": uid, "pos": m.pos, "len": m.len, "type": m.kind})
            });
            put("mentions", mentions.collect());
        }
        if let Some(q) = &meta.quote
            && !(q.text.is_empty() && q.attach.is_empty())
        {
            let text = if q.text.is_empty() {
                "[Đính kèm]"
            } else {
                &q.text
            };
            put(
                "quote",
                json!({
                    "ownerId": uid(&q.owner_id), "fromD": q.from_name, "msg": text, "ts": q.ts,
                    "cliMsgId": q.cli_msg_id, "globalMsgId": q.global_msg_id,
                }),
            );
        }
    }

    let options = WireParseOptions {
        fallback_conv_id: Some(at.conv_id),
        is_group_hint: Some(is_group),
        self_conv_id: at.self_conv_id,
        name_lookup: at.name_lookup,
        ..WireParseOptions::default()
    };
    let ParsedWireEvent::Message(mut chat, mut stored) =
        parse_wire_message(&raw, at.my_uid, &options)
    else {
        return None;
    };
    // A group reminder line gets the official "Xem". Group only: the official client opens a 1-1 reminder from its
    // local board, not by id.
    if is_group && let Some(id) = zinstant.as_ref().and_then(reminder_id) {
        chat.kind = Kind::Notice {
            symbol: "alarm".to_owned(),
            text: chat.text.clone(),
        };
        chat.card_buttons = vec![CardButton {
            r#ref: format!("{REMINDER_OPEN}{id}"),
            label: "Xem".to_owned(),
            enabled: true,
            help: String::new(),
        }];
        if let Some(again) = encode_chat_message(&chat, &stored.client_id) {
            *stored = again;
        }
    }
    Some((*chat, *stored))
}

/// An optional protobuf string as text.
fn val(field: &Option<String>) -> &str {
    field.as_deref().unwrap_or("")
}

fn attach_content(a: &SyncAttach, msg_type: &str, text: &str) -> Object {
    let (action, params, title) = (val(&a.action), val(&a.params), val(&a.title));
    let (href, thumb, description) = (val(&a.href), val(&a.thumb), val(&a.description));
    let title = match title {
        "" if !text.starts_with('{') => text,
        title => title,
    };
    let action = match action {
        "" if msg_type == "chat.recommended" && !href.is_empty() => "recommened.link",
        action => action,
    };
    let href_key = match msg_type {
        "chat.photo" => "normalUrl",
        "share.file" | "chat.video.msg" => "fileUrl",
        _ => "href",
    };
    let mut out = Object::new();
    for (key, value) in [
        ("action", action),
        ("params", params),
        ("title", title),
        ("href", href),
        (href_key, href),
        ("thumb", thumb),
        ("thumbUrl", thumb),
        ("description", description),
    ] {
        if !value.is_empty() {
            out.insert(key.to_owned(), json!(value));
        }
    }
    for (keys, value) in [(["catId", "cateId"], a.cat_id), (["id", "stickerId"], a.id)] {
        if let Some(value) = value.filter(|v| *v != 0) {
            for key in keys {
                out.insert(key.to_owned(), json!(value));
            }
        }
    }
    out
}

// MARK: - Info lines

/// An object, or a JSON string holding one.
pub(crate) fn object(value: Option<&Value>) -> Option<Object> {
    match value? {
        Value::Object(o) => Some(o.clone()),
        Value::String(s) => parse_object_text(s),
        _ => None,
    }
}

pub(crate) fn parse_object_text(text: &str) -> Option<Object> {
    let text = text.trim();
    text.starts_with('{')
        .then(|| parse_object_str(text))
        .flatten()
}

/// Official `!pcItem`: missing, null and empty are none.
pub(crate) fn has_pc_item(params: &Object) -> bool {
    match params.get("pcItem") {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(_) => true,
    }
}

/// The `customMsg` of a zinstant without `pcItem`, when it holds a `msg` template. The phone sends reminder lines and
/// new-friend cards this way; the official importer drops them ("Skip invalid zinstant"), its renderer draws a
/// zinstant as an info line from `customMsg`. A bank card that still has the phone's `item` link is drawn from that.
fn zinstant_info(attach: Option<&SyncAttach>) -> Option<Object> {
    let attach = attach?;
    let params = parse_object_text(val(&attach.params))?;
    if has_pc_item(&params) {
        return None;
    }
    if val(&attach.action) == "zinstant.bankcard" {
        let item = object(params.get("item")).unwrap_or_default();
        let link = item.get("data_url").and_then(Value::as_str);
        if link.is_some_and(|l| !l.is_empty()) {
            return None;
        }
    }
    let custom = object(params.get("customMsg"))?;
    object(custom.get("msg")).map(|_| custom)
}

/// The reminder an info line opens (official `_isReminderMsgInfo`, `buildReminderMsgInfoParams`).
fn reminder_id(template: &Object) -> Option<String> {
    const TYPES: [&str; 2] = [
        "action.open.calendar.event",
        "action.open.grouptopic.detail",
    ];
    let actions = template.get("actions")?.as_array()?;
    actions
        .iter()
        .filter(|a| {
            let kind = a.get("actionType").and_then(Value::as_str);
            kind.is_some_and(|t| TYPES.contains(&t))
        })
        .find_map(|a| {
            let data = object(a.get("actionData"))?;
            ["eventId", "topicId"]
                .iter()
                .map(|key| string(data.get(*key)))
                .find(|id| !id.is_empty() && id != "0")
        })
}

/// Text of an info line, in the official order (`sync2-data-encoder` `$i`): the content string, the filled template,
/// title, description. A template with a placeholder left gives way to title / description, else shows without it.
/// Empty lets the wire parser say "Thông báo hệ thống".
fn info_line(
    content: &str,
    template: Option<&Object>,
    attach: Option<&SyncAttach>,
    clock: Clock,
) -> String {
    if !content.is_empty() && !content.starts_with('{') {
        return content.to_owned();
    }
    let filled = template.and_then(|t| fill_template(t, clock));
    let stripped = filled.as_deref().map(without_placeholders);
    if let Some(filled) = &filled
        && stripped.as_ref() == Some(filled)
    {
        return filled.clone();
    }
    let fallback = attach.map_or("", |a| match val(&a.title) {
        "" => val(&a.description),
        title => title,
    });
    if !fallback.is_empty() {
        return fallback.to_owned();
    }
    collapse_spaces(&stripped.unwrap_or_default())
}

/// `msg.vi` (or `en`) with every `%N$s` filled from highlight N: its `dpn`, or its `ts` as a date.
fn fill_template(template: &Object, clock: Clock) -> Option<String> {
    let msg = object(template.get("msg"))?;
    let mut text = ["vi", "en"]
        .iter()
        .filter_map(|lang| msg.get(*lang)?.as_str())
        .find(|t| !t.is_empty())?
        .to_owned();
    let highlights = ["highLightsV2", "highLights"]
        .iter()
        .filter_map(|key| template.get(*key)?.as_array())
        .find(|list| !list.is_empty());
    for (index, item) in highlights.into_iter().flatten().enumerate() {
        let name = item.get("dpn").and_then(Value::as_str).unwrap_or("");
        let ts = item.get("ts").filter(|ts| ts.is_number());
        let value = match (name, int64(ts)) {
            ("", Some(ts)) if ts > 0 => info_line_date(ts, clock),
            ("", _) => continue,
            (name, _) => name.to_owned(),
        };
        text = text.replace(&format!("%{}$s", index + 1), &value);
    }
    Some(text)
}

/// Drops every `%<digits>$s`.
fn without_placeholders(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('%') {
        let (before, tail) = rest.split_at(at);
        out.push_str(before);
        let digits = tail[1..].trim_start_matches(|c: char| c.is_ascii_digit());
        match digits.strip_prefix("$s") {
            Some(after) if digits.len() < tail.len() - 1 => rest = after,
            _ => {
                out.push('%');
                rest = &tail[1..];
            }
        }
    }
    out + rest
}

/// Runs of two or more spaces become one; the ends are trimmed.
fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.trim().chars().peekable();
    while let Some(c) = chars.next() {
        let run = c.is_whitespace() && chars.peek().is_some_and(|n| n.is_whitespace());
        while run && chars.next_if(|n| n.is_whitespace()).is_some() {}
        out.push(if run { ' ' } else { c });
    }
    out
}

/// A highlight's date as Zalo PC writes it (`_renderItemReplace`): "Thứ Sáu, 27 Tháng 11 lúc 07:25", with the year
/// only when it is not this year.
pub fn info_line_date(ms: i64, clock: Clock) -> String {
    const WEEKDAYS: [&str; 7] = [
        "Thứ Năm",
        "Thứ Sáu",
        "Thứ Bảy",
        "Chủ Nhật",
        "Thứ Hai",
        "Thứ Ba",
        "Thứ Tư",
    ];
    let local = |ms: i64| ms.div_euclid(1000) + i64::from(clock.utc_offset_secs);
    let secs = local(ms);
    let (days, minutes) = (secs.div_euclid(86_400), secs.rem_euclid(86_400) / 60);
    let (year, month, day) = civil_date(days);
    let weekday = WEEKDAYS[days.rem_euclid(7) as usize]; // 1970-01-01 was a Thursday
    let year = if year == civil_date(local(clock.now_ms).div_euclid(86_400)).0 {
        String::new()
    } else {
        format!(", {year}")
    };
    let (hour, minute) = (minutes / 60, minutes % 60);
    format!("{weekday}, {day:02} Tháng {month:02}{year} lúc {hour:02}:{minute:02}")
}

/// Days since 1970-01-01 → (year, month, day) in the Gregorian calendar (Howard Hinnant, `civil_from_days`).
fn civil_date(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, doy - (153 * mp + 2) / 5 + 1)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::proto::{SyncMention, SyncMeta, SyncQuote};

    const HANOI: i32 = 7 * 3600;

    pub(crate) fn attach_message(
        msg_type: i32,
        content: &str,
        action: &str,
        params: &str,
        title: &str,
    ) -> SyncMessage {
        let attach = SyncAttach {
            action: Some(action.into()),
            params: Some(params.into()),
            title: Some(title.into()),
            ..SyncAttach::default()
        };
        plain_message(msg_type, content, Some(attach))
    }

    pub(crate) fn plain_message(
        msg_type: i32,
        text: &str,
        attach: Option<SyncAttach>,
    ) -> SyncMessage {
        SyncMessage {
            sender_id: "G_SENDER".into(),
            client_id: 5100,
            status: 1,
            msg_type,
            timestamp: 1_760_000_000_000,
            global_id: "7101".into(),
            content: text.into(),
            meta: Some(SyncMeta {
                attaches: attach.into_iter().collect(),
                ..SyncMeta::default()
            }),
        }
    }

    fn build_in(conv_id: &str, msg: &SyncMessage) -> (ChatMessage, StoredMessage) {
        let uid_of = HashMap::from([("G_PARTNER".to_owned(), "111".to_owned())]);
        let at = Placement {
            conv_id,
            sender_uid: "555",
            sender_name: "Thành viên A",
            sender_avatar: "",
            is_mine: false,
            my_uid: "999",
            self_conv_id: None,
            uid_of: &uid_of,
            name_lookup: None,
            clock: Clock {
                now_ms: 1_760_000_000_000,
                utc_offset_secs: HANOI,
            },
        };
        build_chat_message(msg, &at).unwrap()
    }

    fn build(msg: &SyncMessage) -> ChatMessage {
        build_in("g123", msg).0
    }

    #[test]
    fn keeps_the_hd_photo_with_fallbacks_and_the_quote() {
        let hd = "https://photo-stal-f10.zdn.vn/jpg/hd_full.jpg";
        let href = "https://photo-stal-f10.zdn.vn/jpg/normal_mid.jpg";
        let thumb = "https://f16-zpcloud.zdn.vn/jpg/thumb_small.jpg";
        let attach = SyncAttach {
            type_name: Some("chat.photo".into()),
            params: Some(format!(r#"{{"hd":"{hd}","width":1200,"height":900}}"#)),
            href: Some(href.into()),
            thumb: Some(thumb.into()),
            ..SyncAttach::default()
        };
        let mut msg = plain_message(3, "", Some(attach.clone()));
        let meta = msg.meta.as_mut().unwrap();
        meta.quote = Some(SyncQuote {
            owner_id: "G_PARTNER".into(),
            text: "xin chao".into(),
            global_msg_id: "5001".into(),
            ..SyncQuote::default()
        });
        meta.mentions = vec![SyncMention {
            uid: "G_PARTNER".into(),
            pos: 1,
            len: 2,
            kind: 0,
        }];
        let (chat, stored) = build_in("111", &msg);
        let photo = Kind::Photo {
            url: Some(hd.into()),
            width: 1200,
            height: 900,
        };
        assert_eq!((chat.kind.clone(), chat.id.as_str()), (photo, "7101"));
        assert_eq!(chat.fallback_urls, [href, thumb]);
        assert_eq!(chat.quote.as_ref().unwrap().text, "xin chao");
        assert_eq!(chat.mentions[0].uid, "111");
        let decoded = olaz_wire::decode_stored_message(&stored).unwrap();
        assert_eq!(decoded.fallback_urls, chat.fallback_urls);

        // Android leaves its own path of the photo as the text; a caption beside it stays.
        let path = "content://media/external/images/media/132";
        assert_eq!(
            build(&plain_message(3, path, Some(attach.clone()))).text,
            ""
        );
        let captioned = SyncAttach {
            description: Some("Hồ Tây".into()),
            ..attach.clone()
        };
        assert_eq!(
            build(&plain_message(3, path, Some(captioned))).text,
            "Hồ Tây"
        );
        // A message stored before that is read without it.
        let old = String::from_utf8(stored.raw_json_data.clone()).unwrap();
        let mut old: serde_json::Value = serde_json::from_str(&old).unwrap();
        old["text"] = json!(path);
        let old = olaz_wire::StoredMessage {
            raw_json_data: serde_json::to_vec(&old).unwrap(),
            ..stored
        };
        assert_eq!(olaz_wire::decode_stored_message(&old).unwrap().text, "");

        // Text (0) with a typed attach takes the attach's type.
        let typed = build(&plain_message(0, "", Some(attach)));
        assert!(matches!(typed.kind, Kind::Photo { .. }));
    }

    #[test]
    fn chat_info_is_a_system_line() {
        let text = "Thành viên A rời khỏi cộng đồng.";
        let (chat, stored) = build_in("g123", &plain_message(20, text, None));
        assert_eq!((chat.kind, chat.text.as_str()), (Kind::System, text));
        assert_eq!(stored.kind_tag, "system");
        let params = r#"{"msg":{"vi":"%1$s đã rời nhóm.","en":"%1$s left."},"highLightsV2":[{"dpn":"Thành viên B"}]}"#;
        let chat = build(&attach_message(20, "", "", params, ""));
        assert_eq!(
            (chat.kind, chat.text.as_str()),
            (Kind::System, "Thành viên B đã rời nhóm.")
        );
        assert_eq!(build(&plain_message(0, "xin chào", None)).kind, Kind::Text);
        // Delete and undo markers and messages without a time are not imported.
        let mut msg = plain_message(33, "x", None);
        let at = |msg: &SyncMessage| std::panic::catch_unwind(|| build(msg)).is_ok();
        assert!(!at(&msg));
        (msg.msg_type, msg.timestamp) = (0, 0);
        assert!(!at(&msg));
    }

    /// Port of `sync2ZinstantWithoutPcItemBuildsInfoLine`.
    #[test]
    fn zinstant_without_pc_item_is_an_info_line() {
        let created = "Bạn tạo nhắc hẹn mới Họp nhóm – Thứ hai, 2 Tháng 3 lúc 9:05";
        let reminder = r#"{"type":3,"customMsg":{"msg":{"vi":"%1$s tạo %2$s"},"highLightsV2":[{"dpn":"Bạn"}]},"item":{}}"#;
        for msg_type in WEBCONTENT {
            let chat = build(&attach_message(msg_type, created, "", reminder, ""));
            assert_eq!((chat.kind, chat.text.as_str()), (Kind::System, created));
        }
        let friend = r#"{"type":5,"customMsg":"{\"msg\":{\"vi\":\"%1$s vừa kết bạn với %2$s\"},\"highLightsV2\":[{\"dpn\":\"Bạn\"},{\"dpn\":\"Thành viên A\"}]}","item":{}}"#;
        let chat = build(&attach_message(24, "", "", friend, ""));
        assert_eq!(chat.text, "Bạn vừa kết bạn với Thành viên A");

        let kind =
            |action: &str, params: &str| build(&attach_message(24, "Thẻ", action, params, "")).kind;
        assert_eq!(
            kind(
                "",
                r#"{"pcItem":{},"customMsg":{"msg":{"vi":"x"}},"item":{}}"#
            ),
            Kind::Text
        );
        assert_eq!(kind("", r#"{"type":3,"item":{}}"#), Kind::Text);
        assert_eq!(kind("", ""), Kind::Text);
        for none in ["null", r#""""#] {
            let params = format!(r#"{{"pcItem":{none},"customMsg":{{"msg":{{"vi":"x"}}}}}}"#);
            assert_eq!(kind("", &params), Kind::System);
        }

        let link = "https://zinst-stc.zadn.vn/static/3m/11845/20261222/abc";
        let bank = r#"{"type":0,"layoutType":2,"customMsg":{"msg":{"vi":"[Tài khoản ngân hàng]"}}"#;
        let with_link = format!(r#"{bank},"item":{{"data_url":"{link}"}}}}"#);
        let card = Kind::BankCard { url: link.into() };
        assert_eq!(kind("zinstant.bankcard", &with_link), card);
        assert_eq!(
            kind("zinstant.bankcard", &format!("{bank}}}")),
            Kind::System
        );
    }

    /// Port of `sync2ZinstantReminderLineGetsViewButton`.
    #[test]
    fn a_group_reminder_line_opens_the_reminder() {
        let text = "Nhắc hẹn: Họp nhóm – Thứ hai, 2 Tháng 3 lúc 9:05";
        let params = |action: &str| {
            format!(
                r#"{{"type":1,"customMsg":{{"msg":{{"vi":"x"}},"actions":[{action}]}},"item":{{}}}}"#
            )
        };
        let event = params(
            r#"{"actionType":"action.open.calendar.event","actionData":"{\"eventId\":\"7401\"}"}"#,
        );
        let topic = params(
            r#"{"actionType":"action.open.grouptopic.detail","actionData":{"topicId":"7402"}}"#,
        );
        for (params, reference) in [
            (&event, "reminder:open:7401"),
            (&topic, "reminder:open:7402"),
        ] {
            let (chat, stored) = build_in("g123", &attach_message(24, text, "", params, ""));
            let notice = Kind::Notice {
                symbol: "alarm".into(),
                text: text.into(),
            };
            assert_eq!((&chat.kind, stored.kind_tag.as_str()), (&notice, "notice"));
            assert_eq!(chat.card_buttons[0].r#ref, reference);
            let decoded = olaz_wire::decode_stored_message(&stored).unwrap();
            assert_eq!(decoded.card_buttons, chat.card_buttons);
        }
        let create = params(r#"{"actionType":"action.group.create.reminder"}"#);
        for (conv, params) in [("555", &event), ("g123", &create)] {
            let chat = build_in(conv, &attach_message(24, text, "", params, "")).0;
            assert_eq!((chat.kind, chat.card_buttons.len()), (Kind::System, 0));
        }
    }

    /// Port of `sync2InfoTemplateFillsDatesAndFallsBack`.
    #[test]
    fn info_templates_fill_dates_and_fall_back() {
        let line = |title: &str, custom: &str| {
            let zinstant = format!(r#"{{"type":1,"customMsg":{custom},"item":{{}}}}"#);
            let text = build(&attach_message(24, "", "", &zinstant, title)).text;
            assert_eq!(build(&attach_message(20, "", "", custom, title)).text, text);
            text
        };
        let dated = r#"{"msg":{"vi":"Nhắc hẹn: %1$s - %2$s"},"highLightsV2":[{"dpn":"Họp nhóm"},{"dpn":"","ts":1772417100000}]}"#;
        assert_eq!(
            line("", dated),
            "Nhắc hẹn: Họp nhóm - Thứ Hai, 02 Tháng 03, 2026 lúc 09:05"
        );
        let partial = r#"{"msg":{"vi":"%1$s tạo  %2$s"},"highLightsV2":[{"dpn":"Thành viên A"}]}"#;
        assert_eq!(line("Tiêu đề thẻ", partial), "Tiêu đề thẻ");
        assert_eq!(line("", partial), "Thành viên A tạo");
        for custom in [
            r#"{"msg":{"vi":"%1$s 100% %1$s"},"highLightsV2":[{"dpn":"A"}]}"#,
            r#"{"msg":{"vi":"%1$s 100% A"},"highLightsV2":[],"highLights":[{"dpn":"A"}]}"#,
            r#"{"msg":"{\"en\":\"A 100% %1$s\"}","highLightsV2":[{"dpn":"A"}]}"#,
        ] {
            assert_eq!(line("", custom), "A 100% A");
        }
    }

    /// Port of `infoLineDateMatchesOfficialFormat`.
    #[test]
    fn dates_read_as_on_zalo_pc() {
        let clock = Clock {
            now_ms: 1_796_014_800_000,
            utc_offset_secs: HANOI,
        }; // 2026-11-30 12:00
        for (ms, text) in [
            (1_795_739_100_000, "Thứ Sáu, 27 Tháng 11 lúc 07:25"),
            (1_772_417_100_000, "Thứ Hai, 02 Tháng 03 lúc 09:05"),
            (1_795_280_700_000, "Chủ Nhật, 22 Tháng 11 lúc 00:05"),
            (1_767_200_340_000, "Thứ Tư, 31 Tháng 12, 2025 lúc 23:59"),
            (1_709_139_600_000, "Thứ Năm, 29 Tháng 02, 2024 lúc 00:00"),
        ] {
            assert_eq!(info_line_date(ms, clock), text);
        }
    }
}
