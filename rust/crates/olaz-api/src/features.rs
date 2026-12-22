//! Small account and chat features that had no Rust twin before beta.9 (ADR-033): account privacy
//! (`/api/setting/*`), quick messages (`/api/quickmessage/*`), "Báo xấu" (`abuse-v2`, `reportabuse`), group notes
//! (`/api/board/topic/createv2` type 0) and GIF search / send. Ported from Swift
//! `ZaloAPIService+Privacy`, `+QuickMessage`, `+Report`, `+GroupNote` and `+Gif`; the decisions around
//! them (defaults, Vietnamese texts, error mapping) live in `olaz-core` (`features.rs`).

use std::collections::BTreeMap;

use olaz_json::{int64, string};
use olaz_net::{ApiRequest, Transport};
use serde_json::{Map, Value, json};

use crate::api::{JsonObject, ZaloApi};
use crate::error::ApiError;
use crate::util::{conv_target, data_object, swift_json};

// ------------------------------------------------------------------------------------------------ privacy

/// Privacy keys shown in Settings (official `PrivacySettingsConfig`), in display order. The toggles are 0/1; the
/// pickers are `view_birthday` (0 Không hiện, 1 đầy đủ, 2 ngày tháng), `receive_message` (1 Mọi người, 2 Bạn bè)
/// and `accept_stranger_call` (2 Bạn bè, 4 Bạn bè và người lạ từng liên hệ, 3 Mọi người).
pub const PRIVACY_KEYS: [&str; 10] = [
    "view_birthday",
    "show_online_status",
    "display_seen_status",
    "receive_message",
    "accept_stranger_call",
    "add_friend_via_phone",
    "add_friend_via_qr",
    "add_friend_via_group",
    "add_friend_via_contact",
    "display_on_recommend_friend",
];

/// Keys that read as on (1) when the server leaves them out; the others are left out of the map, so Settings
/// shows them disabled rather than guess.
const PRIVACY_DEFAULT_ON: [&str; 2] = ["show_online_status", "display_seen_status"];

/// Swift `PrivacyKey.value`: a setting comes as a number or a boolean (true = 1).
#[must_use]
pub fn privacy_value(raw: Option<&Value>) -> Option<i64> {
    match raw {
        Some(Value::Bool(b)) => Some(i64::from(*b)),
        other => int64(other),
    }
}

/// Swift `fetchPrivacyAPI` parse: every [`PRIVACY_KEYS`] entry the server sent; a missing online / "Đã xem"
/// setting reads as on (the official default).
#[must_use]
pub fn parse_privacy_settings(data: &JsonObject) -> BTreeMap<String, i64> {
    PRIVACY_KEYS
        .iter()
        .filter_map(|k| {
            let v = privacy_value(data.get(*k))
                .or_else(|| PRIVACY_DEFAULT_ON.contains(k).then_some(1))?;
            Some(((*k).to_owned(), v))
        })
        .collect()
}

// ------------------------------------------------------------------------------------------ quick messages

/// One "Tin nhắn nhanh" item (official `fetchQuickReplyList`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickMessageRow {
    pub id: String,
    pub keyword: String,
    pub text: String,
}

/// Swift `QuickMessage.list(from:)`: `{items: [{id, keyword, message: {title, params}}], version}`; rows
/// without an id or a keyword are skipped.
#[must_use]
pub fn parse_quick_messages(data: &JsonObject) -> Vec<QuickMessageRow> {
    let Some(items) = data.get("items").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|row| {
            let id = string(row.get("id").or_else(|| row.get("itemId")));
            let keyword = string(row.get("keyword"));
            let title = row
                .get("message")
                .and_then(Value::as_object)
                .and_then(|m| m.get("title"));
            let text = string(title.or_else(|| row.get("message")));
            (!id.is_empty() && !keyword.is_empty()).then_some(QuickMessageRow { id, keyword, text })
        })
        .collect()
}

