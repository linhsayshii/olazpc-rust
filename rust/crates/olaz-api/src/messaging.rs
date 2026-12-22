//! Sending and acting on messages (Swift "Messaging, Quote, Typing, Seen, Reaction, Delete,
//! Recall" section).

use olaz_json::string;
use olaz_net::{ApiRequest, Transport};
use olaz_wire::{Mention, strip_user_prefix};
use serde_json::{Map, Value, json};

use crate::api::{SendMessageResult, ZaloApi};
use crate::error::ApiError;
use crate::util::{conv_target, parse_i64, swift_json};

/// Official `DEST_TYPING.USER` (`PAGE` = 5 is for official accounts).
const TYPING_DEST_USER: i64 = 3;

/// A built request: service, path and the (unencrypted) params object.
#[derive(Debug, Clone, PartialEq)]
pub struct CallSpec {
    pub service: String,
    pub path: String,
    pub payload: Value,
}

/// Arguments of [`ZaloApi::send_text`] (Swift `sendTextAPI` parameters).
#[derive(Debug, Clone, Default)]
pub struct SendTextArgs<'a> {
    pub conv_id: &'a str,
    pub text: &'a str,
    /// Client id; an unparsable value falls back to a fresh `nextClientId`.
    pub cli_msg_id: &'a str,
    pub quote_msg_id: Option<&'a str>,
    pub quote_cli_msg_id: Option<&'a str>,
    pub quote_owner_id: Option<&'a str>,
    pub quote_text: Option<&'a str>,
    pub quote_ts_ms: Option<i64>,
    /// `qmsgType` and `qmsgAttach` ([`olaz_wire::quote_body`]); a text message when absent.
    pub quote_type: Option<i64>,
    pub quote_attach: Option<&'a str>,
    /// "Tin nhắn tự xóa" lifetime of the quoted message.
    pub quote_ttl_ms: i64,
    pub mentions: &'a [Mention],
    /// Rich text: the official `textProperties` JSON (`{"styles":[…],"ver":0}`), sent with the message as is.
    pub text_properties: Option<&'a str>,
    /// "Tin nhắn tự xóa": lifetime in ms (0 = kept), the conversation's setting.
    pub ttl: i64,
    /// "Quan trọng" (1) / "Khẩn cấp" (2): sent as `metaData: {urgency}`.
    pub urgency: i64,
}

/// Owned counterpart of [`SendTextArgs`] for async callers (e.g. `olaz-core` effects).
///
/// `Debug` is shape-only (ADR-008): message body, quote text, and style payloads are redacted.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SendTextParams {
    pub conv_id: String,
    pub text: String,
    pub cli_msg_id: String,
    pub quote_msg_id: Option<String>,
    pub quote_cli_msg_id: Option<String>,
    pub quote_owner_id: Option<String>,
    pub quote_text: Option<String>,
    pub quote_ts_ms: Option<i64>,
    pub quote_type: Option<i64>,
    pub quote_attach: Option<String>,
    pub quote_ttl_ms: i64,
    pub mentions: Vec<Mention>,
    pub text_properties: Option<String>,
    pub ttl: i64,
    pub urgency: i64,
}

impl SendTextParams {
    /// Borrows this request as [`SendTextArgs`] for [`ZaloApi::send_text`].
    #[must_use]
    pub fn as_args(&self) -> SendTextArgs<'_> {
        SendTextArgs {
            conv_id: &self.conv_id,
            text: &self.text,
            cli_msg_id: &self.cli_msg_id,
            quote_msg_id: self.quote_msg_id.as_deref(),
            quote_cli_msg_id: self.quote_cli_msg_id.as_deref(),
            quote_owner_id: self.quote_owner_id.as_deref(),
            quote_text: self.quote_text.as_deref(),
            quote_ts_ms: self.quote_ts_ms,
            quote_type: self.quote_type,
            quote_attach: self.quote_attach.as_deref(),
            quote_ttl_ms: self.quote_ttl_ms,
            mentions: &self.mentions,
            text_properties: self.text_properties.as_deref(),
            ttl: self.ttl,
            urgency: self.urgency,
        }
    }
}

