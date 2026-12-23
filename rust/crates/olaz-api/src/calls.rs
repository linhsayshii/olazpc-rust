//! Call signalling requests: `voice_call /api/voicecall/*` and `/api/znoise`.
//!
//! [`build_call_signal`] is the command table of Swift `ZaloVoiceCallProtocol.buildSignalRequest`
//! (same input names, paths and payload keys). The macOS app still sends its signals from Swift for
//! VNG's `ZaloCall`; this copy serves `olaz-call` (ADR-039).

use std::collections::HashMap;

use olaz_net::{ApiRequest, Transport};
use serde_json::{Value, json};

use crate::api::{JsonObject, ZaloApi};
use crate::error::ApiError;
use crate::util::parse_i64;

/// Endpoint and payload of one call signal.
#[derive(Clone, PartialEq)]
pub struct CallSignalRequest {
    pub path: &'static str,
    pub payload: JsonObject,
    /// The app comes to the front with this signal (answering a call).
    pub activate_app: bool,
}

/// Shape only: the payload holds the session key and addresses (ADR-008).
impl std::fmt::Debug for CallSignalRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallSignalRequest")
            .field("path", &self.path)
            .field("payload_keys", &self.payload.len())
            .field("activate_app", &self.activate_app)
            .finish()
    }
}

/// Swift `isTruthyExtendData` (an `NSNumber` 0 casts to `false` there).
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Bool(b)) => *b,
        Some(Value::Object(o)) => !o.is_empty(),
        Some(n @ Value::Number(_)) => olaz_json::int64(Some(n)) != Some(0),
        Some(Value::Array(_)) => true,
    }
}

