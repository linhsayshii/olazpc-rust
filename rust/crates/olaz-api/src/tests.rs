//! Ports of the Swift tests that touch `ZaloAPIService` plus mock-transport payload/parse tests
//! for every ported method. Payloads are read back by decrypting the `params` the client sent.

use olaz_crypto::{decode_aes, percent_decode};
use olaz_json::{parse_any, parse_object_str};
use olaz_net::http::{RawResponse, RequestSpec};
use olaz_net::mock::MockTransport;
use olaz_net::{LoginAccount, NetError, SessionClient, ZaloDomains, url_encode};
use serde_json::{Map, Value, json};

use crate::*;

const KEY: &[u8; 16] = b"0123456789abcdef";
const NOW_MS: i64 = 1_700_000_000_123;
const INITIAL_QUEUES_B64: &str = "eyIxIjp7ImlkcyI6W10sImxhc3RJZCI6IjEifSwiMiI6eyJpZHMiOltdLCJsYXN0SWQiOiIxIn0sIjMiOnsiaWRzIjpbXSwibGFzdElkIjoiMSJ9fQ==";

type Reply = Result<RawResponse, NetError>;

fn reply(value: &Value) -> Reply {
    Ok(RawResponse::new(200, value.to_string().into_bytes()))
}

fn ok(data: Value) -> Reply {
    reply(&json!({"error_code": 0, "data": data}))
}

fn err(code: i64) -> Reply {
    reply(&json!({"error_code": code, "error_message": "x"}))
}

fn account() -> LoginAccount {
    LoginAccount {
        user_id: "100".to_owned(),
        send2me_id: "999".to_owned(),
        ..LoginAccount::default()
    }
}

fn api_with(handler: impl FnMut(&RequestSpec) -> Reply + Send + 'static) -> ZaloApi<MockTransport> {
    let client = SessionClient::new(
        MockTransport::from_fn(handler),
        "imei-1".to_owned(),
        "Mac".to_owned(),
    )
    .with_clock(|| NOW_MS);
    client.update_credentials(
        account(),
        KEY.to_vec(),
        "sek.1.2".to_owned(),
        Some(ZaloDomains::default()),
    );
    ZaloApi::new(client)
}

fn api_ok() -> ZaloApi<MockTransport> {
    api_with(|_| ok(json!({})))
}

/// Decrypts the `params` of a GET (query) or POST (form body) request.
fn params_of(req: &RequestSpec) -> Value {
    let enc = match req.query_value("params") {
        Some(p) => p.to_owned(),
        None => {
            let body = String::from_utf8(req.body.clone().unwrap_or_default()).unwrap();
            percent_decode(body.strip_prefix("params=").unwrap())
        }
    };
    let plain = decode_aes(KEY, &enc).unwrap();
    parse_any(plain.as_bytes()).unwrap()
}

fn sent(api: &ZaloApi<MockTransport>) -> Vec<RequestSpec> {
    api.client().transport().requests()
}

fn last(api: &ZaloApi<MockTransport>) -> RequestSpec {
    sent(api).pop().unwrap()
}

/// The request URL starts with one of the service's candidate hosts.
fn assert_service(api: &ZaloApi<MockTransport>, req: &RequestSpec, service: &str) {
    let hosts = api.client().domains().candidates(service);
    assert!(
        hosts.iter().any(|h| req.url.starts_with(h.as_str())),
        "{} not on a {service} host",
        req.path()
    );
}

fn parsed_json_string(v: &Value) -> Value {
    parse_any(v.as_str().unwrap().as_bytes()).unwrap()
}

fn last_params_string(api: &ZaloApi<MockTransport>, key: &str) -> String {
    params_of(&last(api))[key].as_str().unwrap().to_owned()
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

// ---------------------------------------------------------------- PollState

#[test]
fn poll_state_encodes_and_ignores_socket_queue_15() {
    // Swift NativeProtocolTests.pollStateEncodesAndIgnoresSocketQueue15
    let mut state = PollState::default();
    let initial = state.encoded_params();
    assert!(initial.starts_with("1,1,"));
    let node = parse_object_str(
        r#"{"lastActionId":"42","lastActionIdOther":"43","more":1,
            "queueStatus":{"1":{"lastId":"100","ids":["a"]},"15":{"lastId":"999","ids":["skip"]}}}"#,
    )
    .unwrap();
    let (more, reset) = state.apply_response(&node);
    assert!(more);
    assert!(!reset);
    assert_eq!(state.last_action_id, "42");
    assert_eq!(state.last_action_id_other, "43");
    assert_eq!(state.queues["1"].last_id, "100");
    assert_eq!(state.queues["1"].ids, vec!["a".to_owned()]);
    assert!(!state.queues.contains_key("15"));
}