impl std::fmt::Debug for SendTextParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SendTextParams")
            .field("has_quote", &self.quote_msg_id.is_some())
            .field("mentions_count", &self.mentions.len())
            .field("has_text_properties", &self.text_properties.is_some())
            .field("ttl", &self.ttl)
            .field("urgency", &self.urgency)
            .finish()
    }
}

pub(crate) fn mention_info(mentions: &[Mention]) -> Value {
    let objs: Vec<Value> = mentions
        .iter()
        .map(|m| {
            json!({
                "uid": if m.is_all { "-1".to_owned() } else { strip_user_prefix(&m.uid) },
                "pos": m.pos,
                "len": m.len,
                "type": if m.is_all { 1 } else { 0 },
            })
        })
        .collect();
    Value::String(swift_json(&Value::Array(objs)))
}

pub(crate) fn insert(payload: &mut Value, key: &str, value: Value) {
    if let Some(obj) = payload.as_object_mut() {
        obj.insert(key.to_owned(), value);
    }
}

/// The server's `msgId` of a send answer; the client id stands in until the echo brings it.
pub(crate) fn sent_result(
    resp: &Map<String, Value>,
    client_id: i64,
    ts_ms: i64,
) -> SendMessageResult {
    let cli_msg_id = client_id.to_string();
    let msg_id = string(resp.get("data").and_then(|d| d.get("msgId")));
    SendMessageResult {
        msg_id: if msg_id.is_empty() {
            cli_msg_id.clone()
        } else {
            msg_id
        },
        cli_msg_id,
        ts_ms,
    }
}

/// Owned parameters for [`ZaloApi::send_contact_card`] (Swift `sendContactCardAPI`).
///
/// `Debug` is shape-only (ADR-008): conversation id, contact uid, and phone number are redacted.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SendContactCardParams {
    pub conv_id: String,
    pub card_uid: String,
    pub phone: Option<String>,
    /// Client id; when `None`, [`ZaloApi::send_contact_card`] allocates a fresh `next_client_id`.
    pub client_id: Option<i64>,
    /// The conversation's auto-delete lifetime (0 = off).
    pub ttl_ms: i64,
}

impl std::fmt::Debug for SendContactCardParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SendContactCardParams")
            .field(
                "has_phone",
                &self.phone.as_deref().is_some_and(|p| !p.is_empty()),
            )
            .field("has_client_id", &self.client_id.is_some())
            .finish()
    }
}

/// Pure request builder for Swift `sendContactCardAPI`.
#[must_use]
pub fn build_send_contact_card_request(
    conv_id: &str,
    card_uid: &str,
    phone: Option<&str>,
    client_id: i64,
    ttl_ms: i64,
    imei: &str,
) -> CallSpec {
    let (is_group, clean_id) = conv_target(conv_id);
    let mut payload = json!({
        "contactId": strip_user_prefix(card_uid),
        "clientId": client_id,
        "ttl": ttl_ms,
        "imei": imei,
    });
    if let Some(p) = phone.filter(|p| !p.is_empty()) {
        insert(&mut payload, "phone", Value::from(p));
    }
    let (service, path) = if is_group {
        insert(&mut payload, "grid", Value::from(clean_id));
        insert(&mut payload, "visibility", Value::from(0));
        ("group", "/api/group/contact")
    } else {
        insert(&mut payload, "toId", Value::from(clean_id));
        ("chat", "/api/message/contact")
    };
    CallSpec {
        service: service.to_owned(),
        path: path.to_owned(),
        payload,
    }
}

/// Inputs of [`build_recall_message_request`].
#[derive(Debug, Clone)]
pub struct RecallParams<'a> {
    pub conv_id: &'a str,
    pub msg_id: &'a str,
    pub cli_msg_id: &'a str,
    pub client_id: i64,
    pub is_e2ee: bool,
    pub imei: &'a str,
    /// Swift default 0.
    pub visibility: i64,
    /// Swift default 3.
    pub dest_type: i64,
}

