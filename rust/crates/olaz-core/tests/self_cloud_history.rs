#![allow(clippy::expect_used, clippy::unwrap_used)]
//! "Cloud của tôi" (the send-to-me conversation) pages its history from `/api/cm/getrecentv2` /
//! `getoldv2` like the official client (`getCM`, `_getMoreMsgFromCloud`): paging follows the server's
//! `hasMore` and `lastMsgId`, and a client-only id (a message sent from this device that never got its
//! server id) is never used as the paging cursor.

use olaz_core::effect::{Effect, HistoryFetchPurpose, StoreOp};
use olaz_core::input::{Command, Input};
use olaz_core::reduce::reduce;
use olaz_core::state::{CoreState, Phase, Profile};
use olaz_wire::{ChatMessage, Kind, MessageMenu, Status};
use serde_json::{Map, Value, json};

const ME: &str = "3000101";
const CLOUD: &str = "3000999";
/// The cursor the server returns for the next older page.
const SERVER_CURSOR: &str = "7412345678901230000";

fn ready_state() -> CoreState {
    let mut state = CoreState::default();
    state.session.phase = Phase::Ready;
    state.session.profile = Some(Profile {
        user_id: ME.to_owned(),
        display_name: "Me".to_owned(),
        avatar: None,
        phone: None,
    });
    state.session.self_conversation_id = Some(CLOUD.to_owned());
    state
}

/// A message sent from this device whose server id never arrived: its id is its client id.
fn local_only(cli: &str, date_ms: i64) -> ChatMessage {
    ChatMessage {
        id: cli.to_owned(),
        conversation_id: CLOUD.to_owned(),
        sender_id: ME.to_owned(),
        sender_name: String::new(),
        sender_avatar: None,
        is_mine: true,
        kind: Kind::Text,
        text: "ghi chú".to_owned(),
        date_ms,
        status: Status::Sent,
        quote: None,
        reactions: Vec::new(),
        is_e2ee: false,
        mentions: Vec::new(),
        card_buttons: Vec::new(),
        suggests_stickers: false,
        menu: MessageMenu::default(),
        fallback_urls: Vec::new(),
        client_id: cli.to_owned(),
        text_styles: Vec::new(),
        ttl_ms: 0,
        urgency: 0,
    }
}

/// One `getrecentv2` answer for the self cloud: two server messages, more history behind them.
fn cloud_page(has_more: i64) -> Map<String, Value> {
    serde_json::from_value(json!({
        "error_code": 0,
        "data": {
            "groupMsgs": [
                {"msgId": "7412345678901234001", "cliMsgId": "1795000000201", "uidFrom": ME, "idTo": CLOUD,
                 "msgType": "webchat", "content": "cũ 1", "ts": "1795000200000"},
                {"msgId": "7412345678901234002", "cliMsgId": "1795000000202", "uidFrom": ME, "idTo": CLOUD,
                 "msgType": "webchat", "content": "cũ 2", "ts": "1795000300000"},
            ],
            "isOld": 0, "hasMore": has_more, "lastMsgId": SERVER_CURSOR,
        }
    }))
    .unwrap()
}

/// Opens the self cloud with `preloaded` and answers its open fetch with `page`.
fn open_with(state: &mut CoreState, preloaded: Vec<ChatMessage>, page: Map<String, Value>) {
    let out = reduce(
        state,
        Input::Command(Command::OpenConversation {
            id: CLOUD.to_owned(),
            preloaded,
            skip_local_read: false,
        }),
    );
    let open_seq = out
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::FetchHistoryPageApi {
                conv_id,
                before_msg_id: None,
                purpose: HistoryFetchPurpose::Open { open_seq, .. },
                ..
            } if conv_id == CLOUD => Some(*open_seq),
            _ => None,
        })
        .expect("opening the self cloud fetches its newest page");
    reduce(
        state,
        Input::OpenHistoryPageFetched {
            open_seq,
            conv_id: CLOUD.to_owned(),
            page: Some(page),
            op_id: None,
        },
    );
}

/// Asks for older messages; the store has nothing older, so the core pages the server. Returns that fetch.
fn load_older_server_fetch(state: &mut CoreState) -> (Option<String>, Vec<String>) {
    let out = reduce(
        state,
        Input::Command(Command::LoadOlderMessages {
            id: CLOUD.to_owned(),
        }),
    );
    let load_seq = out
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::Store(StoreOp::LoadOlderStoreMessages { load_seq, .. }) => Some(*load_seq),
            _ => None,
        })
        .expect("load-older reads the store first");
    let out = reduce(
        state,
        Input::LoadOlderStoreRead {
            load_seq,
            conv_id: CLOUD.to_owned(),
            rows: Vec::new(),
            had_before_cursor: true,
            op_id: None,
        },
    );
    out.effects
        .iter()
        .find_map(|e| match e {
            Effect::FetchHistoryPageApi {
                conv_id,
                before_msg_id,
                local_msg_ids,
                purpose: HistoryFetchPurpose::LoadOlder { .. },
                ..
            } if conv_id == CLOUD => Some((before_msg_id.clone(), local_msg_ids.clone())),
            _ => None,
        })
        .expect("nothing older in the store: page the server")
}

