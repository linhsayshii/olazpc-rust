//! A made-up server with real Signal devices behind it: the peer's phone and this account's own phone.

#![allow(clippy::unwrap_used)]

use std::collections::HashMap;

use async_trait::async_trait;
use olaz_wire::ChatMessage;

use super::*;

const ME: &str = "100";
const BOB: &str = "200";
const PHONE: u32 = 0;

struct Post {
    endpoint: String,
    msg_type: Option<i64>,
    entries: Vec<JsonObject>,
}

#[derive(Default)]
struct Fake {
    /// Phones by uid. A uid without one has no bundle.
    phones: Mutex<HashMap<String, ZaloSignalStore>>,
    requests: Mutex<Vec<(u16, JsonObject)>>,
    posts: Mutex<Vec<Post>>,
}

impl Fake {
    fn add_phone(&self, uid: &str) {
        self.phones.lock().unwrap().insert(
            uid.to_owned(),
            ZaloSignalStore::generate(&mut rand::rng()).unwrap(),
        );
    }

    fn phone<R>(&self, uid: &str, f: impl FnOnce(&mut ZaloSignalStore) -> R) -> R {
        f(self.phones.lock().unwrap().get_mut(uid).unwrap())
    }

    /// What `uid`'s phone reads in `field` of the last post. The PC sends from device 2.
    fn read(&self, uid: &str, field: &str) -> String {
        let cipher = {
            let posts = self.posts.lock().unwrap();
            let entry = posts
                .last()
                .unwrap()
                .entries
                .iter()
                .find(|e| e["toId"] == uid)
                .unwrap();
            entry[field].as_str().unwrap().to_owned()
        };
        String::from_utf8(self.open(uid, &cipher)).unwrap()
    }

    fn open(&self, uid: &str, cipher: &str) -> Vec<u8> {
        self.phone(uid, |p| {
            block_on(p.decrypt_cipher(ME, PC_DEVICE, cipher, &mut rand::rng()))
        })
        .unwrap()
    }

    /// A cipher from `uid`'s phone to this PC.
    fn seal(&self, uid: &str, plain: &[u8]) -> String {
        self.phone(uid, |p| block_on(p.encrypt_cipher(ME, PC_DEVICE, plain)))
            .unwrap()
            .cipher
    }

    fn count(&self, cmd: u16) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.0 == cmd)
            .count()
    }

    fn last(&self, cmd: u16) -> JsonObject {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|r| r.0 == cmd)
            .unwrap()
            .1
            .clone()
    }
}

#[async_trait]
impl Server for Fake {
    async fn is_authed(&self) -> bool {
        true
    }

    async fn request(&self, cmd: u16, body: JsonObject, _seconds: u64) -> Option<JsonObject> {
        let answer = match cmd {
            wire::GET_BUNDLE => {
                let phones = self.phones.lock().unwrap();
                let keys: Vec<Value> = body["uids"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|u| {
                        let mut key = phones
                            .get(u["uid"].as_str().unwrap())?
                            .bundle_payload()
                            .unwrap()["key"]
                            .take();
                        key["deviceId"] = PHONE.into();
                        Some(json!({"uid": u["uid"], "keys": [key]}))
                    })
                    .collect();
                json!({"error_code": 0, "data": {"keys": keys}})
            }
            wire::GET_LIST_USER => {
                json!({"error_code": 0, "data": {"threads": [{"uid": BOB, "devices": []}, {"uid": ME}]}})
            }
            _ => json!({"error_code": 0, "data": {}}),
        };
        self.requests.lock().unwrap().push((cmd, body));
        Some(object(answer))
    }

    async fn send(
        &self,
        endpoint: &str,
        _peer: &str,
        client_id: i64,
        entries: Vec<JsonObject>,
        _dest_type: i64,
        msg_type: Option<i64>,
    ) -> Result<SendMessageResult, String> {
        self.posts.lock().unwrap().push(Post {
            endpoint: endpoint.to_owned(),
            msg_type,
            entries,
        });
        Ok(SendMessageResult {
            msg_id: "9".to_owned(),
            cli_msg_id: client_id.to_string(),
            ts_ms: 1,
        })
    }

