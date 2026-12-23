//! The whole phone sync and backup against a fake server and a fake phone that encrypts like the real one.

#![expect(clippy::unwrap_used, reason = "integration tests")]

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use olaz_api::{PollState, ZaloApi};
use olaz_core::conversations::ConversationSummary;
use olaz_core::pc_backup::{BackupError, backup_status, create_backup};
use olaz_core::phone_sync::{PhoneSyncRunner, TransferPhase, TransferState};
use olaz_core::reduce::phone_sync::SyncWrite;
use olaz_core::typed_chat::TypedChatEnvelope;
use olaz_core::{
    ActorSink, BatchApplyDelta, Command, CoreHandle, CoreSnapshot, CoreState, Host, LegacyCookie,
    MobileSyncEvent, Phase, Profile, SessionEffectRunner, SharedStoreSlot, WsDriver, WsStartParams,
    to_db_stored,
};
use olaz_crypto::sha256_hex;
use olaz_net::mock::MockTransport;
use olaz_net::{LoginAccount, RawResponse, RequestSpec, SessionClient, ZaloDomains};
use olaz_store::Store;
use olaz_sync::backup::Cipher;
use olaz_sync::proto::{
    SyncConversation, SyncMention, SyncMessage, SyncMeta, conversation_chunk, message_chunk,
    parse_partitions,
};
use olaz_sync::zproto::KeyPair;
use olaz_sync::zproto::phone::{encrypt_message, encrypt_metadata};
use olaz_wire::{ChatMessage, encode_chat_message};
use olaz_ws::CursorMap;
use serde_json::{Map, Value, json};
use tokio::runtime::Handle;

const NOW_MS: i64 = 1_790_000_000_000;
const ME: &str = "100";
/// Of the backup session.
const NONCE: [u8; 32] = [9; 32];
/// Global id → uid of everyone on the fake server.
const PEOPLE: [(&str, &str); 4] = [
    ("G_ME", ME),
    ("G_AN", "111"),
    ("G_LAN", "333"), // no friend of ours, but on the phone's list
    ("G_HOA", "444"), // only writes in the group
];

struct NoHost;

#[async_trait]
impl Host for NoHost {
    async fn load_saved_session(&self) -> Option<String> {
        None
    }
    async fn load_legacy_cookie(&self) -> Option<LegacyCookie> {
        None
    }
    async fn set_pref(&self, _: String, _: String) {}
    async fn prepare_store(&self, _: String, _: LoginAccount) {}
    async fn start_bootstrap(&self) {}
    async fn offer_first_login_transfer(&self, _: bool) {}
    async fn reset_domains(&self) {}
    async fn persist_session(&self, _: String) {}
    async fn clear_session(&self) {}
    async fn mark_expired(&self, _: String) {}
    async fn persist_poll_state(&self, _: PollState) {}
    async fn persist_ws_cursors(&self, _: CursorMap) {}
    async fn apply_batch(
        &self,
        _: Option<u16>,
        _: bool,
        _: bool,
        _: Map<String, Value>,
    ) -> BatchApplyDelta {
        BatchApplyDelta::default()
    }
    async fn apply_parsed_events(
        &self,
        _: u16,
        _: bool,
        _: bool,
        _: TypedChatEnvelope,
    ) -> BatchApplyDelta {
        BatchApplyDelta::default()
    }
    async fn mobile_sync(&self, _: Vec<MobileSyncEvent>) {}
    async fn e2ee_signal(&self, _: u16, _: Map<String, Value>) {}
    async fn e2ee_deliver_reports(&self, _: u16, _: Map<String, Value>) {}
    async fn e2ee_connected(&self, _: String) {}
    async fn e2ee_disconnected(&self) {}
    async fn voip_control(&self, _: String, _: Value, _: Map<String, Value>) {}
    async fn show_typing(&self, _: String, _: String, _: bool) {}
    async fn pin_topic(&self, _: String) -> bool {
        false
    }
    async fn group_notice(&self, _: String, _: Map<String, Value>, _: i64) {}
    async fn mute(&self, _: String, _: bool, _: i64, _: bool, _: i64) {}
}

#[derive(Clone, Copy, PartialEq)]
enum Mood {
    Confirms,
    Rejects,
    /// The socket takes the request, but the user looks away.
    Silent,
}

