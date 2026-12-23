//! Shape-only statistics of one transfer for `engine.log`: how many messages of each type became which kind, and the
//! attach shape of those that end up as text, unsupported or e-card. Never values, ids or text: anything but a short
//! `[A-Za-z0-9._-]` token without a run of 5 digits is masked. Same lines as `SyncShapeStats` in Swift.

use std::collections::{BTreeMap, BTreeSet};

use olaz_json::string;
use serde_json::{Map, Value};

use crate::message::{has_pc_item, object, parse_object_text, wire_msg_type};
use crate::proto::SyncMessage;

/// Shapes logged per table.
const MAX_SHAPES: usize = 40;

/// Message type, kind tag, shape.
type ShapeKey = (i32, String, String);

#[derive(Clone, Copy, Default)]
struct Count {
    total: usize,
    reminder: usize,
    friend: usize,
}

#[derive(Default)]
pub struct ShapeStats {
    kinds: BTreeMap<(i32, String), usize>,
    shapes: BTreeMap<ShapeKey, Count>,
    zinstants: BTreeMap<ShapeKey, Count>,
}

impl ShapeStats {
    /// `built`: kind tag and text of the message it became; `None` when it was not imported.
    pub fn record(&mut self, msg: &SyncMessage, built: Option<(&str, &str)>) {
        let kind = built.map_or("dropped", |(kind, _)| kind).to_owned();
        *self.kinds.entry((msg.msg_type, kind)).or_default() += 1;
        let Some((kind, text)) = built else { return };
        if matches!(msg.msg_type, 24 | 53) {
            bump(&mut self.zinstants, msg, kind, zinstant_shape(msg), text);
        }
        if wire_msg_type(msg.msg_type).is_none() || matches!(kind, "text" | "unsupported" | "ecard")
        {
            bump(&mut self.shapes, msg, kind, shape(msg), text);
        }
    }

    pub fn merge(&mut self, other: Self) {
        for (key, n) in other.kinds {
            *self.kinds.entry(key).or_default() += n;
        }
        for (mine, theirs) in [
            (&mut self.shapes, other.shapes),
            (&mut self.zinstants, other.zinstants),
        ] {
            for (key, n) in theirs {
                let count = mine.entry(key).or_default();
                count.total += n.total;
                count.reminder += n.reminder;
                count.friend += n.friend;
            }
        }
    }

    pub fn log_lines(&self) -> Vec<String> {
        if self.kinds.is_empty() {
            return Vec::new();
        }
        let kinds: Vec<String> = self
            .kinds
            .iter()
            .map(|((msg_type, kind), n)| format!("{msg_type}>{kind}={n}"))
            .collect();
        let mut lines = vec![format!("sync-v2: msg types {}", kinds.join(" "))];
        for (label, table) in [("shape", &self.shapes), ("zinstant", &self.zinstants)] {
            let mut ranked: Vec<_> = table.iter().collect();
            ranked.sort_by_key(|(_, n)| std::cmp::Reverse(n.total)); // stable: ties stay in key order
            for ((msg_type, kind, shape), n) in ranked.iter().take(MAX_SHAPES) {
                lines.push(format!(
                    "sync-v2: msg {label} type={msg_type} kind={kind} n={} reminder={} friend={} {shape}",
                    n.total, n.reminder, n.friend
                ));
            }
            if ranked.len() > MAX_SHAPES {
                lines.push(format!(
                    "sync-v2: msg {label}s shown={MAX_SHAPES} total={}",
                    ranked.len()
                ));
            }
        }
        lines
    }
}

fn bump(
    table: &mut BTreeMap<ShapeKey, Count>,
    msg: &SyncMessage,
    kind: &str,
    shape: String,
    text: &str,
) {
    let count = table
        .entry((msg.msg_type, kind.to_owned(), shape))
        .or_default();
    count.total += 1;
    count.reminder +=
        usize::from(text.starts_with("Nhắc hẹn:") || text.contains("tạo nhắc hẹn mới"));
    count.friend += usize::from(text.contains("vừa kết bạn") || text.contains("Hãy gửi lời chào"));
}

fn token(raw: &str) -> &str {
    let allowed = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    let digits = raw.split(|c: char| !c.is_ascii_digit());
    if raw.is_empty()
        || raw.len() > 48
        || !raw.bytes().all(allowed)
        || digits.into_iter().any(|run| run.len() >= 5)
    {
        "?"
    } else {
        raw
    }
}