impl<'a> RecallParams<'a> {
    pub fn new(
        conv_id: &'a str,
        msg_id: &'a str,
        cli_msg_id: &'a str,
        client_id: i64,
        is_e2ee: bool,
        imei: &'a str,
    ) -> Self {
        Self {
            conv_id,
            msg_id,
            cli_msg_id,
            client_id,
            is_e2ee,
            imei,
            visibility: 0,
            dest_type: 3,
        }
    }
}

/// Swift `buildRecallMessageRequest`: the four recall routes (1-1/group x plain/E2EE).
pub fn build_recall_message_request(p: &RecallParams<'_>) -> CallSpec {
    let (is_group, clean_id) = conv_target(p.conv_id);
    let undo = if p.cli_msg_id.is_empty() {
        p.msg_id
    } else {
        p.cli_msg_id
    };
    let mut payload = json!({
        "msgId": p.msg_id,
        "clientId": p.client_id,
        "cliMsgIdUndo": undo,
    });
    if is_group {
        insert(&mut payload, "grid", Value::from(clean_id));
        insert(&mut payload, "visibility", Value::from(p.visibility));
        insert(&mut payload, "imei", Value::from(p.imei));
        let (service, path) = if p.is_e2ee {
            ("group_e2e", "/api/e2ee/pc/group/undoMsg")
        } else {
            ("group", "/api/group/undomsg")
        };
        return CallSpec {
            service: service.to_owned(),
            path: path.to_owned(),
            payload,
        };
    }
    insert(&mut payload, "toid", Value::from(clean_id));
    if p.is_e2ee {
        insert(&mut payload, "destType", Value::from(p.dest_type));
        return CallSpec {
            service: "chat_e2e".to_owned(),
            path: "/api/e2ee/pc/message/undo".to_owned(),
            payload,
        };
    }
    CallSpec {
        service: "chat".to_owned(),
        path: "/api/message/undo".to_owned(),
        payload,
    }
}

/// Inputs of [`build_reaction_request`].
#[derive(Debug, Clone)]
pub struct ReactionParams<'a> {
    pub conv_id: &'a str,
    pub msg_id: &'a str,
    pub cli_msg_id: &'a str,
    pub r_icon: &'a str,
    pub r_type: i64,
    pub msg_type: i64,
    pub client_id: i64,
    pub imei: &'a str,
}

/// Swift `ReactionRequestSpec`.
#[derive(Debug, Clone, PartialEq)]
pub struct ReactionRequestSpec {
    pub call: CallSpec,
    pub client_id: i64,
}

/// Swift `buildReactionRequest`. The inner `message` JSON string keeps `/` unescaped (Swift
/// `.withoutEscapingSlashes`), which the server needs for icons like `/-heart`.
pub fn build_reaction_request(p: &ReactionParams<'_>) -> ReactionRequestSpec {
    let (is_group, clean_id) = conv_target(p.conv_id);
    let g_msg: Value = match parse_i64(p.msg_id) {
        Some(n) => Value::from(n),
        None => Value::from(p.msg_id),
    };
    let c_msg = parse_i64(p.cli_msg_id)
        .or_else(|| parse_i64(p.msg_id))
        .unwrap_or(p.client_id);
    let inner = json!({
        "rMsg": [{"gMsgID": g_msg, "cMsgID": c_msg, "msgType": p.msg_type}],
        "rIcon": p.r_icon,
        "rType": p.r_type,
        "source": 6,
    });
    let inner_str = serde_json::to_string(&olaz_net::canonical_json(&inner))
        .unwrap_or_else(|_| "{}".to_owned());
    let path = if is_group {
        "/api/group/reaction"
    } else {
        "/api/message/reaction"
    };
    let mut payload = json!({
        "react_list": [{"message": inner_str, "clientId": p.client_id}],
    });
    if is_group {
        insert(&mut payload, "grid", Value::from(clean_id));
        insert(&mut payload, "imei", Value::from(p.imei));
    } else {
        insert(&mut payload, "toid", Value::from(clean_id));
    }
    ReactionRequestSpec {
        call: CallSpec {
            service: "reaction".to_owned(),
            path: path.to_owned(),
            payload,
        },
        client_id: p.client_id,
    }
}