type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// The phone and the socket to it.
struct Phone {
    mood: Mood,
    files: Files,
    /// Conversation partition → its messages.
    chats: HashMap<String, Vec<SyncMessage>>,
    list: Vec<SyncConversation>,
    sync: OnceLock<Weak<PhoneSyncRunner<MockTransport>>>,
    /// Bodies of cmd 590, and (id, reason) of cmd 591.
    requests: Mutex<Vec<Value>>,
    deleted: Mutex<Vec<(String, i64)>>,
    /// Commands 630-633 of a backup, with their bodies.
    backup: Mutex<Vec<(u16, Value)>>,
}

impl Phone {
    fn answer(&self, body: &Value) -> Vec<MobileSyncEvent> {
        match self.mood {
            Mood::Confirms => {}
            Mood::Rejects => return vec![MobileSyncEvent::UserRejected],
            Mood::Silent => return Vec::new(),
        }
        let sync_id = body["syncId"].as_str().unwrap();
        let queries = body["req"]["queries"].as_array().unwrap();
        let chunks: Vec<Vec<u8>> = if body["req"]["type"] == "conversation" {
            vec![conversation_chunk(&self.list)]
        } else {
            let names = queries.iter().map(|q| q["partition"].as_str().unwrap());
            names
                .filter_map(|name| Some(message_chunk(name, self.chats.get(name)?)))
                .collect()
        };
        let key = |name: &str| STANDARD.decode(body[name].as_str().unwrap()).unwrap();
        let ik = KeyPair::generate().unwrap();
        let (meta, session) = encrypt_metadata(b"", &ik, &key("ik"), &key("ek")).unwrap();
        let batch = |kind: i64, idx: usize, is_last: bool, record: Vec<u8>| {
            let url = format!("https://fake.zdn.vn/{sync_id}/{kind}/{idx}");
            let len = u32::try_from(record.len()).unwrap().to_le_bytes();
            let mut files = self.files.lock().unwrap();
            files.insert(url.clone(), [&len[..], &record].concat());
            MobileSyncEvent::UploadBatch {
                sync_id: sync_id.to_owned(),
                url,
                batch_type: kind,
                idx: idx.try_into().unwrap(),
                is_last,
            }
        };
        let mut events = vec![MobileSyncEvent::UserConfirmed];
        for (i, chunk) in chunks.iter().enumerate() {
            let record = encrypt_message(&zstd::encode_all(&chunk[..], 3).unwrap(), &session);
            events.push(batch(1, i, i + 1 == chunks.len(), record.unwrap()));
        }
        // After the data that needs it, as happens when downloads overtake each other.
        events.push(batch(2, 0, true, meta));
        events
    }
}

#[async_trait]
impl WsDriver for Phone {
    async fn send_request(
        &self,
        cmd: u16,
        _: u8,
        _: u8,
        _: Option<String>,
        body: Map<String, Value>,
        _: Duration,
    ) -> Option<Map<String, Value>> {
        let body = Value::Object(body);
        if cmd == 591 {
            let id = body["syncId"].as_str().unwrap().to_owned();
            let reason = body["reason"].as_i64().unwrap();
            self.deleted.lock().unwrap().push((id, reason));
            return json!({"error_code": 0}).as_object().cloned();
        }
        if (630..=633).contains(&cmd) {
            self.backup.lock().unwrap().push((cmd, body));
            let data = match cmd {
                631 => json!({"bkid": "B1", "server_nonce": STANDARD.encode(NONCE)}).to_string(),
                632 => return json!({"error_code": 1001}).as_object().cloned(),
                _ => String::new(),
            };
            return json!({"error_code": 0, "data": data}).as_object().cloned();
        }
        assert_eq!(cmd, 590);
        self.requests.lock().unwrap().push(body.clone());
        let sync = self.sync.get().unwrap().upgrade().unwrap();
        let events = self.answer(&body);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            sync.on_events(events);
        });
        json!({"error_code": 0}).as_object().cloned()
    }
    async fn is_authed(&self) -> bool {
        true
    }

    fn start(&self, _: WsStartParams, _: ActorSink, _: &Handle) {}
    fn stop(&self, _: bool) {}
    fn reconnect(&self) {}
    fn record_file_done(&self, _: String, _: String) {}
    async fn send_frame(&self, _: u16, _: u8, _: Option<Vec<u8>>) -> bool {
        false
    }
    async fn send_frame_versioned(&self, _: u16, _: u8, _: u8, _: Option<Vec<u8>>) -> bool {
        false
    }
    async fn wait_for_file_done(&self, _: String, _: Duration) -> Option<String> {
        None
    }
    async fn current_cursors(&self) -> CursorMap {
        CursorMap::new()
    }
    async fn seed_cursors(&self, _: CursorMap) {}
}