fn key_list<'a>(keys: impl IntoIterator<Item = &'a str>) -> String {
    let keys: BTreeSet<&str> = keys.into_iter().map(token).collect();
    if keys.is_empty() {
        return "-".to_owned();
    }
    let shown: Vec<&str> = keys.iter().copied().take(12).collect();
    let more = if keys.len() > 12 { ",…" } else { "" };
    shown.join(",") + more
}

fn keys(object: &Option<Map<String, Value>>) -> String {
    key_list(object.iter().flat_map(|o| o.keys().map(String::as_str)))
}

/// A scalar as a masked token.
fn scalar(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "-".to_owned(),
        Some(Value::Array(_)) => "<arr>".to_owned(),
        Some(Value::Object(_)) => "<obj>".to_owned(),
        value => token(&string(value)).to_owned(),
    }
}

fn content_kind(content: &str) -> &'static str {
    match content.trim().as_bytes().first() {
        None => "none",
        Some(b'{' | b'[') => "json",
        Some(_) => "text",
    }
}

/// The objects of a list field.
fn objects<'a>(parent: &'a Map<String, Value>, key: &str) -> impl Iterator<Item = &'a Value> {
    let list = parent.get(key).and_then(Value::as_array);
    list.into_iter().flatten().filter(|v| v.is_object())
}

fn shape(msg: &SyncMessage) -> String {
    let content = content_kind(&msg.content);
    let Some(attach) = msg.attach() else {
        return format!("attach=0 action=- keys=- ids=- data=- content={content}");
    };
    let action = match attach.action.as_deref().unwrap_or("") {
        "" => "-",
        action => token(action),
    };
    let text = attach.params.as_deref().unwrap_or("");
    let (params_keys, ids, data) = match (text, parse_object_text(text)) {
        ("", _) => ("-".to_owned(), "-".to_owned(), "-".to_owned()),
        (_, None) => ("<nonjson>".to_owned(), "-".to_owned(), "-".to_owned()),
        (_, Some(params)) => {
            let data: Vec<_> = objects(&params, "actions")
                .filter_map(|a| object(a.get("data")))
                .collect();
            (
                key_list(params.keys().map(String::as_str)),
                key_list(objects(&params, "actions").filter_map(|a| a.get("actionId")?.as_str())),
                key_list(data.iter().flat_map(|d| d.keys().map(String::as_str))),
            )
        }
    };
    let attaches = msg.meta.as_ref().map_or(0, |m| m.attaches.len());
    format!(
        "attach={attaches} action={action} keys={params_keys} ids={ids} data={data} content={content}"
    )
}