    async fn global_id(&self, uid: &str) -> Option<String> {
        Some(format!("g{uid}"))
    }
    async fn uid_of_global(&self, _gid: &str) -> Option<String> {
        None
    }
    fn imei(&self) -> String {
        "imei".to_owned()
    }
    fn next_client_id(&self) -> i64 {
        7
    }
    fn now_ms(&self) -> i64 {
        1
    }
}

struct World {
    server: Arc<Fake>,
    slot: SharedStoreSlot,
    e2ee: E2ee,
    log: Arc<Mutex<Vec<String>>>,
    told: Arc<Mutex<BTreeSet<String>>>,
    _dir: tempfile::TempDir,
}

fn world(phones: &[&str]) -> World {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("history.sqlite3")).unwrap();
    let server = Arc::new(Fake::default());
    phones.iter().for_each(|uid| server.add_phone(uid));
    let slot: SharedStoreSlot = Arc::new(Mutex::new(Some(Arc::new(Mutex::new(store)))));
    let (log, told) = (
        Arc::<Mutex<Vec<String>>>::default(),
        Arc::<Mutex<BTreeSet<String>>>::default(),
    );
    let e2ee = manager(&server, &slot, &log, &told);
    World {
        server,
        slot,
        e2ee,
        log,
        told,
        _dir: dir,
    }
}

fn manager(
    server: &Arc<Fake>,
    slot: &SharedStoreSlot,
    log: &Arc<Mutex<Vec<String>>>,
    told: &Arc<Mutex<BTreeSet<String>>>,
) -> E2ee {
    let (log, told) = (Arc::clone(log), Arc::clone(told));
    E2ee::new(
        Arc::clone(server) as _,
        Arc::clone(slot),
        move |line| log.lock().unwrap().push(line),
        move |threads| *told.lock().unwrap() = threads,
    )
}

impl World {
    async fn text(
        &self,
        text: &str,
        quote: Option<E2eeQuoteArg>,
    ) -> Result<SendMessageResult, String> {
        self.e2ee
            .send_text(ME, "Tôi", BOB, text, "55", 0, quote, None)
            .await
    }

    fn store<R>(&self, f: impl FnOnce(&mut Store) -> R) -> R {
        f(&mut self.slot.lock().unwrap().as_ref().unwrap().lock().unwrap())
    }
}

fn from_bob(content: impl Into<Value>, kind: &str) -> JsonObject {
    object(json!({"data": {"msgs": [
        {"msgId": "1", "cliMsgId": "2", "uidFrom": BOB, "idTo": ME, "msgType": kind, "content": content.into(),
         "paramsExt": {"platformType": 0}},
    ]}}))
}

fn first(batch: &JsonObject) -> &Value {
    &batch["data"]["msgs"][0]
}

#[tokio::test]
async fn a_conversation_both_ways_and_across_a_restart() {
    let w = world(&[ME, BOB]);
    w.text("xin chào", None).await.unwrap();
    assert_eq!(w.server.read(BOB, "message"), "xin chào");
    assert_eq!(
        w.server.read(ME, "message"),
        "xin chào",
        "my own phone gets a copy"
    );

    let reply = w.server.seal(BOB, "chào bạn".as_bytes());
    let opened = w.e2ee.open_batch(from_bob(reply, "webchat"), ME).await;
    assert_eq!(first(&opened)["content"], "chào bạn");
    assert_eq!(first(&opened)["isE2EE"], true);

    // The app starts again on the same store: same identity, same sessions, nothing to build again.
    let again = manager(&w.server, &w.slot, &w.log, &w.told);
    let reply = w.server.seal(BOB, "còn đó không".as_bytes());
    let opened = again.open_batch(from_bob(reply, "webchat"), ME).await;
    assert_eq!(first(&opened)["content"], "còn đó không");
    again
        .send_text(ME, "", BOB, "còn", "56", 0, None, None)
        .await
        .unwrap();
    assert_eq!(w.server.read(BOB, "message"), "còn");
    assert!(
        w.log
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.contains("ready restored=true"))
    );
    // Logs keep shapes only.
    assert!(
        w.log
            .lock()
            .unwrap()
            .iter()
            .all(|l| !l.contains("chào") && !l.contains(BOB) && !l.contains(ME))
    );
}