fn server(req: &RequestSpec, files: &Files, broken_downloads: usize) -> RawResponse {
    static NONE: Vec<u8> = Vec::new();
    let data = match req.path().as_str() {
        "/api/gid/decrypt" => json!(HashMap::from(PEOPLE)),
        "/api/gid/encrypt" => json!(HashMap::from(PEOPLE.map(|(gid, uid)| (uid, gid)))),
        "/api/social/friend/getfriends" => {
            json!([{"userId": "111", "displayName": "An", "globalId": "G_AN"}])
        }
        "/api/group/getlg/v4" => json!({"gridVerMap": {"222": "1"}}),
        "/api/group/getmg-v2" => {
            json!({"gridInfoMap": {"222": {"groupId": "222", "name": "Nhóm", "globalId": "G_GROUP",
                                           "totalMember": 3}}})
        }
        "/api/social/group/members" => {
            // Nobody asks for Hoa before a message of theirs arrives.
            let first = files.lock().unwrap().insert(req.path(), Vec::new());
            match first {
                None => json!({"profiles": {"333": {"displayName": "Lan"}}}),
                Some(_) => json!({"profiles": {"444": {"displayName": "Hoa"}}}),
            }
        }
        _ => json!({}),
    };
    let mut files = files.lock().unwrap();
    if req.path() == "/api/backuppc2mb/upload" {
        // The server is busy at first.
        let sent = files.insert(req.path(), req.body.clone().unwrap());
        let code = if sent.is_none() { 112 } else { 0 };
        let answer = json!({"error_code": code}).to_string();
        return RawResponse::new(200, answer.into_bytes());
    }
    if let Some(blob) = files.get(&req.url).cloned() {
        // The first tries of every batch fail.
        let tries = files.entry(format!("tries {}", req.url)).or_default();
        tries.push(0);
        return if tries.len() <= broken_downloads {
            RawResponse::new(503, NONE.clone())
        } else {
            RawResponse::new(200, blob)
        };
    }
    RawResponse::new(
        200,
        json!({"error_code": 0, "data": data})
            .to_string()
            .into_bytes(),
    )
}

struct World {
    api: Arc<ZaloApi<MockTransport>>,
    files: Files,
    core: Arc<CoreHandle>,
    store: Arc<Mutex<Store>>,
    phone: Arc<Phone>,
    sync: Arc<PhoneSyncRunner<MockTransport>>,
    log: Arc<Mutex<Vec<String>>>,
}

fn text(id: u64, sender: &str, content: &str) -> SyncMessage {
    SyncMessage {
        sender_id: sender.to_owned(),
        client_id: 1_700_000_000_000 + id,
        timestamp: 1_700_000_000_000 + id * 1000,
        global_id: (7_000_000_000_000_000_000 + id).to_string(),
        content: content.to_owned(),
        ..SyncMessage::default()
    }
}