/// Endpoint and payload of call command `command`, `None` for a command nobody sends.
///
/// `(key, input key)` pairs copy a value from `params`; missing and null values are left out.
pub fn build_call_signal(
    command: i64,
    params: &JsonObject,
    imei: &str,
) -> Option<CallSignalRequest> {
    const GROUP_MEMBER: &[(&str, &str)] = &[
        ("calleeId", "calleeId"),
        ("callId", "callId"),
        ("callType", "callType"),
        ("hostCall", "hostCall"),
        ("data", "data"),
        ("partners", "partners"),
    ];
    const GROUP_STATE: &[(&str, &str)] = &[
        ("callId", "callId"),
        ("hostCall", "hostCall"),
        ("userId", "userId"),
        ("callstate", "callState"),
        ("audiostate", "audioState"),
        ("videostate", "videoState"),
        ("params", "params"),
    ];
    const UPGRADE: &[(&str, &str)] = &[
        ("callId", "callId"),
        ("calleeId", "calleeId"),
        ("toId", "calleeId"),
        ("uidTo", "calleeId"),
        ("status", "status"),
    ];

    let (path, fields, with_imei): (&'static str, &[(&str, &str)], bool) = match command {
        401 => (
            "requestcall",
            &[
                ("calleeId", "calleeId"),
                ("callId", "callId"),
                ("codec", "codec"),
                ("typeRequest", "type"),
            ],
            true,
        ),
        416 => (
            "request",
            &[
                ("calleeId", "calleeId"),
                ("rtcpAddress", "rtcpAddress"),
                ("rtpAddress", "rtpAddress"),
                ("codec", "codec"),
                ("session", "session"),
                ("callId", "callId"),
            ],
            true,
        ),
        407 => (
            "ringring",
            &[("callerId", "callerId"), ("callId", "callId")],
            true,
        ),
        408 => (
            "answerack",
            &[("calleeId", "calleeId"), ("callId", "callId")],
            true,
        ),
        402 => (
            "answer",
            &[
                ("callerId", "callerId"),
                ("callId", "callId"),
                ("status", "status"),
                ("codec", "codec"),
                ("rtcpAddress", "rtcpAddress"),
                ("rtpAddress", "rtpAddress"),
                ("session_id", "session"),
            ],
            false,
        ),
        405 => (
            "cancel",
            &[
                ("callerId", "toId"),
                ("callId", "callId"),
                ("callType", "callType"),
            ],
            true,
        ),
        406 => (
            "logendcall",
            &[
                ("call_id", "callId"),
                ("partner_id", "partnerId"),
                ("status", "status"),
                ("logdata", "data"),
                ("duration", "duration"),
                ("role", "role"),
            ],
            true,
        ),
        409 => ("endcall", &[("uidTo", "toId"), ("callId", "callId")], true),
        411 => ("holdreq", &[("toId", "toId")], false),
        412 => ("holdresp", &[("toId", "toId")], false),
        413 => ("unholdreq", &[("toId", "toId")], false),
        414 => ("unholdresp", &[("toId", "toId")], false),
        12006 => (
            "conf",
            &[
                ("calleeId", "calleeId"),
                ("callId", "callId"),
                ("isOnCam", "isOnCam"),
                ("isOnMic", "isOnMic"),
                ("data", "data"),
            ],
            false,
        ),
        // Not in the Swift table: ZaloCall never asks the app for it. Source: zalux-r.
        12056 => ("requestaudio2video", UPGRADE, true),
        12064 => (
            "requestsharescreen",
            &[
                ("uidTo", "uidTo"),
                ("callId", "callId"),
                ("status", "status"),
            ],
            false,
        ),
        12433 => (
            "group/requestcall",
            &[
                ("groupId", "groupId"),
                ("callId", "callId"),
                ("typeRequest", "typeRequest"),
                ("data", "data"),
                ("partners", "partners"),
            ],
            false,
        ),
        12434 => (
            "group/request",
            &[
                ("calleeId", "calleeId"),
                ("callId", "callId"),
                ("callType", "callType"),
                ("data", "data"),
                ("session", "session"),
                ("partners", "partners"),
                ("groupId", "groupId"),
            ],
            false,
        ),
        12435 => (
            "group/adduser",
            &[
                ("calleeId", "calleeId"),
                ("callId", "callId"),
                ("callType", "callType"),
                ("hostCall", "hostCall"),
                ("data", "data"),
                ("session", "session"),
                ("partners", "partners"),
            ],
            false,
        ),
        12436 => ("group/answer", GROUP_MEMBER, false),
        12437 => ("group/cancel", GROUP_MEMBER, false),
        12438 => ("group/endcall", GROUP_MEMBER, false),
        12439 => ("group/ringring", GROUP_MEMBER, false),
        12445 => (
            "group/state",
            &[
                ("callId", "callId"),
                ("hostCall", "hostCall"),
                ("callType", "callType"),
            ],
            false,
        ),
        12446 => (
            "group/finish",
            &[
                ("callId", "callId"),
                ("callType", "callType"),
                ("data", "data"),
                ("duration", "duration"),
                ("hostCall", "hostCall"),
                ("partners", "partners"),
                ("status", "status"),
                ("joinTime", "joinTime"),
            ],
            false,
        ),
        12447 => (
            "group/notify",
            &[
                ("callId", "callId"),
                ("hostCall", "hostCall"),
                ("callType", "callType"),
                ("status", "status"),
                ("data", "data"),
            ],
            false,
        ),
        12097 => ("group/ping", GROUP_STATE, false),
        12098 => ("group/broadcast", GROUP_STATE, false),
        12043 => (
            "group/join",
            &[
                ("userId", "userId"),
                ("callId", "callId"),
                ("hostCall", "hostCall"),
                ("status", "status"),
                ("srcJoinCall", "srcJoinCall"),
                ("audiostate", "audioState"),
                ("videostate", "videoState"),
                ("data", "data"),
            ],
            false,
        ),
        12044 => (
            "group/sharescreen",
            &[
                ("userId", "userId"),
                ("callId", "callId"),
                ("hostCall", "hostCall"),
                ("status", "status"),
                ("audiostate", "audioState"),
                ("videostate", "videoState"),
                ("data", "data"),
            ],
            false,
        ),
        _ => return None,
    };

    let mut payload = JsonObject::new();
    for (key, input) in fields {
        if let Some(value) = params.get(*input).filter(|v| !v.is_null()) {
            payload.insert((*key).to_owned(), value.clone());
        }
    }
    match command {
        401 => {
            payload.entry("codec").or_insert_with(|| json!("[]"));
        }
        402 => {
            payload.entry("codec").or_insert_with(|| json!(""));
        }
        405 | 407 | 408 => {
            payload.insert("status".to_owned(), json!(0));
        }
        409 => {
            payload.insert("status".to_owned(), json!(3));
        }
        _ => {}
    }
    if matches!(command, 402 | 416) && is_truthy(params.get("extendData")) {
        payload.insert("extendData".to_owned(), params["extendData"].clone());
        payload.insert("subCommand".to_owned(), json!(3));
    }
    // zalux-r reports that the relay forwards media to the callee only with these extra keys.
    if command == 402
        && let Some(extra) = params.get("answerExtra").and_then(Value::as_object)
    {
        for (key, value) in extra {
            payload.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
    if with_imei {
        payload.insert("imei".to_owned(), json!(imei));
    }
    Some(CallSignalRequest {
        path,
        payload,
        activate_app: matches!(command, 402 | 12436),
    })
}

/// Real user and group ids behind the masked ids of an incoming call, keyed by the masked id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedCallIds {
    pub friends: HashMap<String, String>,
    pub groups: HashMap<String, String>,
}

/// Swift `parseNoisedCallIdsResponse`: each list is a map or an array in request order.
pub fn parse_noised_call_ids(
    resp: &JsonObject,
    requested_fids: &[String],
    requested_gids: &[String],
) -> ResolvedCallIds {
    fn decode(raw: Option<&Value>, requested: &[String]) -> HashMap<String, String> {
        let pairs: Vec<(&String, &Value)> = match raw {
            Some(Value::Object(map)) => map.iter().collect(),
            Some(Value::Array(items)) => requested.iter().zip(items).collect(),
            _ => Vec::new(),
        };
        pairs
            .into_iter()
            .map(|(k, v)| (k.clone(), olaz_json::string(Some(v)).trim().to_owned()))
            .filter(|(k, v)| !k.is_empty() && !v.is_empty() && v != "0")
            .collect()
    }
    let data = resp.get("data").and_then(Value::as_object).unwrap_or(resp);
    ResolvedCallIds {
        friends: decode(data.get("fids"), requested_fids),
        groups: decode(data.get("gids"), requested_gids),
    }
}

impl<T: Transport> ZaloApi<T> {
    /// Sends call command `command`. An unknown command answers `error_code` -1 like Swift.
    pub async fn send_call_signal(
        &self,
        command: i64,
        params: &JsonObject,
    ) -> Result<JsonObject, ApiError> {
        let Some(spec) = build_call_signal(command, params, &self.imei()) else {
            let mut out = JsonObject::new();
            out.insert("error_code".to_owned(), json!(-1));
            out.insert(
                "error_message".to_owned(),
                json!(format!("unsupported_call_command_{command}")),
            );
            return Ok(out);
        };
        self.get(
            ApiRequest::new("voice_call", format!("/api/voicecall/{}", spec.path))
                .payload(Value::Object(spec.payload)),
        )
        .await
    }

    /// This account's 32-bit id inside calls, not the account id everything else uses.
    pub async fn own_call_id(&self) -> Option<u32> {
        let request = ApiRequest::new("profile", "/api/social/profile/me-v2")
            .payload(json!({"avatar_size": 120, "imei": self.imei()}));
        let reply = self.get(request).await.ok()?;
        let id = reply
            .get("data")
            .and_then(|d| d.get("profile"))
            .or_else(|| reply.get("profile"))?
            .get("userId");
        u32::try_from(olaz_json::int64(id)?)
            .ok()
            .filter(|id| *id != 0)
    }

    /// Resolves the masked ids of an incoming call (`/api/znoise`); empty when the server has none.
    pub async fn resolve_noised_call_ids(
        &self,
        fids: &[String],
        gids: &[String],
    ) -> ResolvedCallIds {
        fn clean(ids: &[String]) -> Vec<String> {
            ids.iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        }
        let (fids, gids) = (clean(fids), clean(gids));
        if fids.is_empty() && gids.is_empty() {
            return ResolvedCallIds::default();
        }
        let mut payload = JsonObject::new();
        for (key, ids) in [("fids", &fids), ("gids", &gids)] {
            if !ids.is_empty() {
                let ids: Vec<Value> = ids
                    .iter()
                    .map(|s| parse_i64(s).map_or_else(|| json!(s), |n| json!(n)))
                    .collect();
                payload.insert(key.to_owned(), Value::Array(ids));
            }
        }
        let request = ApiRequest::new("znoise", "/api/znoise").payload(Value::Object(payload));
        if let Ok(resp) = self.post(request).await {
            let parsed = parse_noised_call_ids(&resp, &fids, &gids);
            if parsed != ResolvedCallIds::default() {
                return parsed;
            }
        }
        let request =
            ApiRequest::new("profile", "/api/znoise").payload(json!({"fids": fids, "gids": gids}));
        match self.get(request).await {
            Ok(resp) => parse_noised_call_ids(&resp, &fids, &gids),
            Err(_) => ResolvedCallIds::default(),
        }
    }
}