/// Swift `QuickMessage.payload`: official create / update params `{keyword, message: {title, params: ""},
/// type: 0, media: null}` (the keyword trimmed).
#[must_use]
pub fn quick_message_payload(keyword: &str, text: &str) -> Map<String, Value> {
    let mut p = Map::new();
    p.insert("keyword".to_owned(), Value::from(keyword.trim()));
    p.insert("message".to_owned(), json!({"title": text, "params": ""}));
    p.insert("type".to_owned(), Value::from(0));
    p.insert("media".to_owned(), Value::Null);
    p
}

/// Swift `Int64(id) ?? 0` for the item ids the server takes as numbers.
fn item_id(id: &str) -> i64 {
    id.parse().unwrap_or(0)
}

// ----------------------------------------------------------------------------------------------- report

// ------------------------------------------------------------------------------------------- group note

/// Swift `GroupNote.payload` ("Tạo ghi chú", official `createGroupTopicv2` with type 0): a note on the group
/// board, optionally pinned on top.
#[must_use]
pub fn group_note_payload(group_id: &str, text: &str, pin: bool, imei: &str) -> Value {
    json!({
        "grid": olaz_wire::clean_group_id(group_id),
        "type": 0,
        "color": -16_777_216_i64,
        "emoji": "",
        "startTime": -1,
        "duration": -1,
        "params": swift_json(&json!({"title": text})),
        "pinAct": i64::from(pin),
        "repeat": 0,
        "src": -1,
        "imei": imei,
    })
}

// --------------------------------------------------------------------------------------------------- GIF

/// One GIF result (Swift `GifItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GifRow {
    pub id: String,
    pub url: String,
    pub thumb: String,
    pub width: i64,
    pub height: i64,
}

fn first_non_empty(row: &JsonObject, keys: &[&str]) -> String {
    keys.iter()
        .map(|k| string(row.get(*k)))
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}

/// Swift `GifItem.from`: the fields differ between endpoints, so several names are read
/// (official rows: `{id, original|hd|normal|preview: {url, width, height}}`).
#[must_use]
pub fn parse_gif_row(row: &JsonObject) -> Option<GifRow> {
    let nested = |k: &str| row.get(k).and_then(Value::as_object);
    let original = nested("original")
        .or_else(|| nested("hd"))
        .or_else(|| nested("normal"))
        .or_else(|| nested("gif"));
    let small = nested("preview").or_else(|| nested("normal"));
    let flat = first_non_empty(row, &["url", "gifUrl", "gif_url", "href", "link"]);
    let url = if flat.is_empty() {
        string(original.and_then(|o| o.get("url")))
    } else {
        flat
    };
    if url.is_empty() {
        return None;
    }
    let flat_thumb = first_non_empty(row, &["thumb", "thumbUrl", "thumb_url", "still"]);
    let thumb = if flat_thumb.is_empty() {
        string(small.and_then(|s| s.get("url")))
    } else {
        flat_thumb
    };
    let dim = |k: &str| {
        int64(row.get(k).or_else(|| original.and_then(|o| o.get(k))))
            .unwrap_or(200)
            .max(1)
    };
    let id = first_non_empty(row, &["id", "contentId", "content_id"]);
    Some(GifRow {
        id: if id.is_empty() { url.clone() } else { id },
        thumb: if thumb.is_empty() { url.clone() } else { thumb },
        url,
        width: dim("width"),
        height: dim("height"),
    })
}

/// Swift `GifItem.list(from:)`: `data` is the row array, or holds it under `data_list` / `gifs` / `data` /
/// `items` / `list`.
#[must_use]
pub fn parse_gif_rows(resp: &JsonObject) -> Vec<GifRow> {
    let data = resp.get("data");
    let rows = data.and_then(Value::as_array).or_else(|| {
        let d = data.and_then(Value::as_object)?;
        ["data_list", "gifs", "data", "items", "list"]
            .iter()
            .find_map(|k| d.get(*k))
            .and_then(Value::as_array)
    });
    rows.map(|rows| {
        rows.iter()
            .filter_map(Value::as_object)
            .filter_map(parse_gif_row)
            .collect()
    })
    .unwrap_or_default()
}