fn world(mood: Mood, broken_downloads: usize) -> World {
    let mut hello = text(3, "G_HOA", "chào @Bạn");
    hello.meta = Some(SyncMeta {
        mentions: vec![SyncMention {
            uid: "G_ME".to_owned(),
            pos: 5,
            len: 4,
            kind: 0,
        }],
        ..SyncMeta::default()
    });
    let conv = |global_id: &str, is_group, last_ts| SyncConversation {
        global_id: global_id.to_owned(),
        is_group,
        last_ts,
        ..SyncConversation::default()
    };
    let files = Files::default();
    let phone = Arc::new(Phone {
        mood,
        files: Arc::clone(&files),
        chats: HashMap::from([
            (
                "oneone/G_AN".to_owned(),
                (0..60)
                    .map(|i| {
                        let sender = if i % 2 == 0 { "G_AN" } else { "G_ME" };
                        text(100 + i, sender, &format!("tin {i}"))
                    })
                    .collect(),
            ),
            (
                "oneone/G_LAN".to_owned(),
                vec![text(1, "G_LAN", "một"), text(2, "G_ME", "hai")],
            ),
            ("group/G_GROUP".to_owned(), vec![hello]),
        ]),
        list: vec![
            conv("G_AN", false, 1_700_000_159_000),
            conv("G_LAN", false, 1_700_000_002_000),
            conv("G_GROUP", true, 1_700_000_003_000),
        ],
        sync: OnceLock::new(),
        requests: Mutex::default(),
        deleted: Mutex::default(),
        backup: Mutex::default(),
    });

    let served = Arc::clone(&files);
    let client = SessionClient::new(
        MockTransport::from_fn(move |req| Ok(server(req, &served, broken_downloads))),
        "imei".to_owned(),
        "Linux".to_owned(),
    )
    .with_clock(|| NOW_MS);
    let account = LoginAccount {
        user_id: ME.to_owned(),
        send2me_id: "999".to_owned(),
        ..LoginAccount::default()
    };
    client.update_credentials(
        account,
        vec![7; 16],
        "sek.1.2".to_owned(),
        Some(ZaloDomains::default()),
    );
    let ws: Arc<dyn WsDriver> = Arc::clone(&phone) as _;
    let runner = Arc::new(SessionEffectRunner::with_options(
        Arc::new(client),
        Arc::new(NoHost),
        Arc::clone(&ws),
        Handle::current(),
        None,
        true,
    ));
    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    runner.attach_store(Arc::clone(&store));
    let mut state = CoreState::default();
    state.session.phase = Phase::Ready;
    state.transport.lp_running = true;
    state.session.self_conversation_id = Some("999".to_owned());
    state.session.profile = Some(Profile {
        user_id: ME.to_owned(),
        display_name: "Me".to_owned(),
        avatar: None,
        phone: None,
    });
    let core = Arc::new(CoreHandle::start_with_state(
        state,
        Arc::clone(&runner) as _,
        Handle::current(),
    ));
    let log = Arc::new(Mutex::new(Vec::new()));
    let lines = Arc::clone(&log);
    let sync = PhoneSyncRunner::new(
        Arc::clone(runner.api()),
        ws,
        runner.shared_store_slot(),
        Arc::clone(&core),
        Handle::current(),
        move |line| lines.lock().unwrap().push(line),
    );
    phone.sync.set(Arc::downgrade(&sync)).unwrap();
    World {
        api: Arc::clone(runner.api()),
        files,
        core,
        store,
        phone,
        sync,
        log,
    }
}

impl World {
    async fn finish(&self) -> TransferState {
        let mut state = self.sync.watch();
        let over =
            |s: &TransferState| matches!(s.phase, TransferPhase::Finished | TransferPhase::Failed);
        state.wait_for(over).await.unwrap().clone()
    }
    async fn snapshot(&self) -> CoreSnapshot {
        self.core.full_snapshot().await.unwrap()
    }
    fn stored(&self, conv_id: &str) -> usize {
        let store = self.store.lock().unwrap();
        store.messages(conv_id, None, 500).unwrap().len()
    }
}