#[test]
fn poll_state_encoded_params_match_swift_golden() {
    // Produced by running Swift JSONSerialization(.sortedKeys) + base64EncodedString.
    let mut state = PollState::default();
    assert_eq!(
        state.encoded_params(),
        format!("1,1,{}", url_encode(&format!("{INITIAL_QUEUES_B64},1")))
    );
    let node = parse_object_str(r#"{"queueStatus":{"1":{"lastId":"100","ids":["a"]}}}"#).unwrap();
    state.apply_response(&node);
    let b64b = "eyIxIjp7ImlkcyI6WyJhIl0sImxhc3RJZCI6IjEwMCJ9LCIyIjp7ImlkcyI6W10sImxhc3RJZCI6IjEifSwiMyI6eyJpZHMiOltdLCJsYXN0SWQiOiIxIn19";
    assert_eq!(
        state.encoded_params(),
        format!("1,1,{}", url_encode(&format!("{b64b},1")))
    );
}

#[test]
fn poll_state_reset_and_empty_last_id_fallback() {
    let mut state = PollState {
        last_action_id: "9".to_owned(),
        ..PollState::default()
    };
    state.queues.get_mut("2").unwrap().last_id = "55".to_owned();
    // Empty lastId keeps the stored one; empty ids are dropped.
    let node = parse_object_str(r#"{"queueStatus":{"2":{"lastId":"","ids":["x",""]}}}"#).unwrap();
    assert_eq!(state.apply_response(&node), (false, false));
    assert_eq!(state.queues["2"].last_id, "55");
    assert_eq!(state.queues["2"].ids, vec!["x".to_owned()]);
    // resetLastActionId as number 1 resets everything.
    let reset = parse_object_str(r#"{"resetLastActionId":1,"more":1}"#).unwrap();
    assert_eq!(state.apply_response(&reset), (true, true));
    assert_eq!(state, PollState::default());
}

#[test]
fn poll_state_serde_uses_swift_codable_keys() {
    let v = serde_json::to_value(PollState::default()).unwrap();
    assert_eq!(v["lastActionId"], "1");
    assert_eq!(v["lastActionIdOther"], "1");
    assert_eq!(v["queues"]["3"], json!({"lastId": "1", "ids": []}));
}

#[tokio::test]
async fn fetch_chat_from_polling_builds_url_and_advances_state() {
    let api = api_with(|_| {
        ok(json!({"lastActionId": "42", "more": 1,
            "queueStatus": {"1": {"lastId": "100", "ids": ["a"]}, "15": {"lastId": "9"}}}))
    });
    let out = api
        .fetch_chat_from_polling(&PollState::default())
        .await
        .unwrap();
    assert!(out.more);
    assert_eq!(out.next_state.last_action_id, "42");
    assert_eq!(out.next_state.queues["1"].last_id, "100");
    assert!(!out.next_state.queues.contains_key("15"));
    assert!(out.response.contains_key("data"));
    let req = last(&api);
    assert!(
        req.url
            .starts_with("https://p4-msg-chat.zaloapp.com/?zpw_ver=695&zpw_type=23&params=")
    );
    assert_eq!(req.query_value("ts"), Some("1700000000"));
    assert_eq!(
        req.query_value("params"),
        Some(format!("1,1,{INITIAL_QUEUES_B64},1").as_str())
    );
    assert_eq!(req.timeout, Some(std::time::Duration::from_secs(12)));
}

// ---------------------------------------------------------------- builders (Swift ports)

#[test]
fn build_recall_message_request_covers_all_four_routes() {
    // Swift FeatureFixesTests.buildRecallMessageRequestCoversAllFourRoutes
    let normal11 = build_recall_message_request(&RecallParams::new(
        "200", "9001", "7001", 888, false, "imei-1",
    ));
    assert_eq!(normal11.service, "chat");
    assert_eq!(normal11.path, "/api/message/undo");
    assert_eq!(normal11.payload["toid"], "200");
    assert_eq!(normal11.payload["msgId"], "9001");
    assert_eq!(normal11.payload["cliMsgIdUndo"], "7001");
    assert_eq!(normal11.payload["clientId"], 888);

    let mut p = RecallParams::new("g555", "9002", "7002", 889, false, "imei-1");
    p.visibility = 1;
    let normal_group = build_recall_message_request(&p);
    assert_eq!(normal_group.service, "group");
    assert_eq!(normal_group.path, "/api/group/undomsg");
    assert_eq!(normal_group.payload["grid"], "555");
    assert_eq!(normal_group.payload["visibility"], 1);
    assert_eq!(normal_group.payload["imei"], "imei-1");

    let e2ee11 = build_recall_message_request(&RecallParams::new(
        "200", "9003", "7003", 890, true, "imei-1",
    ));
    assert_eq!(e2ee11.service, "chat_e2e");
    assert_eq!(e2ee11.path, "/api/e2ee/pc/message/undo");
    assert_eq!(e2ee11.payload["destType"], 3);
    assert_eq!(e2ee11.payload["toid"], "200");

    let e2ee_group = build_recall_message_request(&RecallParams::new(
        "g555", "9004", "7004", 891, true, "imei-1",
    ));
    assert_eq!(e2ee_group.service, "group_e2e");
    assert_eq!(e2ee_group.path, "/api/e2ee/pc/group/undoMsg");
    assert_eq!(e2ee_group.payload["grid"], "555");

    // Empty cliMsgId falls back to msgId; the exact key set matches Swift.
    let fallback =
        build_recall_message_request(&RecallParams::new("200", "9001", "", 1, false, "imei-1"));
    assert_eq!(
        fallback.payload,
        json!({"msgId": "9001", "clientId": 1, "cliMsgIdUndo": "9001", "toid": "200"})
    );
}

#[test]
fn extract_e2ee_send_response_reads_min_global_msg_id_and_timestamp() {
    // Swift FeatureFixesTests.extractE2EESendResponseReadsMinGlobalMsgIdAndTimestamp
    let direct = parse_object_str(
        r#"{"error_code":0,"data":{"clientId":"1795343225629","minGlobalMsgId":"8517564749999","ts":1795343225631}}"#,
    )
    .unwrap();
    assert_eq!(
        extract_e2ee_send_response(&direct),
        ("8517564749999".to_owned(), Some(1_795_343_225_631))
    );
    let nested =
        parse_object_str(r#"{"data":{"data":{"minGlobalMsgId":"8517564750001","ts":1795343300}}}"#)
            .unwrap();
    assert_eq!(
        extract_e2ee_send_response(&nested),
        ("8517564750001".to_owned(), Some(1_795_343_300_000))
    );
}

#[test]
fn extract_e2ee_send_response_edge_shapes() {
    let skip_zero =
        parse_object_str(r#"{"data":{"minGlobalMsgId":"0","msgId":" 77 ","sendDttm":5}}"#).unwrap();
    assert_eq!(
        extract_e2ee_send_response(&skip_zero),
        ("77".to_owned(), Some(5000))
    );
    let array = parse_object_str(r#"{"data":{"data":[{"globalMsgId":"42"}]}}"#).unwrap();
    assert_eq!(extract_e2ee_send_response(&array), ("42".to_owned(), None));
    let root = parse_object_str(r#"{"msgId":"9","ts":0}"#).unwrap();
    assert_eq!(extract_e2ee_send_response(&root), ("9".to_owned(), None));
    assert_eq!(
        extract_e2ee_send_response(&Map::new()),
        (String::new(), None)
    );
}

#[test]
fn build_reaction_request_formatting_and_routes() {
    // Swift FeatureFixesTests.buildReactionRequestFormattingAndRoutes
    let photo = build_reaction_request(&ReactionParams {
        conv_id: "200",
        msg_id: "88001",
        cli_msg_id: "17001",
        r_icon: "/-heart",
        r_type: 5,
        msg_type: 32,
        client_id: 9991,
        imei: "imei-1",
    });
    assert_eq!(photo.call.service, "reaction");
    assert_eq!(photo.call.path, "/api/message/reaction");
    assert_eq!(photo.client_id, 9991);
    assert_eq!(photo.call.payload["toid"], "200");
    let msg_str = photo.call.payload["react_list"][0]["message"]
        .as_str()
        .unwrap();
    assert!(msg_str.contains("/-heart"));
    assert!(!msg_str.contains("\\/-heart"));
    // Golden from Swift JSONSerialization([.withoutEscapingSlashes, .sortedKeys]).
    assert_eq!(
        msg_str,
        r#"{"rIcon":"/-heart","rMsg":[{"cMsgID":17001,"gMsgID":88001,"msgType":32}],"rType":5,"source":6}"#
    );
    assert_eq!(photo.call.payload["react_list"][0]["clientId"], 9991);
    let inner = parsed_json_string(&photo.call.payload["react_list"][0]["message"]);
    assert_eq!(inner["rMsg"][0]["gMsgID"], 88001);
    assert_eq!(inner["rMsg"][0]["cMsgID"], 17001);
    assert_eq!(inner["rMsg"][0]["msgType"], 32);

    let group = build_reaction_request(&ReactionParams {
        conv_id: "g555",
        msg_id: "99001",
        cli_msg_id: "27001",
        r_icon: "/-strong",
        r_type: 3,
        msg_type: 46,
        client_id: 9992,
        imei: "imei-g",
    });
    assert_eq!(group.call.path, "/api/group/reaction");
    assert_eq!(group.call.payload["grid"], "555");
    assert_eq!(group.call.payload["imei"], "imei-g");
    assert!(group.call.payload.get("toid").is_none());
    let g_inner = parsed_json_string(&group.call.payload["react_list"][0]["message"]);
    assert_eq!(g_inner["rMsg"][0]["msgType"], 46);

    // Non-numeric msg id stays a string; unparsable cli id falls back to the msg id, then clientId.
    let odd = build_reaction_request(&ReactionParams {
        conv_id: "200",
        msg_id: "abc",
        cli_msg_id: "zzz",
        r_icon: "/-ok",
        r_type: 1,
        msg_type: 1,
        client_id: 5,
        imei: "i",
    });
    let odd_inner = parsed_json_string(&odd.call.payload["react_list"][0]["message"]);
    assert_eq!(odd_inner["rMsg"][0]["gMsgID"], "abc");
    assert_eq!(odd_inner["rMsg"][0]["cMsgID"], 5);
}

#[test]
fn remove_reaction_wire_format() {
    // Swift FeatureFixesTests.removeReactionWireFormat
    let spec = build_reaction_request(&ReactionParams {
        conv_id: "200",
        msg_id: "88001",
        cli_msg_id: "17001",
        r_icon: "",
        r_type: -1,
        msg_type: 1,
        client_id: 1,
        imei: "i",
    });
    let inner = parsed_json_string(&spec.call.payload["react_list"][0]["message"]);
    assert_eq!(inner["rType"], -1);
    assert_eq!(inner["rIcon"], "");
}

#[test]
fn build_e2ee_ext_json_matches_swift_sorted_golden() {
    assert_eq!(
        build_e2ee_ext_json(3001, 9002, 1, 1, 0),
        r#"{"compat_version":1,"iid":3001,"sender_iid":9002,"version":1}"#
    );
    // Swift `buildE2EEExtJSON` (83fd6df): official VERSION_MSG 0/0; `iid` / `sender_iid` only when known;
    // `retry` only when > 0 (NativeProtocolTests resend + list-entry fixtures).
    assert_eq!(
        build_e2ee_ext_json(5, 6, 0, 0, 1),
        r#"{"compat_version":0,"iid":5,"retry":1,"sender_iid":6,"version":0}"#
    );
    assert_eq!(
        build_e2ee_ext_json(0, 0, 0, 0, 0),
        r#"{"compat_version":0,"version":0}"#
    );
}

#[test]
fn e2ee_list_param_entry_and_request_payload() {
    // Swift NativeProtocolTests.e2eeDomainsListParamEntryAndAPIServiceMockSend (builder part)
    let mut p = E2eeListParams::new("222", 0, 1_795_000_000_123, "IMEI_TEST", 3001, 9002);
    p.extra_fields
        .insert("message".to_owned(), Value::from("AzM_CIPHER"));
    let entry = build_e2ee_list_param_entry(&p);
    assert_eq!(entry["toId"], "222");
    assert_eq!(entry["platform"], 0);
    assert_eq!(entry["clientId"], 1_795_000_000_123_i64);
    assert_eq!(entry["imei"], "IMEI_TEST");
    assert_eq!(entry["ttl"], 0);
    assert_eq!(entry["message"], "AzM_CIPHER");
    let ext = parsed_json_string(&entry["e2eeExt"]);
    // Official VERSION_MSG.TEXT_MSG: Zalo PC drops anything with a higher compat_version before decrypting.
    assert_eq!(
        ext,
        json!({"version": 0, "compat_version": 0, "iid": 3001, "sender_iid": 9002})
    );

    let one = build_e2ee_message_request_payload(
        "sms",
        "222",
        false,
        1_795_000_000_123,
        std::slice::from_ref(&entry),
        3,
        None,
    );
    assert!(one.payload.get("msgType").is_none());
    let typed = build_e2ee_message_request_payload(
        "file",
        "222",
        false,
        9,
        std::slice::from_ref(&entry),
        3,
        Some(46),
    );
    assert_eq!(typed.payload["msgType"], 46);
    assert_eq!(one.service, "chat_e2e");
    assert_eq!(one.path, "/api/e2ee/pc/message/sms");
    assert_eq!(one.payload["destType"], 3);
    assert_eq!(one.payload["threadId"], "222");
    assert_eq!(one.payload["clientId"], 1_795_000_000_123_i64);
    let list = parsed_json_string(&one.payload["listParams"]);
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["message"], "AzM_CIPHER");

    let grp = build_e2ee_message_request_payload(
        "sms",
        "g777",
        true,
        1_795_000_000_123,
        std::slice::from_ref(&entry),
        3,
        Some(46),
    );
    assert!(grp.payload.get("msgType").is_none());
    assert_eq!(grp.service, "group_e2e");
    assert_eq!(grp.path, "/api/e2ee/pc/group/sms");
    assert_eq!(grp.payload["clientId"], 1_795_000_000_123_i64);
    assert_eq!(grp.payload["message"], "AzM_CIPHER");
    assert_eq!(grp.payload["toId"], "222");

    // Legacy key + extra override + empty group list.
    let mut legacy = E2eeListParams::new("u9", 1, 1, "i", 1, 2);
    legacy.use_legacy_e2ee_key = true;
    legacy.ttl = 5;
    legacy.extra_fields.insert("ttl".to_owned(), Value::from(7));
    let e = build_e2ee_list_param_entry(&legacy);
    assert!(e.contains_key("e2ee") && !e.contains_key("e2eeExt"));
    assert_eq!(e["ttl"], 7);
    let empty = build_e2ee_message_request_payload("sms", "g1", true, 4, &[], 3, None);
    assert_eq!(empty.payload, json!({"clientId": 4}));
}

#[tokio::test]
async fn send_e2ee_message_posts_payload_and_reads_server_id() {
    // Swift NativeProtocolTests.e2eeDomainsListParamEntryAndAPIServiceMockSend (HTTP part)
    let api = api_with(|_| ok(json!({"msgId": "8800112233"})));
    let mut p = E2eeListParams::new("222", 0, 1_795_000_000_123, "IMEI_TEST", 3001, 9002);
    p.extra_fields
        .insert("message".to_owned(), Value::from("AzM_CIPHER"));
    let entry = build_e2ee_list_param_entry(&p);
    let res = api
        .send_e2ee_message(
            "sms",
            "222",
            false,
            1_795_000_000_123,
            std::slice::from_ref(&entry),
            3,
            None,
        )
        .await
        .unwrap();
    assert_eq!(res.msg_id, "8800112233");
    assert_eq!(res.cli_msg_id, "1795000000123");
    let req = last(&api);
    assert_eq!(req.path(), "/api/e2ee/pc/message/sms");
    assert_service(&api, &req, "chat_e2e");
    let payload = params_of(&req);
    assert_eq!(payload["destType"], 3);
    assert_eq!(payload["threadId"], "222");
    assert_eq!(payload["clientId"], 1_795_000_000_123_i64);
    let sent_list = parsed_json_string(&payload["listParams"]);
    assert_eq!(sent_list[0]["e2eeExt"], entry["e2eeExt"]);
}

#[tokio::test]
async fn send_e2ee_message_without_server_id_falls_back_to_client_id() {
    let api = api_ok();
    let res = api
        .send_e2ee_message("sms", "g777", true, 55, &[Map::new()], 3, None)
        .await
        .unwrap();
    assert_eq!(res.msg_id, "55");
    assert_eq!(res.ts_ms, NOW_MS);
    let req = last(&api);
    assert_eq!(req.path(), "/api/e2ee/pc/group/sms");
    assert_service(&api, &req, "group_e2e");
}

// ---------------------------------------------------------------- profiles

#[tokio::test]
async fn fetch_profiles_sanitizes_falls_back_to_get_profiles_v2_and_splits_on_114() {
    // Swift NativeProtocolTests.fetchProfilesSanitizesFallsBackToGetProfilesV2AndSplitsOn114
    let api = api_with(|req| {
        let uids: Vec<String> = params_of(req)["friend_pversion_map"]
            .as_array()
            .map(|a| a.iter().map(|v| v.as_str().unwrap().to_owned()).collect())
            .unwrap_or_default();
        if uids.iter().any(|u| u == "999_0") {
            return err(114);
        }
        match req.path().as_str() {
            "/api/social/group/members" => err(114),
            "/api/social/friend/getprofiles/v2" => {
                let mut changed = Map::new();
                for pver in &uids {
                    let uid = pver.split('_').next().unwrap();
                    changed.insert(
                        uid.to_owned(),
                        json!({"userId": uid, "displayName": format!("User {uid}"),
                               "avatar": format!("https://ava.example/{uid}.jpg")}),
                    );
                }
                ok(json!({"changed_profiles": changed, "unchanged_profiles": {}}))
            }
            _ => Ok(RawResponse::new(404, b"{}".to_vec())),
        }
    });

    // 1. All-invalid uids short-circuit without network calls.
    let empty = api
        .fetch_profiles(&strs(&["0", "-1", "g123", "stranger_box", "2000.noise=="]))
        .await
        .unwrap();
    assert!(empty.is_empty());
    assert!(sent(&api).is_empty());

    // 2. Fallback + binary split drops only the poison uid 999.
    let res = api
        .fetch_profiles(&strs(&["u111", "222_0", "999", "333", "0", "g888", "222"]))
        .await
        .unwrap();
    let profiles = olaz_wire::extract_profiles_map(&res);
    let mut keys: Vec<&str> = profiles.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["111", "222", "333"]);
    assert_eq!(profiles["111"]["displayName"], "User 111");
    assert_eq!(profiles["222"]["displayName"], "User 222");
    assert_eq!(profiles["333"]["displayName"], "User 333");
    assert!(
        sent(&api)
            .iter()
            .any(|r| r.path() == "/api/social/friend/getprofiles/v2")
    );
    assert!(
        sent(&api)
            .iter()
            .all(|r| r.method == olaz_net::Method::Post)
    );

    // 3. More than 50 uids are chunked as 50 + 10.
    let before = sent(&api).len();
    let sixty: Vec<String> = (1..=60).map(|i| (10_000 + i).to_string()).collect();
    let chunked = api.fetch_profiles(&sixty).await.unwrap();
    assert_eq!(olaz_wire::extract_profiles_map(&chunked).len(), 60);
    let counts: Vec<usize> = sent(&api)[before..]
        .iter()
        .filter(|r| r.path() == "/api/social/friend/getprofiles/v2")
        .map(|r| {
            params_of(r)["friend_pversion_map"]
                .as_array()
                .unwrap()
                .len()
        })
        .collect();
    assert_eq!(counts, [50, 10]);
}

#[tokio::test]
async fn fetch_profiles_payloads_for_primary_and_fallback() {
    let api = api_with(|req| match req.path().as_str() {
        "/api/social/group/members" => err(5),
        _ => ok(json!({"profiles": {"7": {"userId": "7", "displayName": "Seven"}}})),
    });
    let res = api.fetch_profiles(&strs(&["u7", "7"])).await.unwrap();
    assert_eq!(res["data"]["profiles"]["7"]["displayName"], "Seven");
    let reqs = sent(&api);
    assert_eq!(reqs.len(), 2);
    assert_service(&api, &reqs[0], "profile");
    assert_eq!(params_of(&reqs[0]), json!({"friend_pversion_map": ["7_0"]}));
    assert_eq!(
        params_of(&reqs[1]),
        json!({"phonebook_version": 0, "friend_pversion_map": ["7_0"], "avatar_size": 160,
               "language": "vi", "show_online_status": 0, "imei": "imei-1"})
    );
}

#[tokio::test]
async fn fetch_profiles_auth_and_transport_errors_do_not_fall_back() {
    let api = api_with(|_| err(-102));
    let e = api.fetch_profiles(&strs(&["7"])).await.unwrap_err();
    assert!(e.is_auth_error());
    assert_eq!(sent(&api).len(), 1);

    let api = api_with(|_| Ok(RawResponse::new(400, b"bad".to_vec())));
    let e = api.fetch_profiles(&strs(&["7"])).await.unwrap_err();
    assert!(e.session_error().is_none());
    assert_eq!(sent(&api).len(), 1);

    // Non-114 error on both endpoints is rethrown from the fallback.
    let api = api_with(|_| err(77));
    let e = api.fetch_profiles(&strs(&["7"])).await.unwrap_err();
    assert_eq!(e.session_error().unwrap().code, 77);
    assert_eq!(
        e.session_error().unwrap().url,
        "/api/social/friend/getprofiles/v2"
    );
}

// ---------------------------------------------------------------- lists

#[tokio::test]
async fn fetch_friends_payload_and_parse() {
    let api = api_with(|_| {
        ok(json!({"list": [
            {"userId": "111", "displayName": "A", "globalId": "g-enc-1"},
            {"uid": "222"}]}))
    });
    let rows = api.fetch_friends(1, 20000).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["displayName"], "A");
    let req = last(&api);
    assert_eq!(req.method, olaz_net::Method::Get);
    assert_eq!(req.path(), "/api/social/friend/getfriends");
    assert_service(&api, &req, "profile");
    assert_eq!(
        params_of(&req),
        json!({"incInvalid": 1, "page": 1, "count": 20000, "avatar_size": 160,
               "actiontime": 0, "imei": "imei-1"})
    );
    assert_eq!(api.state().uid_to_global_id["111"], "g-enc-1");
    assert_eq!(api.state().global_id_to_uid["g-enc-1"], "111");

    // Direct array and `friends` key shapes.
    let api = api_with(|_| ok(json!([{"id": "5"}])));
    assert_eq!(api.fetch_friends(1, 10).await.unwrap().len(), 1);
    let api = api_with(|_| ok(json!({"friends": [{"id": "5"}, {"id": "6"}]})));
    assert_eq!(api.fetch_friends(1, 10).await.unwrap().len(), 2);
    let api = api_with(|_| ok(json!({"list": "nope"})));
    assert!(api.fetch_friends(1, 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn fetch_aliases_pages_and_trims() {
    let api = api_with(|req| {
        let page = params_of(req)["page"].as_i64().unwrap();
        if page == 1 {
            let rows: Vec<Value> = (0..100)
                .map(|i| json!({"userId": format!("{}", 1000 + i), "alias": format!(" Al{i} ")}))
                .collect();
            ok(json!({"items": rows}))
        } else {
            ok(
                json!({"aliases": [{"uid": "5", "aliasName": "Five"}, {"friendId": "6", "name": "  "}]}),
            )
        }
    });
    let map = api.fetch_aliases().await.unwrap();
    assert_eq!(map.len(), 101);
    assert_eq!(map["1000"], "Al0");
    assert_eq!(map["5"], "Five");
    assert!(!map.contains_key("6"));
    let reqs = sent(&api);
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].path(), "/api/alias/list");
    assert_service(&api, &reqs[0], "alias");
    assert_eq!(
        params_of(&reqs[1]),
        json!({"page": 2, "count": 100, "imei": "imei-1"})
    );
}

#[tokio::test]
async fn fetch_groups_list_batches_and_skips_failed_batch() {
    let ids: Vec<String> = (1..=60).map(|i| format!("{}", 5000 + i)).collect();
    let ver: Map<String, Value> = ids.iter().map(|i| (i.clone(), Value::from(1))).collect();
    let list_body = json!({"data": {"gridVerMap": ver, "removedsGroup": ["5001"]}});
    let mut calls = 0;
    let api = api_with(move |req| match req.path().as_str() {
        "/api/group/getlg/v4" => ok(list_body.clone()),
        _ => {
            calls += 1;
            if calls == 2 {
                return err(5);
            }
            let sent_ver = parsed_json_string(&params_of(req)["gridVerMap"]);
            let info: Map<String, Value> = sent_ver
                .as_object()
                .unwrap()
                .keys()
                .map(|k| (k.clone(), json!({"name": "G"})))
                .collect();
            ok(json!({"data": {"gridInfoMap": info}}))
        }
    });
    let out = api.fetch_groups_list().await.unwrap();
    assert_eq!(out["gridVerMap"].as_object().unwrap().len(), 60);
    // 59 live ids -> batches of 50 and 9; the second batch failed and is skipped.
    assert_eq!(out["gridInfoMap"].as_object().unwrap().len(), 50);
    assert!(out["gridInfoMap"].get("5001").is_none());
    let reqs = sent(&api);
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[0].method, olaz_net::Method::Get);
    assert_service(&api, &reqs[0], "group");
    assert!(reqs[0].query_value("params").is_none());
    assert_eq!(reqs[1].path(), "/api/group/getmg-v2");
    assert_eq!(reqs[1].method, olaz_net::Method::Post);
    let p = params_of(&reqs[1]);
    assert_eq!(p["imei"], "imei-1");
    let v = parsed_json_string(&p["gridVerMap"]);
    assert_eq!(v.as_object().unwrap().len(), 50);
    assert!(v.as_object().unwrap().values().all(|x| *x == json!(0)));
}

#[tokio::test]
async fn fetch_pinned_and_archived_parse_shapes() {
    let api = api_with(|_| ok(json!(["u100", "g555", "", 7])));
    assert_eq!(
        api.fetch_pinned_conversations().await.unwrap(),
        ["100", "g555", "7"]
    );
    assert_eq!(last(&api).path(), "/api/pinconvers/list");
    assert!(last(&api).query_value("params").is_none());
    assert_service(&api, &last(&api), "conversation");
    let api = api_with(|_| ok(json!({"items": ["u1"]})));
    assert_eq!(api.fetch_pinned_conversations().await.unwrap(), ["1"]);
    let api = api_with(|_| ok(json!({"conversations": ["group_9"], "items": ["u1"]})));
    assert_eq!(api.fetch_pinned_conversations().await.unwrap(), ["g9"]);
    let api = api_with(|_| ok(json!("weird")));
    assert!(api.fetch_pinned_conversations().await.unwrap().is_empty());

    let api = api_with(|_| {
        ok(json!({"version": 77, "items": [
            {"id": "u200", "type": 0}, {"id": "555", "type": 1}, {"id": "g777"}, {"id": ""}]}))
    });
    assert_eq!(
        api.fetch_archived_chats().await.unwrap(),
        ["200", "g555", "g777"]
    );
    assert_eq!(api.archived_version(), 77);
    let req = last(&api);
    assert_eq!(req.path(), "/api/archivedchat/list");
    assert_service(&api, &req, "label");
    assert_eq!(params_of(&req), json!({"version": 0, "imei": "imei-1"}));
    let api = api_with(|_| ok(json!({"conversations": ["u5", "g6"]})));
    assert_eq!(api.fetch_archived_chats().await.unwrap(), ["5", "g6"]);
    let api = api_with(|_| ok(json!(["u8"])));
    assert_eq!(api.fetch_archived_chats().await.unwrap(), ["8"]);
}

#[tokio::test]
async fn fetch_labels_and_mute_list() {
    let api = api_with(|_| ok(json!({"version": 12, "labelData": []})));
    let d = api.fetch_conversation_labels().await.unwrap();
    assert_eq!(d["version"], 12);
    assert_eq!(api.label_version(), 12);
    let req = last(&api);
    assert_eq!(req.path(), "/api/convlabel/get");
    assert_eq!(params_of(&req), json!({"imei": "imei-1"}));

    let api = api_with(|_| {
        ok(json!({"chatEntries": [{"id": "1", "type": 9}], "groupChatEntries": [{"id": "2"}]}))
    });
    let rows = api.fetch_mute_list().await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["type"], 1);
    assert_eq!(rows[1]["type"], 2);
    let req = last(&api);
    assert_eq!(req.path(), "/api/social/profile/getmute");
    assert_service(&api, &req, "profile");
    assert_eq!(params_of(&req), json!({"imei": "imei-1"}));
    let api = api_with(|_| ok(json!({"chats": [{"id": "3"}]})));
    assert_eq!(api.fetch_mute_list().await.unwrap().len(), 1);
    let api = api_with(|_| ok(json!([{"id": "4"}])));
    assert_eq!(api.fetch_mute_list().await.unwrap()[0]["id"], "4");
}

#[tokio::test]
async fn fetch_preload_conversations_builds_thread_map() {
    let api = api_with(|_| ok(json!({"clearUnreads": []})));
    let res = api.fetch_preload_conversations(&[]).await.unwrap();
    assert_eq!(res["error_code"], 0);
    let req = last(&api);
    assert_eq!(req.path(), "/api/preloadconvers/get-last-msgs");
    assert_service(&api, &req, "conversation");
    let p = params_of(&req);
    assert_eq!(p["threadIdLocalMsgId"], "{}");
    assert_eq!(p["imei"], "imei-1");

    // Group ids become `<clean>_1`, others `<id>_0` (stripUserPrefix only trims); sorted keys
    // like Swift's `.sortedKeys`.
    api.fetch_preload_conversations(&strs(&["333", "g555", "group_9", "", " 44 "]))
        .await
        .unwrap();
    assert_eq!(
        last_params_string(&api, "threadIdLocalMsgId"),
        r#"{"333_0":"1","44_0":"1","555_1":"1","9_1":"1"}"#
    );

    // Only the first 25 ids are used.
    let many: Vec<String> = (1..=40).map(|i| format!("{}", 100 + i)).collect();
    api.fetch_preload_conversations(&many).await.unwrap();
    let parsed = parse_object_str(&last_params_string(&api, "threadIdLocalMsgId")).unwrap();
    assert_eq!(parsed.len(), 25);
}

// ---------------------------------------------------------------- history

#[tokio::test]
async fn fetch_history_one_to_one_uses_preload_and_paging_is_empty() {
    let api = api_ok();
    api.fetch_history("200", None, 50, Some(false))
        .await
        .unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/preloadconvers/get-last-msgs");
    assert_eq!(
        last_params_string(&api, "threadIdLocalMsgId"),
        r#"{"200_0":"1"}"#
    );

    let before = sent(&api).len();
    let a = api
        .fetch_history("200", Some("123"), 50, None)
        .await
        .unwrap();
    let b = api
        .fetch_history("200", None, 50, Some(true))
        .await
        .unwrap();
    assert_eq!(a, b);
    assert_eq!(a["data"]["msgs"], json!([]));
    assert_eq!(a["error_code"], 0);
    assert_eq!(sent(&api).len(), before);
    // A "0" cursor is not a cursor.
    api.fetch_history("200", Some("0"), 50, None).await.unwrap();
    assert_eq!(sent(&api).len(), before + 1);
}

#[tokio::test]
async fn fetch_history_group_first_page_payload_and_output_shape() {
    let api = api_with(|_| {
        ok(
            json!({"groupMsgs": [{"msgId": "9007199254740993"}, {"msgId": "2"}],
                  "isOld": 0, "hasMore": 0, "lastMsgId": 5, "extra": "keep"}),
        )
    });
    let out = api.fetch_history("g555", None, 30, None).await.unwrap();
    let reqs = sent(&api);
    assert_eq!(reqs.len(), 1);
    let req = &reqs[0];
    assert_eq!(req.path(), "/api/cm/getrecentv2");
    assert_service(&api, req, "group_cloud_message");
    assert_eq!(req.header("nretry"), Some("0"));
    assert_eq!(req.method, olaz_net::Method::Get);
    assert_eq!(
        params_of(req),
        json!({"groupId": "555", "globalMsgId": "9223372036854775807", "count": 30,
               "msgIds": [], "imei": "imei-1", "src": 1})
    );
    assert_eq!(out["data"]["groupMsgs"].as_array().unwrap().len(), 2);
    assert_eq!(out["data"]["groupMsgs"][0]["msgId"], "9007199254740993");
    assert_eq!(out["data"]["isOld"], 0);
    assert_eq!(out["data"]["hasMore"], 0);
    assert_eq!(out["data"]["lastMsgId"], "5");
    assert_eq!(out["data"]["extra"], "keep");
    assert_eq!(out["error_code"], 0);
}

#[tokio::test]
async fn fetch_history_sends_local_server_ids_as_msg_ids() {
    let api = api_with(|_| ok(json!({"groupMsgs": [], "isOld": 1, "hasMore": 0})));
    let local = vec![
        "7412345678901234001".to_owned(),
        "7412345678901234002".to_owned(),
    ];
    api.fetch_history_with("g555", Some("7412345678901230000"), 50, Some(true), &local)
        .await
        .unwrap();
    let p = params_of(&sent(&api)[0]);
    assert_eq!(
        p["msgIds"],
        json!(["7412345678901234001", "7412345678901234002"])
    );
    assert_eq!(p["globalMsgId"], "7412345678901230000");
}

#[tokio::test]
async fn fetch_history_group_pages_until_enough_and_tracks_direction() {
    let mut page = 0;
    let api = api_with(move |_| {
        page += 1;
        match page {
            1 => ok(
                json!({"groupMsgs": [{"msgId": "1"}], "isOld": 1, "hasMore": 1, "lastMsgId": "800"}),
            ),
            2 => ok(json!({
                "groupMsgs": (0..25).map(|i| json!({"msgId": i})).collect::<Vec<_>>(),
                "isOld": 1, "hasMore": 1, "lastMsgId": "700"})),
            _ => ok(json!({"groupMsgs": [], "hasMore": 0})),
        }
    });
    let out = api
        .fetch_history("g555", Some("900"), 50, Some(true))
        .await
        .unwrap();
    let reqs = sent(&api);
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].path(), "/api/cm/getoldv2");
    assert_eq!(reqs[1].path(), "/api/cm/getoldv2");
    assert_eq!(reqs[1].header("nretry"), Some("1"));
    let p0 = params_of(&reqs[0]);
    assert_eq!(
        (p0["globalMsgId"].as_str(), p0["src"].as_i64()),
        (Some("900"), Some(3))
    );
    let p1 = params_of(&reqs[1]);
    assert_eq!(
        (p1["globalMsgId"].as_str(), p1["src"].as_i64()),
        (Some("800"), Some(2))
    );
    assert_eq!(out["data"]["groupMsgs"].as_array().unwrap().len(), 26);
    assert_eq!(out["data"]["isOld"], 1);
    assert_eq!(out["data"]["hasMore"], 1);
    assert_eq!(out["data"]["lastMsgId"], "700");

    // The remembered direction is reused for a cursor request without an explicit flag.
    let api2 = api_with(|_| ok(json!({"groupMsgs": [], "isOld": 1, "hasMore": 0})));
    api2.fetch_history("g555", None, 50, None).await.unwrap();
    api2.fetch_history("g555", Some("5"), 50, None)
        .await
        .unwrap();
    assert_eq!(sent(&api2)[0].path(), "/api/cm/getrecentv2");
    assert_eq!(sent(&api2)[1].path(), "/api/cm/getoldv2");
}

#[tokio::test]
async fn fetch_history_group_old_without_cursor_and_error_handling() {
    let api = api_ok();
    let out = api
        .fetch_history("g555", None, 50, Some(true))
        .await
        .unwrap();
    assert_eq!(out["data"]["msgs"], json!([]));
    assert!(sent(&api).is_empty());

    // First request error is returned; a later one just stops paging.
    let api = api_with(|_| err(5));
    assert!(api.fetch_history("g555", None, 50, None).await.is_err());
    let mut n = 0;
    let api = api_with(move |_| {
        n += 1;
        if n == 1 {
            ok(json!({"groupMsgs": [{"msgId": "1"}], "hasMore": 1, "lastMsgId": "9"}))
        } else {
            err(5)
        }
    });
    let out = api.fetch_history("g555", None, 50, None).await.unwrap();
    assert_eq!(out["data"]["groupMsgs"].as_array().unwrap().len(), 1);
    assert_eq!(out["data"]["hasMore"], 1);
    assert_eq!(out["data"]["lastMsgId"], "9");
}

#[tokio::test]
async fn fetch_history_self_cloud_uses_send2me_id_and_is_oa() {
    let api = api_with(|_| ok(json!({"groupMsgs": [], "hasMore": 0})));
    // Both the send2Me id and (because send2Me is set) the own uid are the self cloud.
    api.fetch_history("999", None, 50, None).await.unwrap();
    api.fetch_history("100", None, 50, None).await.unwrap();
    let reqs = sent(&api);
    assert_eq!(reqs.len(), 2);
    for req in &reqs {
        assert_eq!(req.path(), "/api/cm/getrecentv2");
        assert_eq!(
            params_of(req),
            json!({"groupId": "999", "globalMsgId": "9223372036854775807", "count": 50,
                   "msgIds": [], "imei": "imei-1", "src": 1, "isOA": 1})
        );
    }
    // A stranger 1-1 id is not self cloud.
    api.fetch_history("555", None, 50, None).await.unwrap();
    assert_eq!(last(&api).path(), "/api/preloadconvers/get-last-msgs");
}

// ---------------------------------------------------------------- send text

fn mention(uid: &str, pos: i64, len: i64, is_all: bool) -> olaz_wire::Mention {
    olaz_wire::Mention {
        uid: uid.to_owned(),
        pos,
        len,
        is_all,
    }
}

#[tokio::test]
async fn send_text_one_to_one_plain_payload_and_result() {
    let api = api_with(|_| ok(json!({"msgId": "8800112233"})));
    let res = api
        .send_text(&SendTextArgs {
            conv_id: "200",
            text: "xin chào",
            cli_msg_id: "1795000000123",
            ..SendTextArgs::default()
        })
        .await
        .unwrap();
    assert_eq!(res.msg_id, "8800112233");
    assert_eq!(res.cli_msg_id, "1795000000123");
    assert_eq!(res.ts_ms, NOW_MS);
    let req = last(&api);
    assert_eq!(req.path(), "/api/message/sms");
    assert_eq!(req.method, olaz_net::Method::Post);
    assert_service(&api, &req, "chat");
    assert_eq!(
        params_of(&req),
        json!({"message": "xin chào", "clientId": 1_795_000_000_123_i64, "imei": "imei-1",
               "ttl": 0, "toid": "200"})
    );
    assert_eq!(
        req.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
}

#[tokio::test]
async fn send_text_falls_back_to_client_id_and_generates_missing_one() {
    let api = api_ok();
    let res = api
        .send_text(&SendTextArgs {
            conv_id: "200",
            text: "hi",
            cli_msg_id: "not-a-number",
            ..SendTextArgs::default()
        })
        .await
        .unwrap();
    assert_eq!(res.msg_id, NOW_MS.to_string());
    assert_eq!(res.cli_msg_id, NOW_MS.to_string());
    assert_eq!(params_of(&last(&api))["clientId"], NOW_MS);
}

#[tokio::test]
async fn send_text_group_with_mentions() {
    let api = api_ok();
    let mentions = [mention("-1", 0, 4, true), mention("222", 5, 6, false)];
    api.send_text(&SendTextArgs {
        conv_id: "g555",
        text: "@all @Bob hi",
        cli_msg_id: "77",
        mentions: &mentions,
        ..SendTextArgs::default()
    })
    .await
    .unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/group/mention");
    assert_service(&api, &req, "group");
    let p = params_of(&req);
    assert_eq!(
        p,
        json!({
            "grid": "555",
            "message": "@all @Bob hi",
            "clientId": 77,
            "mentionInfo": r#"[{"len":4,"pos":0,"type":1,"uid":"-1"},{"len":6,"pos":5,"type":0,"uid":"222"}]"#,
            "language": "vi",
            "visibility": 0,
            "ttl": 0,
        })
    );
    assert!(p.get("imei").is_none());
    assert!(p.get("toid").is_none());

    // Plain group text without mentions stays on /api/group/sendmsg.
    api.send_text(&SendTextArgs {
        conv_id: "g555",
        text: "plain hi",
        cli_msg_id: "79",
        ..SendTextArgs::default()
    })
    .await
    .unwrap();
    let plain_req = last(&api);
    assert_eq!(plain_req.path(), "/api/group/sendmsg");
    assert_eq!(params_of(&plain_req)["imei"], "imei-1");

    // The same mention list is ignored for a 1-1 chat (stays /api/message/sms).
    api.send_text(&SendTextArgs {
        conv_id: "200",
        text: "x",
        cli_msg_id: "78",
        mentions: &mentions,
        ..SendTextArgs::default()
    })
    .await
    .unwrap();
    assert_eq!(last(&api).path(), "/api/message/sms");
    assert!(params_of(&last(&api)).get("mentionInfo").is_none());
}

#[tokio::test]
async fn send_text_all_mention_ignores_uid_text() {
    let api = api_ok();
    let mentions = [mention("whatever", 0, 4, true)];
    api.send_text(&SendTextArgs {
        conv_id: "g555",
        text: "@all",
        cli_msg_id: "1",
        mentions: &mentions,
        ..SendTextArgs::default()
    })
    .await
    .unwrap();
    // Golden shape from Swift JSONSerialization for the mention array (keys sorted here).
    assert_eq!(
        params_of(&last(&api))["mentionInfo"].as_str().unwrap(),
        r#"[{"len":4,"pos":0,"type":1,"uid":"-1"}]"#
    );
}

#[tokio::test]
async fn send_text_quote_one_to_one_and_group_payloads() {
    let api = api_ok();
    api.send_text(&SendTextArgs {
        conv_id: "200",
        text: "reply",
        cli_msg_id: "10",
        quote_msg_id: Some(" 9001 "),
        quote_cli_msg_id: Some("7001"),
        quote_owner_id: Some("300"),
        quote_text: Some("orig"),
        quote_ts_ms: Some(1_700_000_000_000),
        quote_type: Some(32),
        quote_attach: Some(r#"{"thumb":"t"}"#),
        quote_ttl_ms: 60_000,
        ..SendTextArgs::default()
    })
    .await
    .unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/message/quote");
    assert_eq!(
        params_of(&req),
        json!({"message": "reply", "clientId": 10, "qmsgOwner": "300", "qmsgId": 9001,
               "qmsgCliId": 7001, "qmsgType": 32, "qmsg": "orig", "qmsgTs": 1_700_000_000_000_i64,
               "qmsgTTL": 60_000, "qmsgAttach": "{\"thumb\":\"t\"}",
               "ttl": 0, "zsource": 101, "imei": "imei-1", "toid": "200"})
    );

    let mentions = [mention("222", 0, 4, false)];
    api.send_text(&SendTextArgs {
        conv_id: "g555",
        text: "reply",
        cli_msg_id: "11",
        quote_msg_id: Some("9002"),
        quote_owner_id: Some("0"),
        mentions: &mentions,
        ..SendTextArgs::default()
    })
    .await
    .unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/group/quote");
    let p = params_of(&req);
    // Owner "0" is me. Defaults: cli id = quote msg id, empty text, ts = now.
    assert_eq!(p["qmsgOwner"], "100");
    assert_eq!(p["qmsgCliId"], 9002);
    assert_eq!(p["qmsg"], "");
    assert_eq!(p["qmsgTs"], NOW_MS);
    assert_eq!(p["grid"], "555");
    assert_eq!(p["visibility"], 0);
    assert_eq!(p["language"], "vi");
    assert_eq!(p["qmsgAttach"], "{}");
    assert!(p.get("toid").is_none());
    assert_eq!(parsed_json_string(&p["mentionInfo"])[0]["uid"], "222");
}

/// The server may have posted the reply although its answer is lost: no second, plain copy.
#[tokio::test]
async fn send_text_quote_with_a_lost_answer_is_not_sent_again_as_plain() {
    let api = api_with(|_| Err(NetError::network(olaz_net::NetworkErrorKind::Timeout, "t")));
    api.send_text(&SendTextArgs {
        conv_id: "200",
        text: "t",
        cli_msg_id: "10",
        quote_msg_id: Some("9001"),
        ..SendTextArgs::default()
    })
    .await
    .unwrap_err();
    let paths: Vec<String> = sent(&api).iter().map(RequestSpec::path).collect();
    assert_eq!(paths, ["/api/message/quote"]);
}

#[tokio::test]
async fn send_text_quote_failure_falls_back_to_plain_and_zero_quote_is_plain() {
    let api = api_with(|req| {
        if req.path() == "/api/message/quote" {
            err(5)
        } else {
            ok(json!({"msgId": 12345}))
        }
    });
    let res = api
        .send_text(&SendTextArgs {
            conv_id: "200",
            text: "t",
            cli_msg_id: "10",
            quote_msg_id: Some("9001"),
            ..SendTextArgs::default()
        })
        .await
        .unwrap();
    assert_eq!(res.msg_id, "12345");
    let paths: Vec<String> = sent(&api).iter().map(RequestSpec::path).collect();
    assert_eq!(paths, ["/api/message/quote", "/api/message/sms"]);

    let api = api_ok();
    for q in ["0", "abc", ""] {
        api.send_text(&SendTextArgs {
            conv_id: "200",
            text: "t",
            cli_msg_id: "10",
            quote_msg_id: Some(q),
            ..SendTextArgs::default()
        })
        .await
        .unwrap();
        assert_eq!(last(&api).path(), "/api/message/sms");
    }

    // The plain send's own error is returned.
    let api = api_with(|_| err(-102));
    let e = api
        .send_text(&SendTextArgs {
            conv_id: "200",
            text: "t",
            cli_msg_id: "10",
            ..SendTextArgs::default()
        })
        .await
        .unwrap_err();
    assert!(e.is_auth_error());
}

// ---------------------------------------------------------------- typing / seen / unread

#[tokio::test]
async fn typing_payloads() {
    let api = api_ok();
    api.send_typing("200").await;
    let req = last(&api);
    assert_eq!(req.path(), "/api/message/typing");
    assert_service(&api, &req, "chat");
    assert_eq!(
        params_of(&req),
        json!({"toid": "200", "destType": 3, "imei": "imei-1"})
    );
    api.send_typing("g555").await;
    let req = last(&api);
    assert_eq!(req.path(), "/api/group/typing");
    assert_service(&api, &req, "group");
    assert_eq!(params_of(&req), json!({"grid": "555", "imei": "imei-1"}));
    // Errors are swallowed.
    let failing = api_with(|_| err(5));
    failing.send_typing("200").await;
    assert_eq!(sent(&failing).len(), 1);
}

#[tokio::test]
async fn seen_payloads_and_guards() {
    let api = api_ok();
    // Official `sendSeen` entry: cmi, gmi, si, di, mt, st, at, cmd, ts; imei on the 1-1 path too.
    let code = api.send_seen("200", " 9 ", "", "200", "100", "", 0).await;
    assert!(matches!(code, Some(Ok(0))));
    let req = last(&api);
    assert_eq!(req.path(), "/api/message/seenv2");
    let p = params_of(&req);
    assert_eq!(p["imei"], "imei-1");
    assert_eq!(
        parsed_json_string(&p["msgInfos"]),
        json!({"data": [{"gmi": "9", "cmi": "9", "si": "200", "di": "100", "mt": "webchat",
            "st": -1, "at": -1, "cmd": -1, "ts": -1}], "senderId": "200"})
    );
    api.send_seen(
        "g555",
        "9",
        "8",
        "300",
        "100",
        "chat.photo",
        1_700_000_000_000,
    )
    .await;
    let req = last(&api);
    assert_eq!(req.path(), "/api/group/seenv2");
    assert_service(&api, &req, "group");
    let p = params_of(&req);
    assert_eq!(p["imei"], "imei-1");
    assert_eq!(
        parsed_json_string(&p["msgInfos"]),
        json!({"data": [{"gmi": "9", "cmi": "8", "si": "300", "di": "555", "mt": "chat.photo",
            "st": -1, "at": -1, "cmd": -1, "ts": 1_700_000_000_000_i64}], "grid": "555"})
    );
    let before = sent(&api).len();
    assert!(
        api.send_seen("200", "  ", "1", "", "", "", 0)
            .await
            .is_none()
    );
    assert!(api.send_seen("", "9", "1", "", "", "", 0).await.is_none());
    assert_eq!(sent(&api).len(), before);
}

#[tokio::test]
async fn unread_mark_payloads() {
    let api = api_ok();
    api.set_unread_mark("200", true).await.unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/conv/addUnreadMark");
    assert_service(&api, &req, "conversation");
    let p = params_of(&req);
    assert_eq!(p.as_object().unwrap().len(), 1);
    assert_eq!(
        parsed_json_string(&p["param"]),
        json!({"convsGroup": [], "convsUser": [{"id": "200", "cliMsgId": "-1", "fromUid": "-1", "ts": NOW_MS}],
               "imei": "imei-1"})
    );
    api.set_unread_mark("g555", false).await.unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/conv/removeUnreadMark");
    assert_eq!(
        parsed_json_string(&params_of(&req)["param"]),
        json!({"convsGroup": ["555"], "convsUser": [], "convsGroupData": [{"id": "555", "ts": NOW_MS}],
               "convsUserData": []})
    );
    api.set_unread_mark("200", false).await.unwrap();
    assert_eq!(
        parsed_json_string(&params_of(&last(&api))["param"]),
        json!({"convsGroup": [], "convsUser": ["200"], "convsGroupData": [],
               "convsUserData": [{"id": "200", "ts": NOW_MS}]})
    );
    let failing = api_with(|_| err(5));
    assert!(failing.set_unread_mark("200", true).await.is_err());
}

// ---------------------------------------------------------------- recall / delete / reaction

#[tokio::test]
async fn recall_message_posts_built_request() {
    let api = api_ok();
    api.recall_message("200", "9001", "7001", false)
        .await
        .unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/message/undo");
    assert_service(&api, &req, "chat");
    assert_eq!(
        params_of(&req),
        json!({"msgId": "9001", "clientId": NOW_MS, "cliMsgIdUndo": "7001", "toid": "200"})
    );
    api.recall_message("g555", "9002", "", true).await.unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/e2ee/pc/group/undoMsg");
    assert_service(&api, &req, "group_e2e");
    assert_eq!(
        params_of(&req),
        json!({"msgId": "9002", "clientId": NOW_MS + 1, "cliMsgIdUndo": "9002",
               "grid": "555", "visibility": 0, "imei": "imei-1"})
    );
}

#[tokio::test]
async fn delete_message_for_me_payloads() {
    let api = api_ok();
    api.delete_message_for_me("200", "9001", "7001", "300", false)
        .await
        .unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/message/delete");
    assert_service(&api, &req, "chat");
    assert_eq!(
        params_of(&req),
        json!({"cliMsgId": NOW_MS, "onlyMe": 1, "imei": "imei-1", "toid": "200",
               "msgs": [{"cliMsgId": "7001", "globalMsgId": "9001", "ownerId": "300", "destId": "100"}]})
    );
    // My own message, "0" on the wire (Cloud của tôi, or sent from the phone): owner is my real uid.
    api.delete_message_for_me("999", "9003", "7003", "0", false)
        .await
        .unwrap();
    assert_eq!(
        params_of(&last(&api))["msgs"],
        json!([{"cliMsgId": "7003", "globalMsgId": "9003", "ownerId": "100", "destId": "999"}])
    );
    // Empty cli id -> msg id; empty sender -> own uid.
    api.delete_message_for_me("g555", "9002", "", "", false)
        .await
        .unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/group/deletemsg");
    assert_service(&api, &req, "group");
    assert_eq!(
        params_of(&req),
        json!({"cliMsgId": NOW_MS + 2, "onlyMe": 1, "imei": "imei-1", "grid": "555",
               "msgs": [{"cliMsgId": "9002", "globalMsgId": "9002", "ownerId": "100", "destId": "555"}]})
    );
    // Somebody else's message in a group: the owner is theirs, the destination stays the group.
    api.delete_message_for_me("g555", "9004", "7004", "300", false)
        .await
        .unwrap();
    assert_eq!(
        params_of(&last(&api))["msgs"],
        json!([{"cliMsgId": "7004", "globalMsgId": "9004", "ownerId": "300", "destId": "555"}])
    );
    // E2EE messages have their own endpoints.
    api.delete_message_for_me("200", "9005", "7005", "0", true)
        .await
        .unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/e2ee/pc/message/delete");
    assert_service(&api, &req, "chat_e2e");
    assert_eq!(params_of(&req)["destType"], 3);
    api.delete_message_for_me("g555", "9006", "7006", "300", true)
        .await
        .unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/e2ee/pc/group/deleteMsg");
    assert_service(&api, &req, "group_e2e");
}

#[tokio::test]
async fn send_reaction_posts_to_reaction_service() {
    let api = api_ok();
    let id = api
        .send_reaction("g555", "99001", "27001", "/-strong", 3, 46, None)
        .await
        .unwrap();
    assert_eq!(id, NOW_MS);
    let req = last(&api);
    assert_eq!(req.path(), "/api/group/reaction");
    assert_service(&api, &req, "reaction");
    let p = params_of(&req);
    assert_eq!(p["grid"], "555");
    assert_eq!(p["imei"], "imei-1");
    assert_eq!(p["react_list"][0]["clientId"], NOW_MS);
    let id2 = api
        .send_reaction("200", "88001", "17001", "/-heart", 5, 1, Some(42))
        .await
        .unwrap();
    assert_eq!(id2, 42);
    assert_eq!(params_of(&last(&api))["toid"], "200");
}

// ---------------------------------------------------------------- errors

#[tokio::test]
async fn api_error_exposes_session_error_and_auth_flag() {
    let api = api_with(|_| err(600));
    let e = api.fetch_pinned_conversations().await.unwrap_err();
    assert!(e.is_auth_error());
    assert_eq!(e.session_error().unwrap().code, 600);
    assert_eq!(e.session_error().unwrap().url, "/api/pinconvers/list");

    let unauth = ZaloApi::new(SessionClient::new(
        MockTransport::scripted(vec![]),
        "i".to_owned(),
        "n".to_owned(),
    ));
    // A call that carries encrypted params needs the session key.
    let e = unauth.fetch_archived_chats().await.unwrap_err();
    assert_eq!(e, ApiError::Net(NetError::NotAuthenticated));
}

/// Rich text: `textProperties` rides along unchanged on the plain and the quote payload (official `buildMsgParams`).
#[tokio::test]
async fn send_text_carries_text_properties() {
    let api = api_with(|_| ok(json!({"msgId": "8800112299"})));
    let tp = r#"{"styles":[{"len":3,"st":"b","start":0}],"ver":0}"#;
    api.send_text(&SendTextArgs {
        conv_id: "200",
        text: "Đậm",
        cli_msg_id: "1795000000999",
        text_properties: Some(tp),
        ..SendTextArgs::default()
    })
    .await
    .unwrap();
    assert_eq!(
        params_of(&last(&api))["textProperties"].as_str().unwrap(),
        tp
    );
    api.send_text(&SendTextArgs {
        conv_id: "200",
        text: "x",
        cli_msg_id: "1",
        ..SendTextArgs::default()
    })
    .await
    .unwrap();
    assert!(params_of(&last(&api)).get("textProperties").is_none());
}

// ---------------------------------------------------------------- U3 conversation action endpoints

#[tokio::test]
async fn update_pinned_conversation_formats_user_and_group_wire_ids() {
    let api = api_ok();
    api.update_pinned_conversation("3000202", true)
        .await
        .unwrap();
    let req = last(&api);
    assert_service(&api, &req, "conversation");
    assert_eq!(req.path(), "/api/pinconvers/updatev2");
    assert_eq!(
        params_of(&req),
        json!({"actionType": 1, "conversations": ["u3000202"], "tab": 0})
    );

    api.update_pinned_conversation("g900001", false)
        .await
        .unwrap();
    let req = last(&api);
    assert_eq!(
        params_of(&req),
        json!({"actionType": 2, "conversations": ["g900001"], "tab": 0})
    );
}

#[tokio::test]
async fn update_archived_chat_uses_tracked_version_and_action_type() {
    let api = api_with(|req| {
        if req.path() == "/api/archivedchat/list" {
            ok(json!({"version": 7, "items": []}))
        } else {
            ok(json!({}))
        }
    });
    api.fetch_archived_chats().await.unwrap();
    assert_eq!(api.archived_version(), 7);

    api.update_archived_chat("3000271", true).await.unwrap();
    let req = last(&api);
    assert_service(&api, &req, "label");
    assert_eq!(req.path(), "/api/archivedchat/update");
    assert_eq!(
        params_of(&req),
        json!({
            "ids": [{"id": "3000271", "type": 0}],
            "version": 7,
            "actionType": 0,
            "imei": "imei-1",
        })
    );

    api.update_archived_chat("g555", false).await.unwrap();
    let req = last(&api);
    assert_eq!(
        params_of(&req),
        json!({
            "ids": [{"id": "555", "type": 1}],
            "version": 7,
            "actionType": 1,
            "imei": "imei-1",
        })
    );
}

#[tokio::test]
async fn update_conversation_labels_tracks_version_across_calls() {
    let api = api_with(|_| ok(json!({"version": 42})));
    api.update_conversation_labels(r#"[{"id":1}]"#)
        .await
        .unwrap();
    let req = last(&api);
    assert_service(&api, &req, "label");
    assert_eq!(req.path(), "/api/convlabel/update");
    assert_eq!(
        params_of(&req),
        json!({"labelData": r#"[{"id":1}]"#, "version": 0, "imei": "imei-1"})
    );
    assert_eq!(api.label_version(), 42);

    api.update_conversation_labels(r#"[]"#).await.unwrap();
    assert_eq!(params_of(&last(&api))["version"], json!(42));
}

#[tokio::test]
async fn delete_conversation_names_the_last_message() {
    let api = api_ok();
    api.delete_conversation("3000281", "9001", "7001", "3000281", false)
        .await
        .unwrap();
    let req = last(&api);
    assert_service(&api, &req, "chat");
    assert_eq!(req.path(), "/api/message/deleteconver");
    assert_eq!(
        params_of(&req),
        json!({
            "toid": "3000281",
            "cliMsgId": NOW_MS.to_string(),
            "conver": {"ownerId": "3000281", "cliMsgId": "7001", "globalMsgId": "9001"},
            "onlyMe": 1,
            "imei": "imei-1",
        })
    );

    // My own last message, "0" on the wire.
    api.delete_conversation("g888", "9002", "7002", "0", false)
        .await
        .unwrap();
    let req = last(&api);
    assert_service(&api, &req, "group");
    assert_eq!(req.path(), "/api/group/deleteconver");
    let p = params_of(&req);
    assert_eq!(p["grid"], json!("888"));
    assert_eq!(p["conver"]["ownerId"], json!("100"));

    api.delete_conversation("200", "9003", "7003", "200", true)
        .await
        .unwrap();
    let req = last(&api);
    assert_service(&api, &req, "chat_e2e");
    assert_eq!(req.path(), "/api/e2ee/pc/message/deleteconver");
    assert_eq!(params_of(&req)["destType"], 3);
}

#[tokio::test]
async fn hidden_conversation_endpoints_match_wire_contract() {
    let api = api_with(|req| match req.path().as_str() {
        "/api/hiddenconvers/get-all" => ok(json!({
            "pin": " 81DC9BDB52D04DC20036DBD8313ED055 ",
            "threads": [
                {"thread_id": " 3000301 ", "is_group": 0},
                {"threadId": "90001", "isGroup": true},
                {"thread_id": "3000301", "is_group": 0},
                {"thread_id": "0", "is_group": 0},
                {"thread_id": "g0", "is_group": 1}
            ]
        })),
        _ => ok(json!({})),
    });

    let snap = api.fetch_hidden_conversations().await.unwrap();
    assert_eq!(snap.pin, "81dc9bdb52d04dc20036dbd8313ed055");
    assert_eq!(snap.thread_ids, vec!["3000301", "g90001"]);
    let req = last(&api);
    assert_service(&api, &req, "conversation");
    assert_eq!(req.path(), "/api/hiddenconvers/get-all");
    assert_eq!(params_of(&req), json!({"imei": "imei-1"}));

    api.set_hidden_conversation("3000301", true).await.unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/hiddenconvers/add-remove");
    assert_eq!(
        params_of(&req),
        json!({
            "add_threads": r#"[{"is_group":0,"thread_id":"3000301"}]"#,
            "del_threads": "[]",
            "imei": "imei-1",
        })
    );

    api.set_hidden_conversation("g90001", false).await.unwrap();
    assert_eq!(
        params_of(&last(&api)),
        json!({
            "add_threads": "[]",
            "del_threads": r#"[{"is_group":1,"thread_id":"90001"}]"#,
            "imei": "imei-1",
        })
    );

    api.update_hidden_pin("1234").await.unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/hiddenconvers/update-pin");
    assert_eq!(
        params_of(&req),
        json!({
            "new_pin": "81dc9bdb52d04dc20036dbd8313ed055",
            "imei": "imei-1",
        })
    );

    let err = api.update_hidden_pin("").await.unwrap_err();
    assert_eq!(
        err,
        ApiError::Net(NetError::InvalidUrl("hiddenconvers:update-pin".to_owned()))
    );

    api.reset_hidden_pin().await.unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/hiddenconvers/reset");
    assert!(req.query_value("params").is_none());
}

#[tokio::test]
async fn friend_request_lists_and_reset_state() {
    let api = api_with(|req| match req.path().as_str() {
        "/api/friend/requested/list" => ok(json!({
            "list": [
                {"userId": "3001", "displayName": "Sent One", "message": "hi", "time": 1700000001000_i64}
            ]
        })),
        "/api/friend/recommendsv2/list" => ok(json!({
            "recommItems": [
                {"dataInfo": {"recommType": 1, "userId": "9999"}},
                {"dataInfo": {"recommType": 2, "userId": "3002", "displayName": "Older", "recommInfo": {"message": "m1"}, "recommTime": 100}},
                {"dataInfo": {"recommType": 2, "userId": "3003", "displayName": "Newer", "message": "m2", "friendRequestFetchTime": 200}}
            ]
        })),
        "/api/archivedchat/list" => ok(json!({"items": [], "version": 7})),
        _ => ok(json!({})),
    });

    let sent = api.fetch_sent_friend_requests().await.unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["userId"], "3001");
    let req = last(&api);
    assert_service(&api, &req, "friend");
    assert_eq!(req.path(), "/api/friend/requested/list");
    assert_eq!(
        params_of(&req),
        json!({"page": 1, "count": 100, "avatar_size": 120})
    );

    let recv = api.fetch_received_friend_requests().await.unwrap();
    assert_eq!(recv.len(), 2);
    assert_eq!(recv[0]["userId"], "3003");
    assert_eq!(recv[0]["message"], "m2");
    assert_eq!(recv[0]["time"], 200);
    assert_eq!(recv[1]["userId"], "3002");
    assert_eq!(recv[1]["message"], "m1");
    assert_eq!(recv[1]["time"], 100);
    let req = last(&api);
    assert_service(&api, &req, "friend");
    assert_eq!(req.path(), "/api/friend/recommendsv2/list");
    assert_eq!(params_of(&req), json!({"imei": "imei-1"}));

    assert_eq!(received_friend_request_rows(None).len(), 0);
    assert_eq!(
        received_friend_request_rows(Some(&json!({"recommItems": "bad"}))).len(),
        0
    );

    let _ = api.fetch_archived_chats().await.unwrap();
    assert_eq!(api.archived_version(), 7);
    api.reset_state();
    assert_eq!(api.archived_version(), 0);
}

// ---------------------------------------------------------------- U5 send_text args & error Display

#[tokio::test]
async fn send_text_group_mentions_text_properties_urgency_and_ttl_match_send_jsonl() {
    let api = api_with(|_| ok(json!({"msgId": "9001"})));

    let mentions = vec![
        olaz_wire::Mention {
            uid: "3000504".to_owned(),
            pos: 0,
            len: 6,
            is_all: false,
        },
        olaz_wire::Mention {
            uid: "-1".to_owned(),
            pos: 7,
            len: 4,
            is_all: true,
        },
    ];
    let styles_1 = vec![olaz_wire::TextStyle {
        start: 12,
        len: 5,
        st: "b".to_owned(),
    }];
    let params_1 = SendTextParams {
        conv_id: "g500504".to_owned(),
        text: "@Alice @All Hello".to_owned(),
        cli_msg_id: "5000000000004".to_owned(),
        mentions,
        text_properties: olaz_wire::text_properties_json(&styles_1),
        ttl: 0,
        urgency: 1,
        ..SendTextParams::default()
    };
    api.send_text(&params_1.as_args()).await.unwrap();
    let req1 = last(&api);
    assert_service(&api, &req1, "group");
    assert_eq!(req1.path(), "/api/group/mention");
    assert_eq!(
        params_of(&req1),
        json!({
            "clientId": 5000000000004i64,
            "grid": "500504",
            "language": "vi",
            "mentionInfo": r#"[{"len":6,"pos":0,"type":0,"uid":"3000504"},{"len":4,"pos":7,"type":1,"uid":"-1"}]"#,
            "message": "@Alice @All Hello",
            "metaData": {"urgency": 1},
            "textProperties": r#"{"styles":[{"len":5,"st":"b","start":12}],"ver":0}"#,
            "ttl": 0,
            "visibility": 0,
        })
    );

    // Urgency 2 without mentions, plus non-zero TTL on 1-1 plain.
    let styles_2 = vec![olaz_wire::TextStyle {
        start: 0,
        len: 6,
        st: "i".to_owned(),
    }];
    let params_2 = SendTextParams {
        conv_id: "g500504".to_owned(),
        text: "Urgent notice".to_owned(),
        cli_msg_id: "5000000000005".to_owned(),
        text_properties: olaz_wire::text_properties_json(&styles_2),
        ttl: 0,
        urgency: 2,
        ..SendTextParams::default()
    };
    api.send_text(&params_2.as_args()).await.unwrap();
    let req2 = last(&api);
    assert_eq!(
        params_of(&req2),
        json!({
            "clientId": 5000000000005i64,
            "grid": "500504",
            "imei": "imei-1",
            "message": "Urgent notice",
            "metaData": {"urgency": 2},
            "textProperties": r#"{"styles":[{"len":6,"st":"i","start":0}],"ver":0}"#,
            "ttl": 0,
            "visibility": 0,
        })
    );

    let ttl_params = SendTextParams {
        conv_id: "3000505".to_owned(),
        text: "Ephemeral hello".to_owned(),
        cli_msg_id: "5000000000005".to_owned(),
        ttl: 86_400_000,
        urgency: 0,
        ..SendTextParams::default()
    };
    api.send_text(&ttl_params.as_args()).await.unwrap();
    let req3 = last(&api);
    assert_service(&api, &req3, "chat");
    assert_eq!(req3.path(), "/api/message/sms");
    assert_eq!(
        params_of(&req3),
        json!({
            "clientId": 5000000000005i64,
            "imei": "imei-1",
            "message": "Ephemeral hello",
            "toid": "3000505",
            "ttl": 86_400_000i64,
        })
    );
    assert!(params_of(&req3).get("metaData").is_none());
    assert!(params_of(&req3).get("textProperties").is_none());

    // Redacted Debug never leaks message text.
    let dbg = format!("{ttl_params:?}");
    assert!(!dbg.contains("Ephemeral hello"));
}

#[tokio::test]
async fn send_text_quote_carries_text_properties_ttl_urgency_and_preserves_on_fallback() {
    let styles = vec![olaz_wire::TextStyle {
        start: 0,
        len: 4,
        st: "b".to_owned(),
    }];
    let tp = olaz_wire::text_properties_json(&styles).unwrap();
    let mentions = vec![olaz_wire::Mention {
        uid: " 300 ".to_owned(),
        pos: 0,
        len: 4,
        is_all: false,
    }];

    // Quote succeeds: carries textProperties, metaData.urgency, ttl, and mentionInfo.
    let api = api_with(|_| ok(json!({"msgId": "9010"})));
    let req_params = SendTextParams {
        conv_id: "g555".to_owned(),
        text: "@Bob hi".to_owned(),
        cli_msg_id: "7001".to_owned(),
        quote_msg_id: Some("8003001".to_owned()),
        quote_cli_msg_id: Some("8003001".to_owned()),
        quote_owner_id: Some("3000503".to_owned()),
        quote_text: Some(String::new()),
        quote_ts_ms: Some(1_700_000_003_000),
        quote_type: Some(1),
        quote_attach: None,
        quote_ttl_ms: 0,
        mentions: mentions.clone(),
        text_properties: Some(tp.clone()),
        ttl: 3_600_000,
        urgency: 1,
    };
    api.send_text(&req_params.as_args()).await.unwrap();
    let q_req = last(&api);
    assert_eq!(q_req.path(), "/api/group/quote");
    let q_p = params_of(&q_req);
    assert_eq!(q_p["qmsg"], "");
    assert_eq!(q_p["qmsgId"], 8_003_001i64);
    assert_eq!(q_p["qmsgCliId"], 8_003_001i64);
    assert_eq!(q_p["qmsgOwner"], "3000503");
    assert_eq!(q_p["qmsgTs"], 1_700_000_003_000i64);
    assert_eq!(q_p["qmsgType"], 1);
    assert_eq!(q_p["zsource"], 101);
    assert_eq!(q_p["ttl"], 3_600_000i64);
    assert_eq!(q_p["metaData"], json!({"urgency": 1}));
    assert_eq!(q_p["textProperties"], tp);
    assert_eq!(
        q_p["mentionInfo"],
        r#"[{"len":4,"pos":0,"type":0,"uid":"300"}]"#
    );

    // Quote fails -> fallback with mentions goes to /api/group/mention preserving ttl, urgency, textProperties, mentions, language.
    let api_fb = api_with(|req| {
        if req.path().ends_with("/quote") {
            err(112)
        } else {
            ok(json!({"msgId": "9011"}))
        }
    });
    api_fb.send_text(&req_params.as_args()).await.unwrap();
    let fb_req = last(&api_fb);
    assert_eq!(fb_req.path(), "/api/group/mention");
    let fb_p = params_of(&fb_req);
    assert_eq!(fb_p["language"], "vi");
    assert!(fb_p.get("imei").is_none());
    assert_eq!(fb_p["ttl"], 3_600_000i64);
    assert_eq!(fb_p["metaData"], json!({"urgency": 1}));
    assert_eq!(fb_p["textProperties"], tp);
    assert_eq!(
        fb_p["mentionInfo"],
        r#"[{"len":4,"pos":0,"type":0,"uid":"300"}]"#
    );
}

#[tokio::test]
async fn api_error_display_without_url_matches_swift_send_fail_log() {
    let api = api_with(|_| {
        reply(&json!({
            "error_code": 112,
            "error_message": "Send failed",
        }))
    });
    let err = api
        .send_text(&SendTextArgs {
            conv_id: "3000507",
            text: "Will fail",
            cli_msg_id: "5000000000007",
            ..SendTextArgs::default()
        })
        .await
        .unwrap_err();

    // Standard Display keeps the URL suffix (required by session.jsonl qr_server_error).
    assert_eq!(
        err.to_string(),
        "Zalo error 112: Send failed (/api/message/sms)"
    );
    // Log Display drops the URL suffix (required by send.jsonl send_fail).
    assert_eq!(err.display_without_url(), "Zalo error 112: Send failed");
    assert_eq!(
        format!("sendText failed: {}", err.display_without_url()),
        "sendText failed: Zalo error 112: Send failed"
    );

    // Non-session variants delegate unchanged to Display.
    let http_err = ApiError::Net(NetError::Http {
        status: 502,
        body: "bad gateway".to_owned(),
    });
    assert_eq!(http_err.display_without_url(), http_err.to_string());
    let unauth_err = ApiError::Net(NetError::NotAuthenticated);
    assert_eq!(unauth_err.display_without_url(), unauth_err.to_string());
}

#[tokio::test]
async fn send_contact_card_direct_group_phone_and_fallback() {
    // 1-1 with phone and explicit client_id
    let api = api_with(|_| ok(json!({"msgId": "88001"})));
    let res = api
        .send_contact_card(&SendContactCardParams {
            conv_id: " 30001 ".to_owned(),
            card_uid: " 90001 ".to_owned(),
            phone: Some("+84901234567".to_owned()),
            client_id: Some(7_000_001),
            ttl_ms: 86_400_000,
        })
        .await
        .unwrap();
    assert_eq!(res.msg_id, "88001");
    assert_eq!(res.cli_msg_id, "7000001");
    let req = last(&api);
    assert_eq!(req.path(), "/api/message/contact");
    let p = params_of(&req);
    assert_eq!(p["toId"], "30001");
    assert_eq!(p["contactId"], "90001");
    assert_eq!(p["clientId"], 7_000_001i64);
    assert_eq!(p["ttl"], 86_400_000);
    assert_eq!(p["phone"], "+84901234567");
    assert!(p.get("grid").is_none());
    assert!(p.get("visibility").is_none());

    // Group without phone (empty phone omitted) + empty msgId falls back to cli_msg_id
    let api_grp = api_with(|_| ok(json!({})));
    let res_grp = api_grp
        .send_contact_card(&SendContactCardParams {
            conv_id: "g555".to_owned(),
            card_uid: "90002".to_owned(),
            phone: Some(String::new()),
            client_id: Some(7_000_002),
            ttl_ms: 0,
        })
        .await
        .unwrap();
    assert_eq!(res_grp.msg_id, "7000002");
    assert_eq!(res_grp.cli_msg_id, "7000002");
    let req_grp = last(&api_grp);
    assert_eq!(req_grp.path(), "/api/group/contact");
    let pg = params_of(&req_grp);
    assert_eq!(pg["grid"], "555");
    assert_eq!(pg["visibility"], 0);
    assert_eq!(pg["contactId"], "90002");
    assert_eq!(pg["clientId"], 7_000_002i64);
    assert!(pg.get("toId").is_none());
    assert!(pg.get("phone").is_none());

    // Debug impl is shape-only (ADR-008)
    let dbg = format!(
        "{:?}",
        SendContactCardParams {
            conv_id: "secret-conv".to_owned(),
            card_uid: "secret-uid".to_owned(),
            phone: Some("+84999999999".to_owned()),
            client_id: Some(12345),
            ttl_ms: 0,
        }
    );
    assert!(!dbg.contains("secret-conv"));
    assert!(!dbg.contains("secret-uid"));
    assert!(!dbg.contains("84999999999"));
    assert!(dbg.contains("has_phone: true"));
    assert!(dbg.contains("has_client_id: true"));
}

// ---------------------------------------------------------------- Global IDs

fn gid_input(req: &RequestSpec) -> Vec<String> {
    let p = params_of(req);
    if req.path() == "/api/gid/decrypt" {
        serde_json::from_str(p["globalUids"].as_str().unwrap()).unwrap()
    } else {
        serde_json::from_value(p["noiseUids"].clone()).unwrap()
    }
}

#[tokio::test]
async fn gid_reads_production_envelope_after_transport_decryption() {
    const SYNC_SENDER_GID: &str = "Ab+/EFghIJklMNopQRstUVwxYZ012345";
    const SYNC_SENDER_UID: u64 = 7_412_345_678_901_234_567;
    const OTHER_GID: &str = "Zi+Pw/qrUp4zQHKaTi6L9012ScXMeogu";
    let api = api_with(|req| {
        let map = match req.path().as_str() {
            "/api/gid/decrypt" => {
                assert_eq!(gid_input(req), [SYNC_SENDER_GID]);
                json!({SYNC_SENDER_GID: SYNC_SENDER_UID})
            }
            "/api/gid/encrypt" => {
                assert_eq!(gid_input(req), ["222"]);
                json!({"222": OTHER_GID})
            }
            _ => panic!("unexpected gid endpoint"),
        };
        // Zalo PC decrypts the outer response and reads the map from result.data.data.
        let inner = json!({"error_code": 0, "data": {"data": map}});
        ok(json!(
            olaz_crypto::encode_aes(KEY, &inner.to_string()).unwrap()
        ))
    });

    let decrypted = api
        .decrypt_global_ids(&strs(&[SYNC_SENDER_GID]))
        .await
        .unwrap();
    let encrypted = api.encrypt_global_ids(&strs(&["222"])).await.unwrap();
    assert_eq!(
        (decrypted, encrypted),
        (
            [(SYNC_SENDER_GID.to_owned(), SYNC_SENDER_UID.to_string())].into(),
            [("222".to_owned(), OTHER_GID.to_owned())].into(),
        )
    );
}

#[tokio::test]
async fn gid_decrypt_splits_414_and_431_and_caches_all_successes() {
    for status in [414, 431] {
        let ids: Vec<_> = (1..=200).map(|i| format!("{i:032x}")).collect();
        let api = api_with(move |req| {
            assert_eq!(req.method, olaz_net::http::Method::Get);
            let ids = gid_input(req);
            if ids.len() > 7 {
                return Ok(RawResponse::new(status, Vec::new()));
            }
            let data: Map<String, Value> = ids
                .into_iter()
                .map(|id| {
                    let uid = u64::from_str_radix(&id, 16).unwrap() + 1000;
                    (id, json!(uid.to_string()))
                })
                .collect();
            ok(Value::Object(data))
        });
        let resolved = api.decrypt_global_ids(&ids).await.unwrap();
        assert_eq!(resolved.len(), 200);
        let requests = sent(&api);
        assert!(requests.iter().all(|r| gid_input(r).len() <= 50));
        assert!(requests.iter().all(|r| r.url.len() < 4096));
        assert_eq!(api.decrypt_global_ids(&ids).await.unwrap(), resolved);
        assert_eq!(sent(&api).len(), requests.len());
    }
}

#[tokio::test]
async fn gid_encrypt_keeps_array_type_and_splits_transient_failures() {
    let api = api_with(|req| {
        assert_eq!(req.path(), "/api/gid/encrypt");
        let ids = gid_input(req);
        if ids.len() > 2 {
            return Err(NetError::Network {
                kind: olaz_net::NetworkErrorKind::Other,
                message: "fixture".into(),
            });
        }
        ok(Value::Object(
            ids.into_iter()
                .map(|id| (format!("u{id}"), json!(format!("gid-{id}"))))
                .collect(),
        ))
    });
    let ids: Vec<_> = (1..=8).map(|i| format!("u{i}")).collect();
    assert_eq!(api.encrypt_global_ids(&ids).await.unwrap().len(), 8);
    assert!(
        sent(&api)
            .iter()
            .all(|r| params_of(r)["noiseUids"].is_array())
    );
    api.reset_state();
    assert_eq!(api.encrypt_global_ids(&ids).await.unwrap().len(), 8);
}

#[tokio::test]
async fn gid_failure_is_bounded_not_cached_and_auth_never_splits() {
    let mut count = 0;
    let api = api_with(move |_| {
        count += 1;
        if count <= 2 {
            return err(112);
        }
        ok(json!({"global-fixture": "123"}))
    });
    let ids = strs(&["global-fixture"]);
    assert!(api.decrypt_global_ids(&ids).await.unwrap().is_empty());
    assert_eq!(sent(&api).len(), 2);
    assert_eq!(
        api.decrypt_global_ids(&ids).await.unwrap()["global-fixture"],
        "123"
    );
    let api = api_with(|_| err(600));
    assert!(
        api.decrypt_global_ids(&strs(&["a", "b"]))
            .await
            .unwrap_err()
            .is_auth_error()
    );
    assert_eq!(sent(&api).len(), 1);
}

#[tokio::test]
async fn legacy_200_gid_get_exceeds_common_path_limit() {
    let ids: Vec<_> = (1..=200).map(|i| format!("{i:032x}")).collect();
    let api = api_ok();
    api.client()
        .get(
            &olaz_net::ApiRequest::new("profile", "/api/gid/decrypt")
                .payload(json!({"globalUids": json!(ids).to_string()})),
        )
        .await
        .unwrap();
    // Same encrypted query builder before/after #27: this is independent of HTTP version.
    assert!(last(&api).url.len() > 8192);
}

/// Port of Swift `FriendRequestListTests` (deleted with `ZaloSessionClient.receivedFriendRequestRows`):
/// 64-bit ids survive, items without `dataInfo` are skipped, a missing message reads as "".
#[test]
fn received_friend_request_rows_keep_big_ids_and_default_message() {
    let data = parse_any(
        r#"{"recommItems":[
          {"dataInfo":{"userId":"111","displayName":"A","avatar":"a.jpg","recommType":1,"recommTime":5}},
          {"dataInfo":{"userId":"222","displayName":"B","zaloName":"b","avatar":"b.jpg","recommType":2,
                       "recommTime":100,"recommInfo":{"message":"Xin chào","source":3}}},
          {"dataInfo":{"userId":"8000000000000000001","displayName":"C","recommType":2,"recommTime":300}},
          {"noData":true}
        ]}"#
        .as_bytes(),
    )
    .unwrap();
    let rows = received_friend_request_rows(Some(&data));
    let ids: Vec<String> = rows.iter().map(|r| r["userId"].to_string()).collect();
    assert_eq!(ids, ["\"8000000000000000001\"", "\"222\""]);
    assert_eq!(rows[1]["message"], "Xin chào");
    assert_eq!(rows[1]["time"], 100);
    assert_eq!(rows[0]["message"], "");
    assert!(received_friend_request_rows(Some(&json!({"recommItems": "x"}))).is_empty());
}

/// Port of Swift `Stage4FeaturesTests.reminderRespondersBuilderAndNetworkPayload` (deleted with
/// `ZaloAPIService+Features.swift`): a GET to `group_board` with `{eventId}`.
#[tokio::test]
async fn fetch_reminder_responders_is_a_group_board_get() {
    let api = api_with(|_| ok(json!({"accept": ["100", "201"], "reject": ["202"]})));
    api.fetch_reminder_responders("evt_99").await.unwrap();
    let req = last(&api);
    assert_eq!(req.method, olaz_net::Method::Get);
    assert_service(&api, &req, "group_board");
    assert_eq!(req.path(), "/api/board/topic/listResponseEvent");
    assert_eq!(params_of(&req), json!({"eventId": "evt_99"}));
}

// ------------------------------------------------- privacy, quick messages, report, note, GIF (ADR-033)

/// Port of Swift `ReportPrivacyTests` + `fetchPrivacyAPI` / `updatePrivacyAPI` wire shapes.
#[tokio::test]
async fn privacy_values_defaults_and_wire() {
    assert_eq!(privacy_value(Some(&json!(0))), Some(0));
    assert_eq!(privacy_value(Some(&json!(4))), Some(4));
    assert_eq!(privacy_value(Some(&json!(false))), Some(0));
    assert_eq!(privacy_value(Some(&json!(true))), Some(1));
    assert_eq!(privacy_value(None), None);

    let api = api_with(|_| {
        ok(
            json!({"show_online_status": 0, "receive_message": 2, "accept_stranger_call": 4,
                  "add_friend_via_qr": true, "other_key": 7}),
        )
    });
    let map = api.fetch_privacy_settings().await.unwrap();
    assert_eq!(map["show_online_status"], 0);
    assert_eq!(map["display_seen_status"], 1); // missing reads as on
    assert_eq!(map["receive_message"], 2);
    assert_eq!(map["accept_stranger_call"], 4);
    assert_eq!(map["add_friend_via_qr"], 1);
    assert!(!map.contains_key("view_birthday")); // missing picker is left out
    assert!(!map.contains_key("other_key"));
    let req = last(&api);
    assert_eq!(req.method, olaz_net::Method::Get);
    assert_service(&api, &req, "auth");
    assert_eq!(req.path(), "/api/setting/me");
    assert!(req.query_value("params").is_none());

    api.update_privacy_setting("display_seen_status", 0)
        .await
        .unwrap();
    let req = last(&api);
    assert_eq!(req.method, olaz_net::Method::Get);
    assert_eq!(req.path(), "/api/setting/update");
    assert_eq!(params_of(&req), json!({"display_seen_status": 0}));
    api.update_privacy_setting("accept_stranger_call", 4)
        .await
        .unwrap();
    assert_eq!(params_of(&last(&api)), json!({"accept_stranger_call": 4}));
}

/// Port of Swift `QuickMessageTests.listAndMatches` (parse + payload) + the four endpoints.
#[tokio::test]
async fn quick_messages_parse_payload_and_wire() {
    let rows = parse_quick_messages(
        json!({"items": [
            {"id": 11, "keyword": "chao", "message": {"title": "Xin chào bạn", "params": ""}},
            {"id": 12, "keyword": "camon", "message": {"title": "Cảm ơn nhé"}},
            {"id": 13, "keyword": "", "message": {"title": "x"}}
        ]})
        .as_object()
        .unwrap(),
    );
    assert_eq!(
        rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["11", "12"]
    );
    assert_eq!(rows[0].text, "Xin chào bạn");
    let p = quick_message_payload(" hi ", "Hello");
    assert_eq!(p["keyword"], "hi");
    assert_eq!(p["message"]["title"], "Hello");

    let api = api_with(|req| match req.path().as_str() {
        "/api/quickmessage/list" => {
            ok(json!({"items": [{"id": 7, "keyword": "a", "message": {"title": "A"}}]}))
        }
        _ => ok(json!({})),
    });
    let listed = api.fetch_quick_messages().await.unwrap();
    assert_eq!(listed.len(), 1);
    let req = last(&api);
    assert_service(&api, &req, "quick_message");
    assert_eq!(req.method, olaz_net::Method::Get);
    assert_eq!(
        params_of(&req),
        json!({"version": 0, "lang": 0, "imei": "imei-1"})
    );

    api.create_quick_message(" k ", "T").await.unwrap();
    assert_eq!(
        params_of(&last(&api)),
        json!({"keyword": "k", "message": {"title": "T", "params": ""}, "type": 0, "media": null, "imei": "imei-1"})
    );
    api.update_quick_message("42", "k", "T").await.unwrap();
    assert_eq!(
        params_of(&last(&api)),
        json!({"keyword": "k", "message": {"title": "T", "params": ""}, "type": 0, "media": null, "itemId": 42})
    );
    api.delete_quick_message("x").await.unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/quickmessage/delete");
    assert_eq!(params_of(&req), json!({"itemIds": [0]}));
}

/// A group goes to `reportabuse`, a person to `abuse-v2` with `params` in a multipart form.
#[tokio::test]
async fn report_payload_and_wire() {
    let api = api_ok();
    api.report_abuse("g777", 1, " x ").await.unwrap();
    let req = last(&api);
    assert_eq!(req.method, olaz_net::Method::Post);
    assert_service(&api, &req, "profile");
    assert_eq!(req.path(), "/api/social/profile/reportabuse");
    assert_eq!(
        params_of(&req),
        json!({"uidTo": "777", "type": 14, "reason": 1, "content": "x", "imei": "imei-1"})
    );

    api.report_abuse("200", 3, " ").await.unwrap();
    let mut req = last(&api);
    assert_service(&api, &req, "profile");
    assert_eq!(req.path(), "/api/report/abuse-v2");
    let form = String::from_utf8(req.body.take().unwrap()).unwrap();
    let (head, value) = form.split_once("\r\n\r\n").unwrap();
    assert!(head.ends_with("Content-Disposition: form-data; name=\"params\""));
    let value = value.split("\r\n").next().unwrap();
    req.body = Some(format!("params={value}").into_bytes());
    assert_eq!(
        params_of(&req),
        json!({"idTo": "200", "objId": "person.profile", "reason": "3", "content": ""})
    );
}

/// Port of Swift `GroupNoteTests.notePayload` + the `createv2` POST.
#[tokio::test]
async fn group_note_payload_and_wire() {
    let p = group_note_payload("g777", "Họp 9h", true, "i");
    assert_eq!(
        p,
        json!({
            "grid": "777", "type": 0, "color": -16_777_216_i64, "emoji": "", "startTime": -1, "duration": -1,
            "params": r#"{"title":"Họp 9h"}"#, "pinAct": 1, "repeat": 0, "src": -1, "imei": "i",
        })
    );
    // JSONSerialization escapes "/" in the params string.
    assert_eq!(
        group_note_payload("777", "a/b", false, "i")["params"],
        r#"{"title":"a\/b"}"#
    );

    let api = api_ok();
    api.create_group_note("g777", "N", false).await.unwrap();
    let req = last(&api);
    assert_eq!(req.method, olaz_net::Method::Post);
    assert_service(&api, &req, "group_board");
    assert_eq!(req.path(), "/api/board/topic/createv2");
    assert_eq!(params_of(&req)["pinAct"], 0);
}

/// Port of Swift `GifTests.parsesOfficialRows` + search / trending / send wire shapes.
#[tokio::test]
async fn gif_parse_and_wire() {
    let resp = json!({"data": {"has_more": true, "data_list": [
        {"id": "abc", "original": {"url": "https://g/o.gif", "width": 480, "height": 270},
         "preview": {"url": "https://g/p.gif", "width": 100, "height": 56}, "normal": {"url": "https://g/n.gif"}},
        {"id": "bad"}
    ]}});
    let rows = parse_gif_rows(resp.as_object().unwrap());
    assert_eq!(
        rows,
        vec![GifRow {
            id: "abc".to_owned(),
            url: "https://g/o.gif".to_owned(),
            thumb: "https://g/p.gif".to_owned(),
            width: 480,
            height: 270,
        }]
    );
    // Flat fields, missing id / size / thumb fall back like Swift.
    let flat = parse_gif_row(
        json!({"gifUrl": "https://g/f.gif", "width": 0})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(flat.id, "https://g/f.gif");
    assert_eq!(flat.thumb, "https://g/f.gif");
    assert_eq!((flat.width, flat.height), (1, 200));
    assert_eq!(
        gif_data_shape(json!({"data": [{"b": 1, "a": 2}]}).as_object().unwrap()),
        r#"array n=1 first=["a", "b"]"#
    );
    assert_eq!(
        gif_data_shape(json!({"data": {"z": 1, "y": 2}}).as_object().unwrap()),
        r#"dict keys=["y", "z"]"#
    );
    assert_eq!(gif_data_shape(json!({}).as_object().unwrap()), "none");

    let api = api_ok();
    api.search_gifs("  ", 0, 24).await.unwrap();
    let req = last(&api);
    assert_service(&api, &req, "sticker");
    assert_eq!(req.path(), "/api/message/giphy/trending");
    assert_eq!(
        params_of(&req),
        json!({"offset": 0, "limit": 24, "imei": "imei-1"})
    );
    api.search_gifs(" mèo ", 24, 24).await.unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/message/giphy/search");
    assert_eq!(
        params_of(&req),
        json!({"keyword": "mèo", "offset": 24, "limit": 24})
    );

    let gif = rows[0].clone();
    api.send_gif("g500", &gif, 77, 3_600_000).await.unwrap();
    let req = last(&api);
    assert_eq!(req.method, olaz_net::Method::Post);
    assert!(req.query_value("params").is_some());
    assert_service(&api, &req, "file");
    assert_eq!(req.path(), "/api/group/gif");
    assert_eq!(
        params_of(&req),
        json!({"thumb": "https://g/p.gif", "width": 480, "height": 270, "msg": "", "type": 0,
               "href": "https://g/o.gif", "contentId": "abc", "clientId": "77", "imei": "imei-1", "ttl": 3_600_000,
               "grid": "500", "visibility": 0})
    );
    api.send_gif(" 300 ", &gif, 78, 0).await.unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/message/gif");
    assert_eq!(params_of(&req)["toid"], "300");
}

/// "Gửi nhanh số tài khoản": the official `/api/transfer/*` shapes.
#[tokio::test]
async fn bank_cards_parse_payload_and_wire() {
    let banks = parse_banks(
        json!({"banks": [
            {"bin": 970436, "logo": "https://l/vcb.png", "name": "Ngoại thương", "name_eng": "VCB",
             "short_name": "Vietcombank", "search_key_word": "vcb|vietcombank"},
            {"logo": "no bin"}
        ]})
        .as_object()
        .unwrap(),
    );
    assert_eq!(banks.len(), 1);
    assert_eq!(banks[0].short_name, "Vietcombank");
    assert_eq!(banks[0].search_keyword, "vcb|vietcombank");

    let (cards, more) = parse_bank_cards(
        json!({"myBanks": [
            {"id": "a", "account_id": 55, "bin": 970436, "bank_number": "0123", "holder_name": "NGUYEN VAN A",
             "is_default": true},
            {"bank_number": "no id"}
        ], "total": 1, "hasMore": false})
        .as_object()
        .unwrap(),
    );
    assert!(!more);
    assert_eq!(
        cards,
        vec![BankCardRow {
            account_id: "55".to_owned(),
            bin: 970436,
            bank_number: "0123".to_owned(),
            holder_name: "NGUYEN VAN A".to_owned(),
            is_default: true,
        }]
    );

    let api = api_with(|req| match req.path().as_str() {
        "/api/transfer/conf" => ok(json!({"banks": []})),
        "/api/transfer/list" => ok(json!({"myBanks": [], "hasMore": true})),
        _ => ok(json!({})),
    });
    api.fetch_banks().await.unwrap();
    let req = last(&api);
    assert_service(&api, &req, "zimsg");
    assert_eq!(req.method, olaz_net::Method::Get);
    assert!(api.fetch_bank_cards(0, 10).await.unwrap().1);
    assert_eq!(params_of(&last(&api)), json!({"page": 0, "limit": 10}));

    api.create_bank_card(970436, "0123", "NGUYEN VAN A")
        .await
        .unwrap();
    let req = last(&api);
    assert_eq!(req.method, olaz_net::Method::Post);
    assert_eq!(req.path(), "/api/transfer/create");
    assert_eq!(
        params_of(&req),
        json!({"bin": 970436, "bank_number": "0123", "holder_name": "NGUYEN VAN A", "language": "vi"})
    );
    api.update_bank_card("55", 970436, "9", "B NAME")
        .await
        .unwrap();
    assert_eq!(
        params_of(&last(&api)),
        json!({"account_id": 55, "bin": 970436, "bank_number": "9", "holder_name": "B NAME", "language": "vi"})
    );
    api.delete_bank_card("55", false).await.unwrap();
    assert_eq!(
        params_of(&last(&api)),
        json!({"account_id": 55, "is_default": false, "language": "vi"})
    );

    api.send_bank_card("g123", &cards[0]).await.unwrap();
    let req = last(&api);
    assert_eq!(req.path(), "/api/transfer/card");
    assert_eq!(
        params_of(&req),
        json!({"binBank": 970436, "numAccBank": "0123", "nameAccBank": "NGUYEN VAN A",
               "cliMsgId": NOW_MS, "tsMsg": NOW_MS, "destUid": "123", "destType": 1})
    );
    api.send_bank_card("456", &cards[0]).await.unwrap();
    let p = params_of(&last(&api));
    assert_eq!(
        (p["destUid"].clone(), p["destType"].clone()),
        (json!("456"), json!(0))
    );
}

/// My profile: official `updateProfileMe`, `updateProfileAvatar`, `getQRProfileUser` wire shapes.
#[tokio::test]
async fn my_profile_update_avatar_and_qr_wire() {
    let api = api_with(|req| {
        if req.path() == "/api/friend/mget-qr" {
            ok(json!({"100": "https://qr.example/100.png"}))
        } else {
            ok(json!({}))
        }
    });
    api.update_my_profile("Linh", 1, "1999-09-05")
        .await
        .unwrap();
    let req = last(&api);
    assert_eq!(req.method, olaz_net::Method::Post);
    assert_service(&api, &req, "profile");
    assert_eq!(req.path(), "/api/social/profile/update");
    let p = params_of(&req);
    assert_eq!(
        parsed_json_string(&p["profile"]),
        json!({"name": "Linh", "gender": 1, "dob": "1999-09-05"})
    );
    assert_eq!(p["biz"], "{}");
    assert_eq!(p["language"], "vi");

    api.upload_my_avatar(&[0xFF, 0xD8, 0xFF], 640)
        .await
        .unwrap();
    let req = last(&api);
    assert_service(&api, &req, "file");
    assert_eq!(req.path(), "/api/profile/upavatar");
    let p = params_of(&req);
    assert_eq!(p["avatarSize"], 160);
    assert_eq!(p["language"], "vi");
    assert_eq!(
        parsed_json_string(&p["metaData"]),
        json!({"origin": {"width": 640, "height": 640}, "processed": {"width": 640, "height": 640, "size": 3}})
    );
    assert!(api.upload_my_avatar(&[], 640).await.is_err());

    let qr = api.fetch_qr_code("100").await.unwrap();
    assert_eq!(qr.as_deref(), Some("https://qr.example/100.png"));
    let req = last(&api);
    assert_service(&api, &req, "friend");
    assert_eq!(req.path(), "/api/friend/mget-qr");
    assert_eq!(params_of(&req), json!({"fids": ["100"]}));
}

#[tokio::test]
async fn fetch_full_avatar_reads_full_avatar() {
    let api = api_with(|spec| match spec.path().as_str() {
        "/api/social/profile/avatar" => ok(json!({
            "full_avatar": "https://f1.example.invalid/full.jpg",
            "bk_full_avatar": "https://f2.example.invalid/full.jpg"
        })),
        _ => ok(json!({})),
    });
    let full = api.fetch_full_avatar("u3001").await.unwrap().unwrap();
    assert_eq!(full.url, "https://f1.example.invalid/full.jpg");
    assert_eq!(
        full.backup.as_deref(),
        Some("https://f2.example.invalid/full.jpg")
    );
    let req = last(&api);
    assert_service(&api, &req, "profile");
    assert_eq!(req.path(), "/api/social/profile/avatar");
    assert_eq!(params_of(&req), json!({"fid": "3001", "imei": "imei-1"}));
}

#[tokio::test]
async fn fetch_full_avatar_empty_and_invalid_uid() {
    let api = api_with(|_| ok(json!({"full_avatar": ""})));
    assert_eq!(api.fetch_full_avatar("3001").await.unwrap(), None);
    assert_eq!(api.fetch_full_avatar("").await.unwrap(), None);
    assert_eq!(sent(&api).len(), 1);
}

// ---------------------------------------------------------------- call signalling

fn object(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

#[test]
fn call_signals_match_the_swift_table() {
    // (command, input, path, payload, activate_app): Swift ZaloVoiceCallProtocol.buildSignalRequest.
    let cases = [
        (
            401,
            json!({"calleeId": "99", "callId": 42, "type": 1, "extra": 1}),
            "requestcall",
            json!({"calleeId": "99", "callId": 42, "codec": "[]", "typeRequest": 1, "imei": "I"}),
            false,
        ),
        (
            416,
            json!({"calleeId": "99", "callId": 42, "rtpAddress": "1.2.3.4:5", "rtcpAddress": null,
                   "codec": "c", "session": "s", "extendData": ""}),
            "request",
            json!({"calleeId": "99", "rtpAddress": "1.2.3.4:5", "codec": "c", "session": "s",
                   "callId": 42, "imei": "I"}),
            false,
        ),
        (
            402,
            json!({"callerId": "99", "callId": 42, "status": 0, "session": "s", "extendData": "{}",
                   "answerExtra": {"protocol": 3, "status": 9}}),
            "answer",
            json!({"callerId": "99", "callId": 42, "status": 0, "session_id": "s", "codec": "",
                   "extendData": "{}", "subCommand": 3, "protocol": 3}),
            true,
        ),
        (
            405,
            json!({"toId": "99", "callId": 42, "callType": 1}),
            "cancel",
            json!({"callerId": "99", "callId": 42, "callType": 1, "status": 0, "imei": "I"}),
            false,
        ),
        (
            406,
            json!({"callId": 42, "partnerId": "99", "status": 50, "data": "{}", "duration": 7, "role": 1}),
            "logendcall",
            json!({"call_id": 42, "partner_id": "99", "status": 50, "logdata": "{}", "duration": 7,
                   "role": 1, "imei": "I"}),
            false,
        ),
        (
            409,
            json!({"toId": "99", "callId": 42}),
            "endcall",
            json!({"uidTo": "99", "callId": 42, "status": 3, "imei": "I"}),
            false,
        ),
        (
            12097,
            json!({"callId": 1, "callState": 2, "audioState": 3, "videoState": 4}),
            "group/ping",
            json!({"callId": 1, "callstate": 2, "audiostate": 3, "videostate": 4}),
            false,
        ),
        (
            12436,
            json!({"callId": 1, "partners": ["9"]}),
            "group/answer",
            json!({"callId": 1, "partners": ["9"]}),
            true,
        ),
    ];
    for (command, input, path, payload, activate) in cases {
        let spec = build_call_signal(command, &object(input), "I").unwrap();
        assert_eq!(spec.path, path);
        assert_eq!(Value::Object(spec.payload), payload, "command {command}");
        assert_eq!(spec.activate_app, activate, "command {command}");
    }
    assert!(build_call_signal(1, &Map::new(), "I").is_none());
}

#[test]
fn call_signal_debug_hides_the_payload() {
    let params = object(json!({"session": "very-secret-key", "callId": 42}));
    let text = format!("{:?}", build_call_signal(416, &params, "I").unwrap());
    assert!(!text.contains("very-secret-key"), "{text}");
}

#[tokio::test]
async fn call_signal_goes_to_the_voice_call_service() {
    let api = api_ok();
    let params = object(json!({"toId": "99", "callId": 42}));
    api.send_call_signal(409, &params).await.unwrap();
    let req = last(&api);
    assert_service(&api, &req, "voice_call");
    assert_eq!(req.path(), "/api/voicecall/endcall");
    assert_eq!(params_of(&req)["imei"], "imei-1");

    let unknown = api.send_call_signal(1, &params).await.unwrap();
    assert_eq!(unknown["error_message"], "unsupported_call_command_1");
    assert_eq!(sent(&api).len(), 1);
}

#[test]
fn noised_call_ids_parse_arrays_and_maps() {
    // Swift FeatureFixesTests.parseNoisedCallIdsHandlesPositionalArraysAndDicts
    let map = |pairs: &[(&str, &str)]| -> std::collections::HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    };
    let resp = object(json!({"data": {"fids": [1001, "0", 1003], "gids": ["g2001", ""]}}));
    let out = parse_noised_call_ids(&resp, &strs(&["n1", "n2", "n3"]), &strs(&["gn1", "gn2"]));
    assert_eq!(out.friends, map(&[("n1", "1001"), ("n3", "1003")]));
    assert_eq!(out.groups, map(&[("gn1", "g2001")]));

    let resp = object(json!({"data": {"fids": {"a": "8801", "b": "0"}, "gids": {"g": "9901"}}}));
    let out = parse_noised_call_ids(&resp, &[], &[]);
    assert_eq!(out.friends, map(&[("a", "8801")]));
    assert_eq!(out.groups, map(&[("g", "9901")]));
}

#[tokio::test]
async fn noised_call_ids_fall_back_to_the_profile_service() {
    let mut calls = 0;
    let api = api_with(move |_| {
        calls += 1;
        if calls == 1 {
            ok(json!({}))
        } else {
            ok(json!({"fids": ["7"]}))
        }
    });
    let out = api.resolve_noised_call_ids(&strs(&[" 12 ", ""]), &[]).await;
    assert_eq!(out.friends["12"], "7");
    let reqs = sent(&api);
    assert_service(&api, &reqs[0], "znoise");
    assert_eq!(params_of(&reqs[0]), json!({"fids": [12]}));
    assert_service(&api, &reqs[1], "profile");
    assert_eq!(params_of(&reqs[1]), json!({"fids": ["12"], "gids": []}));
}

#[tokio::test]
async fn own_call_id_is_the_short_one() {
    for (user_id, expected) in [
        (json!("123456789"), Some(123_456_789)),
        (json!("3000000000000000001"), None),
        (json!(0), None),
    ] {
        let api = api_with(move |_| ok(json!({"profile": {"userId": user_id.clone()}})));
        assert_eq!(api.own_call_id().await, expected);
        assert_service(&api, &sent(&api)[0], "profile");
    }
}