/// Swift `searchGifAPI` empty-parse log: the shape of `data` only (key names / count), never values.
#[must_use]
pub fn gif_data_shape(resp: &JsonObject) -> String {
    match resp.get("data") {
        Some(Value::Object(d)) => {
            let mut keys: Vec<&String> = d.keys().collect();
            keys.sort();
            format!("dict keys={keys:?}")
        }
        Some(Value::Array(a)) => {
            let mut first: Vec<&String> = a
                .first()
                .and_then(Value::as_object)
                .map(|o| o.keys().collect())
                .unwrap_or_default();
            first.sort();
            format!("array n={} first={first:?}", a.len())
        }
        _ => "none".to_owned(),
    }
}

/// Swift `sendGifAPI` payload (official `sendGif`): `(path, payload)` on the `file` service.
#[must_use]
pub fn gif_send_request(
    conv_id: &str,
    gif: &GifRow,
    client_id: i64,
    ttl_ms: i64,
    imei: &str,
) -> (&'static str, Value) {
    let (is_group, clean) = conv_target(conv_id);
    let mut p = json!({
        "thumb": gif.thumb, "width": gif.width, "height": gif.height, "msg": "", "type": 0,
        "href": gif.url, "contentId": gif.id, "clientId": client_id.to_string(), "imei": imei, "ttl": ttl_ms,
    });
    if let Some(obj) = p.as_object_mut() {
        if is_group {
            obj.insert("grid".to_owned(), Value::from(clean));
            obj.insert("visibility".to_owned(), Value::from(0));
        } else {
            obj.insert("toid".to_owned(), Value::from(clean));
        }
    }
    (
        if is_group {
            "/api/group/gif"
        } else {
            "/api/message/gif"
        },
        p,
    )
}

impl<T: Transport> ZaloApi<T> {
    /// Swift `fetchPrivacyAPI`: `GET auth /api/setting/me`.
    pub async fn fetch_privacy_settings(&self) -> Result<BTreeMap<String, i64>, ApiError> {
        let resp = self.get(ApiRequest::new("auth", "/api/setting/me")).await?;
        Ok(parse_privacy_settings(&data_object(&resp)))
    }

    /// Swift `updatePrivacyAPI`: `GET auth /api/setting/update {key: value}` (official `setSettings` sends only
    /// the changed key, a toggle as 0/1).
    pub async fn update_privacy_setting(&self, key: &str, value: i64) -> Result<(), ApiError> {
        let mut p = Map::new();
        p.insert(key.to_owned(), Value::from(value));
        self.get(ApiRequest::new("auth", "/api/setting/update").payload(Value::Object(p)))
            .await?;
        Ok(())
    }

    /// Swift `fetchQuickMessagesAPI`: `GET quick_message /api/quickmessage/list`.
    pub async fn fetch_quick_messages(&self) -> Result<Vec<QuickMessageRow>, ApiError> {
        let resp = self
            .get(
                ApiRequest::new("quick_message", "/api/quickmessage/list")
                    .payload(json!({"version": 0, "lang": 0, "imei": self.imei()})),
            )
            .await?;
        Ok(parse_quick_messages(&data_object(&resp)))
    }

    /// Swift `createQuickMessageAPI`: `GET quick_message /api/quickmessage/create`.
    pub async fn create_quick_message(&self, keyword: &str, text: &str) -> Result<(), ApiError> {
        let mut p = quick_message_payload(keyword, text);
        p.insert("imei".to_owned(), Value::from(self.imei()));
        self.get(
            ApiRequest::new("quick_message", "/api/quickmessage/create").payload(Value::Object(p)),
        )
        .await?;
        Ok(())
    }