#[tokio::test]
async fn devices_are_read_once_per_connection_and_a_new_phone_gets_a_new_session() {
    let w = world(&[ME, BOB]);
    w.text("một", None).await.unwrap();
    w.text("hai", None).await.unwrap();
    assert_eq!(w.server.count(wire::GET_BUNDLE), 1);

    w.server.add_phone(BOB);
    w.e2ee.disconnected();
    w.text("ba", None).await.unwrap();
    assert_eq!(w.server.read(BOB, "message"), "ba");
}

#[tokio::test]
async fn two_sends_at_once_both_open() {
    let w = world(&[ME, BOB]);
    let (a, b) = tokio::join!(w.text("a", None), w.text("b", None));
    a.and(b).unwrap();
    let posts: Vec<String> = (w.server.posts.lock().unwrap().iter())
        .map(|p| {
            p.entries.iter().find(|e| e["toId"] == BOB).unwrap()["message"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    let mut got: Vec<Vec<u8>> = posts.iter().map(|c| w.server.open(BOB, c)).collect();
    got.sort();
    assert_eq!(got, [b"a", b"b"]);
}

#[tokio::test]
async fn nothing_is_posted_when_nothing_can_be_encrypted() {
    let w = world(&[ME]);
    assert_eq!(w.text("bí mật", None).await.unwrap_err(), NOT_READY);
    *w.slot.lock().unwrap() = None;
    assert_eq!(w.text("bí mật", None).await.unwrap_err(), NOT_READY);
    assert!(w.server.posts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_damaged_store_is_never_replaced() {
    let w = world(&[ME, BOB]);
    w.store(|s| s.set_preference_string(STORE_KEY, "{\"identityKey\": broken"))
        .unwrap();
    w.store(|s| s.set_preference_strings(THREADS_KEY, &["300".to_owned()]))
        .unwrap();
    assert!(!w.e2ee.prepare(ME).await);
    assert!(
        w.told.lock().unwrap().contains("300"),
        "or the core would send to 300 in the clear"
    );
    w.e2ee.connected(ME).await;
    assert!(w.told.lock().unwrap().contains(BOB));
    assert!(w.text("bí mật", None).await.is_err());
    assert_eq!(w.server.count(wire::SUBMIT_BUNDLE), 0);
    assert!(w.server.posts.lock().unwrap().is_empty());
    let kept = w.store(|s| s.get_preference_string(STORE_KEY)).unwrap();
    assert_eq!(kept.as_deref(), Some("{\"identityKey\": broken"));
}

#[tokio::test]
async fn a_chat_list_that_could_not_be_read_is_not_replaced() {
    let w = world(&[ME, BOB]);
    let path = w._dir.path().join("history.sqlite3");
    w.store(|s| s.set_preference_strings(THREADS_KEY, &["300".to_owned()]))
        .unwrap();
    w.store(Store::close);
    assert!(!w.e2ee.prepare(ME).await);
    w.store(|s| *s = Store::open(path).unwrap());
    w.e2ee.mark_threads(ME, vec![BOB.to_owned()]).await;
    let list = [BOB.to_owned(), "300".to_owned()];
    let stored = w.store(|s| s.get_preference_strings(THREADS_KEY)).unwrap();
    assert_eq!(BTreeSet::from_iter(stored), BTreeSet::from(list.clone()));
    assert_eq!(*w.told.lock().unwrap(), BTreeSet::from(list));
}

#[tokio::test]
async fn an_unreadable_message_stays_locked_and_does_not_stop_the_next() {
    let w = world(&[ME, BOB]);
    w.text("mở", None).await.unwrap();
    w.server.read(BOB, "message");
    let used = w.server.seal(BOB, b"1");
    w.e2ee
        .open_batch(from_bob(used.clone(), "webchat"), ME)
        .await;
    // The server repeats a message after a launch; its key is spent.
    let next = w.server.seal(BOB, b"2");
    let mut batch = from_bob(used.clone(), "webchat");
    batch["data"]["msgs"]
        .as_array_mut()
        .unwrap()
        .push(first(&from_bob(next, "webchat")).clone());
    let opened = w.e2ee.open_batch(batch, ME).await;
    assert_eq!(first(&opened)["content"], used);
    assert!(first(&opened).get("isE2EE").is_none());
    assert_eq!(opened["data"]["msgs"][1]["content"], "2");
    assert!(
        w.log
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.contains("undecryptable stored=no failed=[peer.whisper 0:"))
    );
}

#[tokio::test]
async fn quotes_keep_empty_fields_empty_and_find_their_owner() {
    let w = world(&[ME, BOB]);
    let quote = E2eeQuoteArg {
        msg_id: "9007199254740993".into(),
        cli_msg_id: "3".into(),
        sender_id: ME.into(),
        sender_name: "x".into(),
        text: "câu cũ".into(),
        ts_ms: 5,
        msg_type: 1,
        attach: None,
        ttl_ms: 0,
    };
    w.text("trả lời", Some(quote)).await.unwrap();
    assert_eq!(w.server.read(BOB, "message"), "trả lời");
    assert_eq!(w.server.read(BOB, "qmsg"), "câu cũ");
    assert_eq!(w.server.read(BOB, "qmsgOwnerDName"), "Tôi");
    assert_eq!(w.server.read(BOB, "qmsgOwner"), "g100");
    {
        let posts = w.server.posts.lock().unwrap();
        let entry = &posts[0].entries[0];
        assert_eq!(posts[0].endpoint, "quote");
        assert_eq!(entry["qmsgId"], 9_007_199_254_740_993_i64);
        assert!(entry.get("qmsgAttach").is_none());
    }

    let mut batch = from_bob(w.server.seal(BOB, b"ok"), "webchat");
    let owner = w.server.seal(BOB, b"g100");
    batch["data"]["msgs"][0]["quote"] =
        json!({"msg": w.server.seal(BOB, b"cu"), "gOwnerId": owner, "ownerId": "0"});
    let opened = w.e2ee.open_batch(batch, ME).await;
    assert_eq!(first(&opened)["quote"], json!({"msg": "cu", "ownerId": ME}));
}

#[tokio::test]
async fn stickers_and_contact_cards() {
    let w = world(&[ME, BOB]);
    w.e2ee
        .send_sticker(ME, BOB, 12, 0x0102_0304, "1", 60_000)
        .await
        .unwrap();
    let id = w.server.posts.lock().unwrap()[0]
        .entries
        .iter()
        .find(|e| e["toId"] == BOB)
        .unwrap()
        .clone();
    assert_eq!(
        w.server.open(BOB, id["stickerId"].as_str().unwrap()),
        [4, 3, 2, 1]
    );
    assert_eq!(id["ttl"], 60_000);

    w.e2ee
        .send_contact_card(ME, BOB, "2", 0, "300", "An", "", "https://a/b.jpg", "")
        .await
        .unwrap();
    let info: Value = {
        let posts = w.server.posts.lock().unwrap();
        assert_eq!(
            (posts[1].endpoint.as_str(), posts[1].msg_type),
            ("forward", Some(6))
        );
        let entry = posts[1].entries.iter().find(|e| e["toId"] == BOB).unwrap();
        assert!(entry["e2eeExt"].as_str().unwrap().contains("\"version\":1"));
        serde_json::from_str(entry["msgInfo"].as_str().unwrap()).unwrap()
    };
    assert_eq!(info["action"], "recommened.user");
    assert_eq!(
        w.server.open(BOB, info["desc"].as_str().unwrap()),
        br#"{"gUid":"g300"}"#
    );

    let number = |n: u32| w.server.seal(BOB, &n.to_le_bytes());
    let content = json!({"id": number(5), "catId": number(6), "type": number(7)});
    let opened = w
        .e2ee
        .open_batch(from_bob(content, "chat.sticker"), ME)
        .await;
    assert_eq!(
        first(&opened)["content"],
        json!({"id": 5, "stickerId": 5, "catId": 6, "cateId": 6, "type": 7})
    );
}

#[tokio::test]
async fn gifs_and_videos_leave_as_ciphers() {
    let w = world(&[ME, BOB]);
    let gif = olaz_api::GifRow {
        id: "a".to_owned(),
        url: "https://g/o.gif".to_owned(),
        thumb: "https://g/p.gif".to_owned(),
        width: 480,
        height: 270,
    };
    w.e2ee.send_gif(ME, BOB, "1", 0, &gif).await.unwrap();
    let video = media::SealedVideo {
        url: "https://v/1".to_owned(),
        key: "KEY".to_owned(),
        thumb_url: "https://v/t.jpg".to_owned(),
        thumb_key: "THUMB".to_owned(),
        duration_ms: 1500,
        width: 40,
        height: 30,
        size: 99,
    };
    w.e2ee
        .send_video(ME, BOB, "2", 60_000, &video)
        .await
        .unwrap();

    let posts = w.server.posts.lock().unwrap();
    let entry = |i: usize| posts[i].entries.iter().find(|e| e["toId"] == BOB).unwrap();
    assert_eq!(
        (posts[0].endpoint.as_str(), posts[0].msg_type),
        ("gif", None)
    );
    let e = entry(0);
    assert_eq!(
        w.server.open(BOB, e["href"].as_str().unwrap()),
        b"https://g/o.gif"
    );
    assert_eq!(
        w.server.open(BOB, e["thumb"].as_str().unwrap()),
        b"https://g/p.gif"
    );
    assert_eq!(
        (&e["width"], &e["action"]),
        (&json!(480), &json!("recommend.gif"))
    );

    assert_eq!(
        (posts[1].endpoint.as_str(), posts[1].msg_type),
        ("forward", Some(5))
    );
    let e = entry(1);
    assert!(e["e2eeExt"].as_str().unwrap().contains("\"version\":0"));
    assert_eq!(e["ttl"], 60_000);
    let info: Value = serde_json::from_str(e["msgInfo"].as_str().unwrap()).unwrap();
    for (field, start, key) in [
        ("videoUrl", "https://v/1?e2esession=", "KEY"),
        ("thumbUrl", "https://v/t.jpg?e2esession=", "THUMB"),
    ] {
        let cipher = info[field].as_str().unwrap().strip_prefix(start).unwrap();
        assert_eq!(w.server.open(BOB, cipher), key.as_bytes());
    }
    let params = w.server.open(BOB, info["prmE2EE"].as_str().unwrap());
    let params: Value = serde_json::from_slice(&params).unwrap();
    assert_eq!(
        (&params["duration"], &params["video_width"]),
        (&json!(1500), &json!(40))
    );
}

/// The phone reads the message the way this app reads one: the keys land in the links, the names in the clear.
#[tokio::test]
async fn photos_and_files_carry_their_keys() {
    let w = world(&[ME, BOB]);
    assert!(w.e2ee.ready(ME, BOB).await);
    assert!(w.server.posts.lock().unwrap().is_empty());
    let url = |n: &str| format!("https://p/{n}.jpg");
    let photo = media::SealedPhoto {
        photo_id: "12345678901234567".to_owned(),
        width: 40,
        height: 30,
        hd_size: 99,
        normal_url: url("n"),
        hd_url: url("h"),
        raw_url: url("r"),
        ori_url: url("o"),
        key: "KEY".to_owned(),
        thumb_url: "https://p/t.jpg?a=1".to_owned(),
        thumb_key: "THUMB".to_owned(),
        server_thumb: String::new(),
    };
    w.e2ee
        .send_photo(ME, BOB, "5", 60_000, "chú thích", &photo)
        .await
        .unwrap();
    let entry = |i: usize| {
        let posts = w.server.posts.lock().unwrap();
        // This account's phone gets its own copy.
        assert_eq!(posts[i].entries.len(), 2);
        let entry = posts[i].entries.iter().find(|e| e["toId"] == BOB);
        (posts[i].endpoint.clone(), entry.unwrap().clone())
    };
    let (path, e) = entry(0);
    assert_eq!((path.as_str(), &e["ttl"]), ("photo", &json!(60_000)));
    assert_eq!(e["photoId"], json!(12_345_678_901_234_567_i64));
    assert_eq!(w.server.read(BOB, "desc"), "chú thích");
    let params: Value = serde_json::from_str(&w.server.read(BOB, "prmE2EE")).unwrap();
    assert_eq!(params["hdUrl"], "https://p/h.jpg?e2esession=KEY");
    assert_eq!(params.get("rawThumbUrl"), None);
    for (field, start, key) in [
        ("thumbUrl", "https://p/t.jpg?a=1&e2esession=", "THUMB"),
        ("oriUrl", "https://p/o.jpg?e2esession=", "KEY"),
    ] {
        let cipher = e[field].as_str().unwrap().strip_prefix(start).unwrap();
        assert_ne!(cipher, key);
        assert_eq!(w.server.open(BOB, cipher), key.as_bytes());
    }

    let file = media::SealedFile {
        file_id: "7".to_owned(),
        url: "https://f/7".to_owned(),
        key: "KEY".to_owned(),
        name: "Báo cáo.zip".to_owned(),
        ext: "zip".to_owned(),
        size: 10,
        md5_hex: "ab".to_owned(),
        folder: Some("{\"type\":1}".to_owned()),
    };
    w.e2ee.send_file(ME, BOB, "6", 0, &file).await.unwrap();
    let (path, e) = entry(1);
    assert_eq!((path.as_str(), &e["fileId"]), ("file", &json!(7)));
    assert_eq!(w.server.read(BOB, "fileName"), "Báo cáo.zip");
    assert_eq!(e["thumb"], "");
    let params: Value = serde_json::from_str(&w.server.read(BOB, "prmE2EE")).unwrap();
    assert_eq!(
        (&params["fType"], &params["fdata"]),
        (&json!(2), &json!("{\"type\":1}"))
    );

    let alone = world(&[ME]);
    assert!(!alone.e2ee.ready(ME, BOB).await);
}

#[tokio::test]
async fn media_links_get_their_file_key() {
    let w = world(&[ME, BOB]);
    w.text("mở", None).await.unwrap();
    w.server.read(BOB, "message");
    let escaped = |c: String| {
        c.replace('+', "%2B")
            .replace('/', "%2F")
            .replace('=', "%3D")
    };
    let url = format!(
        "https://h/f?a=1&e2esession={}&b=x+y",
        escaped(w.server.seal(BOB, b"a+/k=="))
    );
    let content =
        json!({"href": url, "title": w.server.seal(BOB, b"null"), "thumb": "https://h/t?a=1"});
    // The body also arrives as JSON text inside `data`.
    let batch =
        object(json!({"data": Value::Object(from_bob(content, "chat.photo"))["data"].to_string()}));
    let opened = w.e2ee.open_batch(batch, ME).await;
    let inner: Value = serde_json::from_str(opened["data"].as_str().unwrap()).unwrap();
    let content = &inner["msgs"][0]["content"];
    assert_eq!(
        content["href"],
        "https://h/f?a=1&e2esession=a+/k%3D%3D&b=x+y"
    );
    assert_eq!(
        (&content["title"], &content["thumb"]),
        (&json!(""), &json!("https://h/t?a=1"))
    );
}

#[tokio::test]
async fn connecting_publishes_the_keys_once_and_learns_the_peers() {
    let w = world(&[ME, BOB]);
    w.e2ee.connected(ME).await;
    w.e2ee.connected(ME).await;
    assert_eq!(w.server.count(wire::SUBMIT_BUNDLE), 1);
    assert_eq!(*w.told.lock().unwrap(), BTreeSet::from([BOB.to_owned()]));
    assert_eq!(
        w.store(|s| s.get_preference_strings(THREADS_KEY)).unwrap(),
        [BOB]
    );

    w.e2ee.signal(wire::REQUEST_PRE_KEYS, Map::new(), ME).await;
    let sent = w.server.last(wire::SUBMIT_PRE_KEYS);
    assert_eq!(sent["opKeys"].as_array().unwrap().len(), 40);
    // The private halves are on disk.
    let saved = w
        .store(|s| s.get_preference_string(STORE_KEY))
        .unwrap()
        .unwrap();
    let store = ZaloSignalStore::from_js_json(&saved, 1).unwrap();
    assert!(store.pre_keys.keys.contains_key(&65));
    assert_eq!(sent["id"], store.identity.registration_id);
}

#[tokio::test]
async fn a_peer_starts_the_session() {
    let w = world(&[ME, BOB]);
    w.e2ee.prepare(ME).await;
    let bundle = w
        .e2ee
        .with(ME, |s, _| {
            s.signal.as_ref().unwrap().bundle_payload().unwrap()
        })
        .await
        .unwrap();
    w.server
        .phone(BOB, |p| {
            block_on(p.process_bundle(ME, PC_DEVICE, &bundle, &mut rand::rng()))
        })
        .unwrap();
    let hello = w.server.seal(BOB, br#"{"subDevice":[]}"#);
    let session = json!({"uidFrom": BOB, "deviceId": 0, "data": hello, "ts": 77}).to_string();
    let payload = object(json!({"data": {"eesession": [{"msgId": "g1", "sessionData": session}]}}));
    w.e2ee.signal(wire::INIT_SESSION, payload, ME).await;

    let ack = w.server.last(wire::ACK_INIT_SESSION);
    assert_eq!(
        (&ack["type"], &ack["uidTo"], &ack["data"][0]["ts"]),
        (&json!(1), &json!(BOB), &json!(77))
    );
    assert_eq!(
        w.server.open(BOB, ack["data"][0]["data"].as_str().unwrap()),
        br#"{"subDevice":[]}"#
    );
    assert_eq!(
        w.server.last(wire::DONE_PROCESS_SESSION)["info"][0]["gid"],
        "g1"
    );
    assert!(w.told.lock().unwrap().contains(BOB));
}

#[tokio::test]
async fn a_failed_delivery_is_sent_again_once() {
    let w = world(&[ME, BOB]);
    w.text("lần đầu", None).await.unwrap();
    let mine = object(
        json!({"id": "9", "clientId": "55", "senderId": ME, "isMine": true, "text": "lần đầu", "dateMs": 1}),
    );
    let mut message = ChatMessage::from_json(&mine, BOB).unwrap();
    (
        message.is_mine,
        message.kind,
        message.text,
        message.client_id,
    ) = (true, Kind::Text, "lần đầu".into(), "55".into());
    let row = olaz_wire::encode_chat_message(&message, "55").unwrap();
    w.store(|s| s.save_messages(&[olaz_core::messages::to_db_stored(&row)]))
        .unwrap();

    w.server.add_phone(BOB);
    let report = object(json!({"delivereds": [
        {"err": -1, "retry": 0, "fromDI": 2, "deviceId": 0, "cliMsgId": "55", "msgId": "9", "deliveredUids": [BOB]},
        {"err": 0, "deviceId": 0, "cliMsgId": "54", "deliveredUids": [BOB]},
    ]}));
    w.e2ee
        .deliver_reports(wire::DELIVER_SEEN_ONE_ONE, &report, ME)
        .await;
    w.e2ee
        .deliver_reports(wire::DELIVER_SEEN_ONE_ONE, &report, ME)
        .await;

    assert_eq!(
        w.server.last(wire::DELETE_QUEUE_ACK)["delivereds"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let hello = w.server.last(wire::INIT_SESSION)["data"][0]["data"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(w.server.open(BOB, &hello).starts_with(br#"{"subDevice":["#));
    {
        let posts = w.server.posts.lock().unwrap();
        assert_eq!(posts.len(), 2, "{:?}", w.log.lock().unwrap());
        assert_eq!(posts[1].entries.len(), 1);
        assert_eq!(posts[1].entries[0]["clientId"], 55);
        assert!(
            posts[1].entries[0]["e2eeExt"]
                .as_str()
                .unwrap()
                .contains("\"retry\":1")
        );
    }
    assert_eq!(w.server.read(BOB, "message"), "lần đầu");
}

#[test]
fn peer_list_shapes() {
    let answer = object(
        json!({"data": {"data": {"hasMore": 1, "nextReqIid": 4, "threads": [
            {"uid": "u_200", "devices": [{"di": 0, "iid": 5}, {"di": 0, "iid": 6}, {"di": -1}]},
            {"uid": "0"}, {"uid": ME}, {"uid": "g900"},
        ]}}}),
    );
    let list = wire::parse_peer_list(&answer, ME);
    assert_eq!(list.next, Some(4));
    assert!(!list.threads.contains("0") && !list.threads.contains(ME));
    assert_eq!(list.devices.values().next(), Some(&vec![(0, 6)]));
    assert_eq!(
        wire::parse_peer_list(&object(json!({"data": {"threads": ["200"]}})), ME)
            .threads
            .len(),
        1
    );
    assert_eq!(
        wire::error_code(&object(json!({"data": {"error_code": 7}, "error_code": 0}))),
        Some(7)
    );
}

#[test]
fn candidate_order() {
    assert_eq!(open::candidate_devices(None), [0, 2, 1]);
    assert_eq!(open::candidate_devices(Some(3)), [3, 0, 2, 1]);
    assert_eq!(open::candidate_devices(Some(-1)), [0, 2, 1]);
}