impl<T: Transport> ZaloApi<T> {
    /// Swift `sendTextAPI`: plain text, optionally a quote/reply and @mentions (groups only).
    ///
    /// Official routes:
    /// - Quote: `/api/message/quote` (1-1) or `/api/group/quote` (group, carries `mentionInfo` when present);
    ///   if the server did not take that call, falls back to the non-quote route.
    /// - Group with non-empty `mentions`: `sendMentionMessage` (cmd 11198) -> `POST group /api/group/mention`
    ///   with `{grid, message, clientId, mentionInfo, language: "vi", visibility: 0, ttl}` plus optional
    ///   `textProperties` and `metaData: {urgency}` (no `imei`).
    /// - Group without `mentions`: `sendZText` (cmd 11163) -> `POST group /api/group/sendmsg`.
    /// - 1-1 without quote: `sendZText` (cmd 11151) -> `POST chat /api/message/sms`.
    pub async fn send_text(&self, a: &SendTextArgs<'_>) -> Result<SendMessageResult, ApiError> {
        let (is_group, clean_id) = conv_target(a.conv_id);
        let cli_int = parse_i64(a.cli_msg_id).unwrap_or_else(|| self.client().next_client_id());
        let q_msg_int = a
            .quote_msg_id
            .and_then(|q| parse_i64(q.trim()))
            .filter(|n| *n != 0);
        let mention_str = (is_group && !a.mentions.is_empty()).then(|| mention_info(a.mentions));
        let imei = self.imei();
        let service = if is_group { "group" } else { "chat" };

        let mut resp: Option<Map<String, Value>> = None;
        if let Some(q_msg) = q_msg_int {
            // The wire names my own messages "0".
            let owner = a
                .quote_owner_id
                .map(strip_user_prefix)
                .filter(|o| !matches!(o.as_str(), "" | "0"))
                .unwrap_or_else(|| {
                    let account = self.client().account();
                    strip_user_prefix(&account.map(|acc| acc.user_id).unwrap_or_default())
                });
            let q_cli = a.quote_cli_msg_id.and_then(parse_i64).unwrap_or(q_msg);
            let q_ts = a.quote_ts_ms.unwrap_or_else(|| self.now_ms());
            let mut payload = json!({
                "message": a.text,
                "clientId": cli_int,
                "qmsgOwner": owner,
                "qmsgId": q_msg,
                "qmsgCliId": q_cli,
                "qmsgType": a.quote_type.unwrap_or(1),
                "qmsg": a.quote_text.unwrap_or(""),
                "qmsgTs": q_ts,
                "qmsgTTL": a.quote_ttl_ms,
                "ttl": a.ttl,
                "zsource": 101,
                "imei": imei,
            });
            if let Some(tp) = a.text_properties.filter(|t| !t.is_empty()) {
                insert(&mut payload, "textProperties", Value::from(tp));
            }
            if a.urgency > 0 {
                insert(&mut payload, "metaData", json!({"urgency": a.urgency}));
            }
            if is_group {
                insert(&mut payload, "grid", Value::from(clean_id.clone()));
                insert(&mut payload, "visibility", Value::from(0));
                insert(&mut payload, "language", Value::from("vi"));
                insert(
                    &mut payload,
                    "qmsgAttach",
                    Value::from(a.quote_attach.unwrap_or("{}")),
                );
                if let Some(m) = &mention_str {
                    insert(&mut payload, "mentionInfo", m.clone());
                }
            } else {
                insert(&mut payload, "toid", Value::from(clean_id.clone()));
                if let Some(attach) = a.quote_attach {
                    insert(&mut payload, "qmsgAttach", Value::from(attach));
                }
            }
            let path = if is_group {
                "/api/group/quote"
            } else {
                "/api/message/quote"
            };
            resp = match self
                .post(ApiRequest::new(service, path).payload(payload))
                .await
            {
                Ok(r) => Some(r),
                // The reply may be out already: the plain route would post the text a second time.
                Err(ApiError::Net(e)) if !e.is_safe_to_resend() => return Err(e.into()),
                Err(_) => None,
            };
        }

        let resp = match resp {
            Some(r) => r,
            None => {
                let (path, payload) = if is_group {
                    if let Some(m) = mention_str {
                        // Official `sendMentionMessage` (cmd 11198):
                        // {grid, message, clientId, mentionInfo, language, visibility}
                        // + buildParams (textProperties, metaData) + w.f (ttl).
                        let mut payload = Map::new();
                        payload.insert("grid".to_owned(), Value::from(clean_id));
                        payload.insert("message".to_owned(), Value::from(a.text));
                        payload.insert("clientId".to_owned(), Value::from(cli_int));
                        payload.insert("mentionInfo".to_owned(), m);
                        payload.insert("language".to_owned(), Value::from("vi"));
                        payload.insert("visibility".to_owned(), Value::from(0));
                        if let Some(tp) = a.text_properties.filter(|t| !t.is_empty()) {
                            payload.insert("textProperties".to_owned(), Value::from(tp));
                        }
                        if a.urgency > 0 {
                            payload.insert("metaData".to_owned(), json!({"urgency": a.urgency}));
                        }
                        payload.insert("ttl".to_owned(), Value::from(a.ttl));
                        ("/api/group/mention", Value::Object(payload))
                    } else {
                        let mut payload = json!({
                            "message": a.text,
                            "clientId": cli_int,
                            "imei": imei,
                            "ttl": a.ttl,
                            "grid": clean_id,
                            "visibility": 0,
                        });
                        if let Some(tp) = a.text_properties.filter(|t| !t.is_empty()) {
                            insert(&mut payload, "textProperties", Value::from(tp));
                        }
                        if a.urgency > 0 {
                            insert(&mut payload, "metaData", json!({"urgency": a.urgency}));
                        }
                        ("/api/group/sendmsg", payload)
                    }
                } else {
                    let mut payload = json!({
                        "message": a.text,
                        "clientId": cli_int,
                        "imei": imei,
                        "ttl": a.ttl,
                        "toid": clean_id,
                    });
                    if let Some(tp) = a.text_properties.filter(|t| !t.is_empty()) {
                        insert(&mut payload, "textProperties", Value::from(tp));
                    }
                    if a.urgency > 0 {
                        insert(&mut payload, "metaData", json!({"urgency": a.urgency}));
                    }
                    ("/api/message/sms", payload)
                };
                self.post(ApiRequest::new(service, path).payload(payload))
                    .await?
            }
        };

        Ok(sent_result(&resp, cli_int, self.now_ms()))
    }