    /// Swift `updateQuickMessageAPI`: `GET quick_message /api/quickmessage/update` (no `imei`, like Swift).
    pub async fn update_quick_message(
        &self,
        id: &str,
        keyword: &str,
        text: &str,
    ) -> Result<(), ApiError> {
        let mut p = quick_message_payload(keyword, text);
        p.insert("itemId".to_owned(), Value::from(item_id(id)));
        self.get(
            ApiRequest::new("quick_message", "/api/quickmessage/update").payload(Value::Object(p)),
        )
        .await?;
        Ok(())
    }

    /// Swift `deleteQuickMessageAPI`: `GET quick_message /api/quickmessage/delete {itemIds}`.
    pub async fn delete_quick_message(&self, id: &str) -> Result<(), ApiError> {
        self.get(
            ApiRequest::new("quick_message", "/api/quickmessage/delete")
                .payload(json!({"itemIds": [item_id(id)]})),
        )
        .await?;
        Ok(())
    }

    /// "Báo xấu": a person goes to `POST profile /api/report/abuse-v2` (official `submitReport`, a form), a
    /// group to the older `/api/social/profile/reportabuse` (official `_sendRequest`, type 14).
    pub async fn report_abuse(
        &self,
        conv_id: &str,
        reason: i64,
        content: &str,
    ) -> Result<(), ApiError> {
        let (is_group, clean) = conv_target(conv_id);
        let content = content.trim();
        if is_group {
            let payload = json!({
                "uidTo": clean, "type": 14, "reason": reason, "content": content, "imei": self.imei(),
            });
            let req = ApiRequest::new("profile", "/api/social/profile/reportabuse");
            self.post(req.payload(payload)).await?;
        } else {
            let payload = json!({
                "idTo": clean, "objId": "person.profile", "reason": reason.to_string(), "content": content,
            });
            let req = ApiRequest::new("profile", "/api/report/abuse-v2");
            self.post_form(req.payload(payload)).await?;
        }
        Ok(())
    }

    /// Swift `createGroupNoteAPI`: `POST group_board /api/board/topic/createv2` (type 0).
    pub async fn create_group_note(
        &self,
        group_id: &str,
        text: &str,
        pin: bool,
    ) -> Result<(), ApiError> {
        self.post(
            ApiRequest::new("group_board", "/api/board/topic/createv2")
                .payload(group_note_payload(group_id, text, pin, &self.imei())),
        )
        .await?;
        Ok(())
    }

    /// Swift `searchGifAPI`: `GET sticker /api/message/giphy/search {keyword, offset, limit}`, or
    /// `giphy/trending {offset, limit, imei}` for an empty query. Returns the raw answer (rows are parsed by
    /// [`parse_gif_rows`]).
    pub async fn search_gifs(
        &self,
        keyword: &str,
        offset: i64,
        limit: i64,
    ) -> Result<JsonObject, ApiError> {
        let q = keyword.trim();
        let req = if q.is_empty() {
            ApiRequest::new("sticker", "/api/message/giphy/trending")
                .payload(json!({"offset": offset, "limit": limit, "imei": self.imei()}))
        } else {
            ApiRequest::new("sticker", "/api/message/giphy/search")
                .payload(json!({"keyword": q, "offset": offset, "limit": limit}))
        };
        self.get(req).await
    }

    /// Official `sendGif`: `POST file /api/message/gif` · `/api/group/gif`, params in the URL. Not a GET: a
    /// GET is repeated on the next host after a timeout and would post the GIF twice.
    pub async fn send_gif(
        &self,
        conv_id: &str,
        gif: &GifRow,
        client_id: i64,
        ttl_ms: i64,
    ) -> Result<(), ApiError> {
        let (path, payload) = gif_send_request(conv_id, gif, client_id, ttl_ms, &self.imei());
        self.post_in_url(ApiRequest::new("file", path).payload(payload))
            .await?;
        Ok(())
    }
}