#[test]
fn short_page_with_server_has_more_keeps_paging() {
    let mut state = ready_state();
    let local = vec![
        local_only("1795000000101", 1_795_000_000_000),
        local_only("1795000000102", 1_795_000_100_000),
    ];
    open_with(&mut state, local, cloud_page(1));
    assert_eq!(state.messages.windows[CLOUD].len(), 4);
    assert_eq!(state.messages.has_more_history.get(CLOUD), Some(&true));

    let mut ended = ready_state();
    open_with(
        &mut ended,
        vec![local_only("1795000000101", 1_795_000_000_000)],
        cloud_page(0),
    );
    assert_eq!(ended.messages.has_more_history.get(CLOUD), Some(&false));
}

#[test]
fn load_older_pages_from_the_server_cursor_not_a_client_id() {
    let mut state = ready_state();
    // The oldest row on screen is a client-only id: the server cannot page from it.
    let local = vec![local_only("1795000000101", 1_795_000_000_000)];
    open_with(&mut state, local, cloud_page(1));
    let (cursor, _) = load_older_server_fetch(&mut state);
    assert_eq!(cursor.as_deref(), Some(SERVER_CURSOR));
}

#[test]
fn only_client_ids_on_screen_never_become_the_cursor() {
    let mut state = ready_state();
    state.messages.windows.insert(
        CLOUD.to_owned(),
        vec![
            local_only("1795000000101", 1_795_000_000_000),
            local_only("1795000000102", 1_795_000_100_000),
        ],
    );
    state
        .messages
        .has_more_history
        .insert(CLOUD.to_owned(), true);
    let (cursor, local_ids) = load_older_server_fetch(&mut state);
    assert_eq!(cursor, None, "a client id is never a server cursor");
    assert!(local_ids.is_empty());
}

#[test]
fn oldest_server_id_on_screen_is_the_cursor_without_a_remembered_one() {
    let mut state = ready_state();
    let mut server = local_only("1795000000150", 1_795_000_050_000);
    server.id = "7412345678901233000".to_owned();
    state.messages.windows.insert(
        CLOUD.to_owned(),
        vec![local_only("1795000000101", 1_795_000_000_000), server],
    );
    state
        .messages
        .has_more_history
        .insert(CLOUD.to_owned(), true);
    let (cursor, _) = load_older_server_fetch(&mut state);
    assert_eq!(cursor.as_deref(), Some("7412345678901233000"));
}

/// The user's account: recent "Cloud của tôi" pages are mostly `chat.delete` records (messages deleted
/// earlier), with few or no messages, and `hasMore: 1`. Paging must walk through them to the older history.
#[test]
fn delete_record_pages_do_not_stop_paging() {
    fn deletes(from: u64, n: u64) -> Vec<Value> {
        (0..n)
            .map(|i| {
                json!({"msgId": (8_530_000_000_000 + from + i).to_string(), "cliMsgId": "1795000009000",
                       "uidFrom": ME, "idTo": CLOUD, "msgType": "chat.delete", "ts": "1795000400000",
                       "content": {"globalDelMsgId": (8_520_000_000_000 + from + i).to_string(),
                                   "clientDelMsgId": "1795000008000"}})
            })
            .collect()
    }
    fn page(rows: Vec<Value>, last: &str) -> Map<String, Value> {
        serde_json::from_value(json!({
            "error_code": 0,
            "data": {"groupMsgs": rows, "isOld": 0, "hasMore": 1, "lastMsgId": last}
        }))
        .unwrap()
    }
    let mut state = ready_state();
    let mut rows = deletes(0, 40);
    rows.push(
        json!({"msgId": "8530000000999", "cliMsgId": "1795000000301", "uidFrom": ME, "idTo": CLOUD,
                     "msgType": "webchat", "content": "mới", "ts": "1795000500000"}),
    );
    open_with(
        &mut state,
        vec![local_only("1795000000101", 1_795_000_000_000)],
        page(rows, "8520000000500"),
    );
    assert_eq!(state.messages.has_more_history.get(CLOUD), Some(&true));

    // An older page of delete records only: nothing new on screen, but the server has more.
    let (cursor, _) = load_older_server_fetch(&mut state);
    assert_eq!(cursor.as_deref(), Some("8520000000500"));
    let load_seq = state.messages.active_load_older.as_ref().unwrap().load_seq;
    reduce(
        &mut state,
        Input::LoadOlderPageFetched {
            load_seq,
            conv_id: CLOUD.to_owned(),
            before_msg_id: cursor,
            page: Some(page(deletes(100, 45), "8520000000400")),
            op_id: None,
        },
    );
    assert_eq!(state.messages.has_more_history.get(CLOUD), Some(&true));
    let (next, _) = load_older_server_fetch(&mut state);
    assert_eq!(next.as_deref(), Some("8520000000400"));
}