    /// Swift `sendTypingAPI` (errors are ignored, like Swift's `try?`). `destType` is the official
    /// `DEST_TYPING.USER`: with 0 the peer shows no typing indicator.
    pub async fn send_typing(&self, conv_id: &str) {
        let (is_group, clean_id) = conv_target(conv_id);
        let imei = self.imei();
        let (service, path, payload) = if is_group {
            (
                "group",
                "/api/group/typing",
                json!({"grid": clean_id, "imei": imei}),
            )
        } else {
            (
                "chat",
                "/api/message/typing",
                json!({"toid": clean_id, "destType": TYPING_DEST_USER, "imei": imei}),
            )
        };
        let _ = self
            .post(ApiRequest::new(service, path).payload(payload))
            .await;
    }

    /// Official `sendSeen` (`seenv2`, `ack_seen.v2_enable` defaults to on): one `msgInfos.data` entry
    /// `{cmi, gmi, si, di, mt, st, at, cmd, ts}` for the newest incoming message; `imei` on both paths.
    /// Empty ids are a no-op. Returns the server `error_code` (or `None` when nothing was sent or the
    /// request failed) for a shape-only log line.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_seen(
        &self,
        conv_id: &str,
        msg_id: &str,
        cli_msg_id: &str,
        sender_id: &str,
        my_uid: &str,
        msg_type: &str,
        ts_ms: i64,
    ) -> Option<Result<i64, ApiError>> {
        let (is_group, clean_id) = conv_target(conv_id);
        let trimmed = msg_id.trim();
        if clean_id.is_empty() || trimmed.is_empty() {
            return None;
        }
        let cmi = if cli_msg_id.trim().is_empty() {
            trimmed
        } else {
            cli_msg_id.trim()
        };
        let si = {
            let s = olaz_wire::strip_user_prefix(sender_id.trim());
            if s.is_empty() { clean_id.clone() } else { s }
        };
        // Official: `di` is the group id, else `idTo` when it differs from the sender, else "0".
        let di = if is_group {
            clean_id.clone()
        } else if !my_uid.is_empty() && my_uid != si {
            my_uid.to_owned()
        } else {
            "0".to_owned()
        };
        let entry = json!({
            "cmi": cmi,
            "gmi": trimmed,
            "si": si,
            "di": di,
            "mt": if msg_type.is_empty() { "webchat" } else { msg_type },
            "st": -1,
            "at": -1,
            "cmd": -1,
            "ts": if ts_ms > 0 { ts_ms } else { -1 },
        });
        let data = json!([entry]);
        let infos = if is_group {
            json!({"data": data, "grid": clean_id})
        } else {
            json!({"data": data, "senderId": clean_id})
        };
        let mut payload = json!({"msgInfos": swift_json(&infos)});
        insert(&mut payload, "imei", Value::from(self.imei()));
        let (service, path) = if is_group {
            ("group", "/api/group/seenv2")
        } else {
            ("chat", "/api/message/seenv2")
        };
        Some(
            self.post(ApiRequest::new(service, path).payload(payload))
                .await
                .map(|resp| olaz_json::int64(resp.get("error_code")).unwrap_or(0)),
        )
    }

    /// Who has received / seen messages in `conv_id` (official `getStatusMsg`): the newest message id each
    /// member has seen and has received. Groups ask for `member_ids`; a 1-1 chat asks for the peer only.
    pub async fn fetch_message_status(
        &self,
        conv_id: &str,
        member_ids: &[String],
    ) -> Result<Vec<MessageStatusEntry>, ApiError> {
        let (is_group, clean_id) = conv_target(conv_id);
        if clean_id.is_empty() {
            return Ok(Vec::new());
        }
        let (service, path, data) = if is_group {
            (
                "group",
                "/api/group/getStatusMsg",
                json!([{"tId": clean_id, "ids": member_ids}]),
            )
        } else {
            (
                "chat",
                "/api/message/getStatusMsg",
                json!([{"tId": clean_id}]),
            )
        };
        let payload = json!({"param": swift_json(&json!({"data": data}))});
        let resp = self
            .post(ApiRequest::new(service, path).payload(payload))
            .await?;
        Ok(parse_message_status(&Value::Object(resp)))
    }

    /// Swift `sendReactionAPI`; returns the client id used.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_reaction(
        &self,
        conv_id: &str,
        msg_id: &str,
        cli_msg_id: &str,
        r_icon: &str,
        r_type: i64,
        msg_type: i64,
        client_id: Option<i64>,
    ) -> Result<i64, ApiError> {
        let client_id = client_id.unwrap_or_else(|| self.client().next_client_id());
        let imei = self.imei();
        let spec = build_reaction_request(&ReactionParams {
            conv_id,
            msg_id,
            cli_msg_id,
            r_icon,
            r_type,
            msg_type,
            client_id,
            imei: &imei,
        });
        self.post(ApiRequest::new(spec.call.service, spec.call.path).payload(spec.call.payload))
            .await?;
        Ok(spec.client_id)
    }

    /// Swift `recallMessageAPI`.
    pub async fn recall_message(
        &self,
        conv_id: &str,
        msg_id: &str,
        cli_msg_id: &str,
        is_e2ee: bool,
    ) -> Result<(), ApiError> {
        let imei = self.imei();
        let spec = build_recall_message_request(&RecallParams::new(
            conv_id,
            msg_id,
            cli_msg_id,
            self.client().next_client_id(),
            is_e2ee,
            &imei,
        ));
        self.post(ApiRequest::new(spec.service, spec.path).payload(spec.payload))
            .await?;
        Ok(())
    }

    fn my_uid(&self) -> String {
        self.client()
            .account()
            .map(|a| a.user_id)
            .unwrap_or_default()
    }

    /// `ownerId` of a message: the wire writes "0" for my own, the official client sends my real uid.
    pub(crate) fn owner_uid(&self, sender_id: &str) -> String {
        match strip_user_prefix(sender_id) {
            s if s.is_empty() || s == "0" => self.my_uid(),
            s => s,
        }
    }

    /// Swift `deleteMessageForMeAPI`; `is_e2ee` picks the E2EE endpoint, as for a recall.
    pub async fn delete_message_for_me(
        &self,
        conv_id: &str,
        msg_id: &str,
        cli_msg_id: &str,
        sender_id: &str,
        is_e2ee: bool,
    ) -> Result<(), ApiError> {
        let (is_group, clean_id) = conv_target(conv_id);
        let my_uid = self.my_uid();
        let owner = self.owner_uid(sender_id);
        // Official `syncDeleteMessage`: a 1-1 message somebody else sent was addressed to me.
        let dest = if is_group || owner == my_uid {
            clean_id.clone()
        } else {
            my_uid
        };
        let msg_del = json!({
            "cliMsgId": if cli_msg_id.is_empty() { msg_id } else { cli_msg_id },
            "globalMsgId": msg_id,
            "ownerId": owner,
            "destId": dest,
        });
        let mut payload = json!({
            "cliMsgId": self.client().next_client_id(),
            "msgs": [msg_del],
            "onlyMe": 1,
            "imei": self.imei(),
        });
        let (service, path) = if is_group {
            insert(&mut payload, "grid", Value::from(clean_id));
            if is_e2ee {
                ("group_e2e", "/api/e2ee/pc/group/deleteMsg")
            } else {
                ("group", "/api/group/deletemsg")
            }
        } else {
            insert(&mut payload, "toid", Value::from(clean_id));
            if is_e2ee {
                insert(&mut payload, "destType", Value::from(3));
                ("chat_e2e", "/api/e2ee/pc/message/delete")
            } else {
                ("chat", "/api/message/delete")
            }
        };
        self.post(ApiRequest::new(service, path).payload(payload))
            .await?;
        Ok(())
    }

    /// Swift `sendContactCardAPI`.
    pub async fn send_contact_card(
        &self,
        params: &SendContactCardParams,
    ) -> Result<SendMessageResult, ApiError> {
        let cli_id = params
            .client_id
            .unwrap_or_else(|| self.client().next_client_id());
        let imei = self.imei();
        let spec = build_send_contact_card_request(
            &params.conv_id,
            &params.card_uid,
            params.phone.as_deref(),
            cli_id,
            params.ttl_ms,
            &imei,
        );
        let resp = self
            .post(ApiRequest::new(spec.service, spec.path).payload(spec.payload))
            .await?;
        Ok(sent_result(&resp, cli_id, self.now_ms()))
    }
}