#[tokio::test(start_paused = true)]
async fn brings_the_phones_messages_into_the_store_and_the_list() {
    // The first download of every batch fails.
    let w = world(Mood::Confirms, 1);
    // A chat that is on screen, with a message the phone sends again and a reaction it does not know.
    let known = json!({"id": "7000000000000000101", "conversationId": "111", "senderId": ME, "isMine": true,
        "text": "tin 1", "date": 1_700_000_101_000_i64, "kind": {"type": "text"},
        "reactions": [{"emoji": "❤️", "count": 1, "userCounts": {"111": 1}}]});
    let known = ChatMessage::from_json(known.as_object().unwrap(), "111").unwrap();
    assert_eq!(known.reactions.len(), 1);
    let command = Command::WriteThroughReplaceWindow {
        conv_id: "111".to_owned(),
        messages: vec![known],
    };
    w.core.request_unit(command).await;

    w.sync.on_events(vec![MobileSyncEvent::TransferAfterLogin {
        temp_key: "one-time".to_owned(),
    }]);
    assert!(w.sync.take_offer(false).await && !w.sync.take_offer(false).await);
    w.sync.start(7 * 3600);
    let end = w.finish().await;
    let log = w.log.lock().unwrap().clone();
    assert_eq!(end.phase, TransferPhase::Finished, "{end:?} {log:#?}");
    assert_eq!(end.message, "Đồng bộ hoàn tất (63 tin nhắn từ điện thoại).");

    assert_eq!(
        [w.stored("111"), w.stored("333"), w.stored("g222")],
        [60, 2, 1]
    );
    let state = w.snapshot().await;
    let mut list = Vec::new();
    for c in &state.conversations.conversations {
        let preview = c.preview.as_ref().map_or("", |p| p.text.as_str());
        list.push((c.id.as_str(), c.name.as_str(), preview));
    }
    assert_eq!(
        list,
        [
            ("111", "An", "tin 59"),
            ("g222", "Nhóm", "chào @Bạn"),
            ("333", "Lan", "hai"),
            ("999", "Cloud của tôi", ""),
        ]
    );
    // Only the chat that was loaded is in memory, with its reaction.
    assert_eq!(state.messages.windows.keys().collect::<Vec<_>>(), ["111"]);
    let window = &state.messages.windows["111"];
    assert_eq!(window.len(), 60);
    assert!(window[1].text == "tin 1" && window[1].is_mine);
    assert_eq!(window[1].reactions.len(), 1);
    // The group's sender got their uid and name.
    let row = w.store.lock().unwrap().messages("g222", None, 1).unwrap();
    assert_eq!(
        (row[0].sender_id.as_str(), row[0].sender_name.as_str()),
        ("444", "Hoa")
    );
    assert_eq!(state.contacts.friend_global_ids["444"], "G_HOA");
    let mirrored = async {
        loop {
            let changes = w.core.next_changes().await.unwrap();
            if let Some(profiles) = changes.cached_profiles {
                return profiles;
            }
        }
    };
    let mirrored = tokio::time::timeout(Duration::from_secs(5), mirrored).await;
    assert_eq!(mirrored.unwrap()["444"].name, "Hoa");

    // The one-time key goes with the first request only, and every request is deleted on the server.
    let requests = w.phone.requests.lock().unwrap();
    let keys: Vec<_> = requests
        .iter()
        .map(|r| r["tempKey"].as_str().unwrap())
        .collect();
    assert_eq!(keys[0], "one-time");
    assert!(keys[1..].iter().all(|k| k.is_empty()));
    let deleted = w.phone.deleted.lock().unwrap();
    assert!(deleted.iter().all(|(_, reason)| *reason == 0));
    let store = w.store.lock().unwrap();
    assert!(
        store
            .get_preference_data("syncIdentityKey")
            .unwrap()
            .is_some()
    );
    assert!(store.get_preference_data("gidToUidMap").unwrap().is_some());
}

#[tokio::test(start_paused = true)]
async fn says_why_it_stopped() {
    let w = world(Mood::Rejects, 0);
    w.sync.start(7 * 3600);
    let end = w.finish().await;
    assert_eq!(end.error, Some("USER_REJECT_BACKUP"));
    assert_eq!(
        end.message,
        "Yêu cầu đồng bộ đã bị từ chối trên điện thoại."
    );

    let w = world(Mood::Silent, 0);
    w.sync.start(7 * 3600);
    assert_eq!(w.finish().await.error, Some("USER_DONT_CONFIRM"));

    // Batches that never download: the rest is kept, but the transfer is not called complete.
    let w = world(Mood::Confirms, 3);
    w.sync.start(7 * 3600);
    assert_eq!(w.finish().await.error, Some("DOWNLOAD_TIMEOUT"));
}

#[tokio::test(start_paused = true)]
async fn cancel_tells_the_phone() {
    let w = world(Mood::Silent, 0);
    w.sync.start(7 * 3600);
    let mut state = w.sync.watch();
    let asked = |s: &TransferState| s.phase == TransferPhase::WaitingForPhone;
    state.wait_for(asked).await.unwrap();
    tokio::time::sleep(Duration::from_secs(5)).await;
    w.sync.cancel().await;
    assert!(!w.sync.is_running());
    assert_eq!(state.borrow().phase, TransferPhase::Idle);
    let deleted = w.phone.deleted.lock().unwrap();
    assert_eq!(deleted.iter().map(|d| d.1).collect::<Vec<_>>(), [2]);
}