/// Webcontent params one level down.
fn zinstant_shape(msg: &SyncMessage) -> String {
    let attach = msg.attach();
    let params = attach.and_then(|a| parse_object_text(a.params.as_deref()?));
    let (Some(attach), Some(params)) = (attach, params) else {
        return "params=-".to_owned();
    };
    let custom = object(params.get("customMsg"));
    let list = |keys: [&str; 2]| -> Vec<Value> {
        let find = |c: &Map<String, Value>| keys.iter().find_map(|k| c.get(*k).cloned());
        let found = custom.as_ref().and_then(find);
        found
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
    };
    let highlights = list(["highLightsV2", "highLights"]);
    let actions = list(["actions", "actions"]);
    let either = |a: &Value, x: &str, y: &str| a.get(x).or_else(|| a.get(y)).cloned();
    let types: Vec<Value> = actions
        .iter()
        .filter_map(|a| either(a, "actionType", "actionId"))
        .collect();
    let data: Vec<_> = actions
        .iter()
        .filter_map(|a| object(either(a, "actionData", "data").as_ref()))
        .collect();
    let highlight_keys = highlights
        .iter()
        .filter_map(Value::as_object)
        .flat_map(|h| h.keys().map(String::as_str));
    [
        format!("pc={}", u8::from(has_pc_item(&params))),
        format!("ztype={}", scalar(params.get("type"))),
        format!("layout={}", scalar(params.get("layoutType"))),
        format!("collapse={}", scalar(params.get("collapse"))),
        format!("force={}", scalar(params.get("forceShowMsgInfo"))),
        format!("cmsg={}", keys(&custom)),
        format!(
            "msg={}",
            keys(&custom.as_ref().and_then(|c| object(c.get("msg"))))
        ),
        format!("hl={}", key_list(highlight_keys)),
        format!("act={}", key_list(types.iter().filter_map(Value::as_str))),
        format!(
            "actdata={}",
            key_list(data.iter().flat_map(|d| d.keys().map(String::as_str)))
        ),
        format!("item={}", keys(&object(params.get("item")))),
        format!("content={}", content_kind(&msg.content)),
        format!(
            "title={}",
            u8::from(attach.title.as_ref().is_some_and(|t| !t.is_empty()))
        ),
    ]
    .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::tests::{attach_message, plain_message};

    /// Ports of `syncShapeStatsLogShapesOnly` and `syncShapeStatsLogZinstantShapes`.
    #[test]
    fn logs_shapes_never_values() {
        let text = "Nhắc hẹn: Họp nhóm – Thứ hai, 2 Tháng 3 lúc 9:05";
        let params = r#"{"actions":[{"actionId":"action.open.reminder","data":"{\"eventId\":\"7301\",\"secret\":\"v\"}"}],"previewTxt":"Họp nhóm"}"#;
        let reminder = attach_message(99, text, "show.profile", params, "");
        let photo = plain_message(3, "", None);
        let mut stats = ShapeStats::default();
        stats.record(&reminder, Some(("text", text)));
        stats.record(&photo, Some(("photo", "")));
        stats.record(&photo, None);
        let mut more = ShapeStats::default();
        more.record(&reminder, Some(("text", text)));
        more.record(
            &plain_message(0, "xin chào", None),
            Some(("text", "xin chào")),
        );
        stats.merge(more);
        assert_eq!(
            stats.log_lines(),
            [
                "sync-v2: msg types 0>text=1 3>dropped=1 3>photo=1 99>text=2",
                "sync-v2: msg shape type=99 kind=text n=2 reminder=2 friend=0 attach=1 action=show.profile \
             keys=actions,previewTxt ids=action.open.reminder data=eventId,secret content=text",
                "sync-v2: msg shape type=0 kind=text n=1 reminder=0 friend=0 attach=0 action=- keys=- ids=- data=- \
             content=text",
            ]
        );

        let line = |msg: &SyncMessage, kind: &str, text: &str| {
            let mut stats = ShapeStats::default();
            stats.record(msg, Some((kind, text)));
            stats.log_lines().join("\n")
        };
        // Odd tokens are masked, so a value cannot pass as an "action".
        let odd = attach_message(99, "{}", "Thành viên A 0900000000", "not json", "");
        assert!(line(&odd, "unsupported", "").contains(
            "type=99 kind=unsupported n=1 reminder=0 friend=0 attach=1 action=? keys=<nonjson> ids=- data=- content=json"
        ));

        let params = r#"{"type":3,"layoutType":1,"collapse":true,"customMsg":"{\"msg\":{\"vi\":\"%1$s\",\"en\":\"x\"},\"highLightsV2\":[{\"uid\":\"123456789\",\"dpn\":\"Bạn\",\"ts\":1760000000000}],\"actions\":[{\"actionType\":\"action.open.calendar.event\",\"actionData\":\"{\\\"entry\\\":1,\\\"eventId\\\":\\\"7401\\\"}\"}]}","item":{"layout":"Họp nhóm"}}"#;
        let zinstant = line(&attach_message(24, text, "", params, ""), "text", text);
        assert!(zinstant.contains(
            "msg zinstant type=24 kind=text n=1 reminder=1 friend=0 pc=0 ztype=3 layout=1 collapse=true force=- \
             cmsg=actions,highLightsV2,msg msg=en,vi hl=dpn,ts,uid act=action.open.calendar.event \
             actdata=entry,eventId item=layout content=text title=0"
        ), "{zinstant}");
        let null_pc = r#"{"type":2,"pcItem":null,"customMsg":{"msg":{"vi":"x"}}}"#;
        let null_pc = line(
            &attach_message(24, "", "", null_pc, "Tiêu đề"),
            "system",
            "",
        );
        assert!(null_pc.ends_with(
            "pc=0 ztype=2 layout=- collapse=- force=- cmsg=msg msg=vi hl=- act=- actdata=- item=- content=none title=1"
        ));
        for leaked in [
            "123456789",
            "Bạn",
            "7401",
            "Họp nhóm",
            "1760000000000",
            "7301",
            "G_SENDER",
        ] {
            assert!(
                !(zinstant.clone() + &stats.log_lines().concat()).contains(leaked),
                "{leaked}"
            );
        }
    }
}