/// One member's read state from `getStatusMsg`: the newest message id seen and received (0 = none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageStatusEntry {
    pub uid: String,
    pub seen: i64,
    pub deliver: i64,
}

/// Finds `statusInfos: [{ids: [{id, seen, deliver}]}]` in a `getStatusMsg` response. The official client
/// parses `data` as a JSON string; an object is accepted as well.
pub fn parse_message_status(resp: &Value) -> Vec<MessageStatusEntry> {
    let mut cur = resp.clone();
    for _ in 0..4 {
        if let Some(infos) = cur.get("statusInfos").and_then(Value::as_array) {
            return infos
                .iter()
                .filter_map(|info| info.get("ids").and_then(Value::as_array))
                .flatten()
                .filter_map(|row| {
                    let uid = strip_user_prefix(&string(row.get("id")));
                    (!uid.is_empty() && uid != "0").then(|| MessageStatusEntry {
                        uid,
                        seen: olaz_json::int64(row.get("seen")).unwrap_or(0),
                        deliver: olaz_json::int64(row.get("deliver")).unwrap_or(0),
                    })
                })
                .collect();
        }
        cur = match cur.get("data") {
            Some(Value::String(s)) => olaz_json::parse_any(s.as_bytes()).unwrap_or(Value::Null),
            Some(v) => v.clone(),
            None => return Vec::new(),
        };
    }
    Vec::new()
}