#[tokio::test(start_paused = true)]
async fn backs_the_messages_up_for_the_phone() {
    let w = world(Mood::Confirms, 0);
    let ws = Arc::clone(&w.phone);
    assert_eq!(backup_status(&*ws).await, Ok(None));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("backup.bin");
    let slot: SharedStoreSlot = Arc::new(Mutex::new(Some(Arc::clone(&w.store))));
    // Boxed as a spawned task needs it.
    let back_up = || -> Pin<Box<dyn Future<Output = _> + Send + '_>> {
        Box::pin(create_backup(
            &w.api,
            &*ws,
            &slot,
            &w.core,
            &file,
            |_, _| {},
        ))
    };
    // Nothing to back up: the one on the server must stay.
    w.core.request_unit(Command::PerformContactsSync).await;
    assert_eq!(back_up().await, Err(BackupError::Empty));
    assert!(w.files.lock().unwrap().is_empty());

    // More than one page of the store, three messages a millisecond.
    let rows: Vec<_> = (0..1201)
        .map(|i| {
            let mine = i % 2 == 0;
            let json = json!({"id": (700_000 + i).to_string(), "conversationId": "111", "isMine": mine,
                "senderId": if mine { ME } else { "111" }, "text": format!("tin {i}"),
                "date": 1_700_000_000_000_i64 + i / 3, "kind": {"type": "text"}, "status": "sent"});
            let m = ChatMessage::from_json(json.as_object().unwrap(), "111").unwrap();
            to_db_stored(&encode_chat_message(&m, "").unwrap())
        })
        .collect();
    w.store.lock().unwrap().save_messages(&rows).unwrap();
    let listed = SyncWrite::Conversations(vec![("111".to_owned(), 1_700_000_000_400)]);
    w.core.request_unit(Command::PhoneSync(listed)).await;
    // "Nhập dữ liệu" adds the chats the list does not have, and leaves the others as they are.
    let chat = |id: &str| ConversationSummary {
        id: id.to_owned(),
        is_group: false,
        name: "Chép lại".to_owned(),
        avatar: None,
        pinned: false,
        members: 0,
        unread: 0,
        preview: None,
    };
    let imported = SyncWrite::Imported(vec![chat("111"), chat("112")]);
    w.core.request_unit(Command::PhoneSync(imported)).await;
    let stored = w.store.lock().unwrap().load_conversations().unwrap();
    let name = |id: &str| {
        stored
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.name == "Chép lại")
    };
    assert_eq!((name("111"), name("112")), (Some(false), Some(true)));
    let summary = back_up().await.unwrap();
    assert_eq!((summary.conversations, summary.messages), (1, 1201));
    assert!(!file.exists());

    let asked = w.phone.backup.lock().unwrap();
    let cmds: Vec<_> = asked.iter().map(|(cmd, _)| *cmd).collect();
    assert_eq!(cmds, [632, 631, 631, 630, 633]);
    let meta = &asked[3].1;
    assert_eq!(
        (&meta["bkid"], &meta["msg_count"]),
        (&json!("B1"), &json!(1201))
    );
    // The phone opens what was uploaded.
    let body = w.files.lock().unwrap()["/api/backuppc2mb/upload"].clone();
    let size = usize::try_from(summary.size).unwrap();
    let tail = b"\r\n------WebKitFormBoundary0123456789abcdef--\r\n".len();
    let uploaded = &body[body.len() - tail - size..body.len() - tail];
    assert_eq!(meta["checksum"], json!(sha256_hex(uploaded)));
    let salt = STANDARD
        .decode(meta["client_salt"].as_str().unwrap())
        .unwrap();
    let cipher = Cipher::new(&NONCE, &salt).unwrap();
    let packed = cipher.open(&uploaded[4..]).unwrap();
    let chats = parse_partitions(&zstd::decode_all(&packed[..]).unwrap());
    assert_eq!(chats[0].id, "oneone/G_AN");
    let messages = &chats[0].messages;
    assert_eq!(messages.len(), 1201);
    assert_eq!(
        (
            messages[1200].content.as_str(),
            messages[1200].sender_id.as_str()
        ),
        ("tin 1200", "G_ME")
    );
}
