//! An agent with only the two ends of `--mcp`, against a real core with a made-up server.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod world;

use std::os::unix::net::UnixStream as Pipe;

use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::{RoleClient, RunningService};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use world::World;

use super::*;

struct Scene {
    world: World,
    agents: Agents,
    agent: RunningService<RoleClient, ()>,
    news: UnboundedReceiver<News>,
    files: Arc<Mutex<Vec<(String, String)>>>,
    dir: tempfile::TempDir,
}

impl Scene {
    async fn call(&self, tool: &'static str, args: Value) -> CallToolResult {
        let Value::Object(args) = args else {
            panic!("arguments are an object")
        };
        self.agent
            .call_tool(CallToolRequestParams::new(tool).with_arguments(args))
            .await
            .unwrap()
    }

    async fn ok(&self, tool: &'static str, args: Value) -> Value {
        let result = self.call(tool, args).await;
        assert_ne!(result.is_error, Some(true), "{tool}: {result:?}");
        serde_json::from_str(&result.content[0].as_text().unwrap().text).unwrap()
    }

    async fn refused(&self, tool: &'static str, args: Value) -> String {
        let result = self.call(tool, args).await;
        assert_eq!(result.is_error, Some(true), "{tool}: {result:?}");
        result.content[0].as_text().unwrap().text.clone()
    }
}

const STORE: &str = "history.sqlite3";

struct App(
    Arc<olaz_net::SessionClient<world::Server>>,
    tokio::sync::mpsc::UnboundedSender<News>,
    /// The files sent.
    Arc<Mutex<Vec<(String, String)>>>,
);

#[async_trait]
impl Host for App {
    fn tell(&self, news: News) {
        drop(self.1.send(news));
    }
    fn next_client_id(&self) -> i64 {
        self.0.next_client_id()
    }
    async fn photo(&self, url: String, side: Option<u32>) -> Option<Vec<u8>> {
        let original = match url.as_str() {
            "demo:lotus" => b"\x89PNG".to_vec(),
            "demo:jxl" => b"\xff\x0a".to_vec(),
            "demo:heavy" => [b"\xff\xd8\xff".as_slice(), &[0; ORIGINAL_BYTES]].concat(),
            _ => return None,
        };
        Some(side.map_or(original, |_| b"\xff\xd8\xffsmall".to_vec()))
    }
    async fn keep(&self, path: String, name: String, photo: bool) -> Option<String> {
        assert_eq!(photo, path.ends_with("anh"));
        let to = Path::new(&path).with_file_name(format!("kept-{name}"));
        std::fs::copy(path, &to).ok()?;
        to.into_os_string().into_string().ok()
    }
    async fn send_file(&self, chat: String, path: String) -> ComposerOutcome {
        if path.ends_with("hong.pdf") {
            return ComposerOutcome::Failed("Mất mạng.".to_owned());
        }
        if path.ends_with("phim.mp4") {
            std::future::pending::<()>().await;
        }
        self.2.lock().unwrap().push((chat, path));
        ComposerOutcome::Done
    }
}

/// The user picked Mai Anh (2000), not the group (g3000).
async fn access(world: &World, dir: &Path) -> Access {
    let state = world.core.full_snapshot().await.unwrap().conversations;
    let chats = state
        .conversations
        .into_iter()
        .filter(|c| c.id == "2000")
        .collect();
    Access {
        store: Some(dir.join(STORE)),
        locked: false,
        per_minute: 5,
        chats,
    }
}

async fn start() -> Scene {
    // Not hidden, as `tempdir` makes them: that alone would keep its files back.
    let dir = tempfile::Builder::new().prefix("olaz").tempdir().unwrap();
    let world = World::new(&dir.path().join(STORE));
    let (tx, news) = unbounded_channel();
    let files = Arc::default();
    let host = Arc::new(App(Arc::clone(&world.client), tx, Arc::clone(&files)));
    let home = dir.path().to_owned();
    let agents = Agents::new(
        home.clone(),
        Vec::new(),
        Arc::clone(&world.core),
        host,
        Handle::current(),
    );
    agents.allow(Some(access(&world, &home).await));
    while !socket(&home).exists() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let ((client_in, pipe_in), (client_out, pipe_out)) =
        (Pipe::pair().unwrap(), Pipe::pair().unwrap());
    std::thread::spawn(move || pipe(&home, pipe_in, pipe_out));
    let stream = |s: Pipe| {
        s.set_nonblocking(true).unwrap();
        tokio::net::UnixStream::from_std(s).unwrap()
    };
    let agent = ().serve((stream(client_out), stream(client_in))).await.unwrap();
    Scene {
        world,
        agents,
        agent,
        news,
        files,
        dir,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_sends_reacts_and_recalls() {
    let mut s = start().await;
    let chats = s.ok("list_chats", json!({})).await;
    assert_eq!(
        chats.as_array().unwrap().len(),
        1,
        "only what the user picked: {chats}"
    );
    let read = s.ok("read_messages", json!({"chat_id": "2000"})).await;
    assert_eq!(read.as_array().unwrap().len(), 3);
    assert_eq!(read[1]["photo"], true);
    assert_eq!(
        read[0]["time"].as_str().unwrap().len(),
        "2026-12-24 09:30".len()
    );
    let found = s
        .ok(
            "search_messages",
            json!({"chat_id": "2000", "query": "tối nay"}),
        )
        .await;
    assert_eq!(found[0]["id"], "5001");
    let older = json!({"chat_id": "2000", "query": "tối nay", "before_ms": found[0]["time_ms"]});
    assert_eq!(s.ok("search_messages", older).await, json!([]));
    s.refused(
        "view_photo",
        json!({"chat_id": "2000", "message_id": "5001"}),
    )
    .await;
    let photo = s
        .call(
            "view_photo",
            json!({"chat_id": "2000", "message_id": "5002"}),
        )
        .await;
    assert_eq!(
        photo.content[0].as_image().unwrap().data,
        BASE64_STANDARD.encode(b"\xff\xd8\xffsmall")
    );
    assert!(
        s.world.requests().is_empty(),
        "reading asked the server: {:?}",
        s.world.requests()
    );

    let reacted = s
        .ok(
            "react",
            json!({"chat_id": "2000", "message_id": "5001", "emoji": "❤️"}),
        )
        .await;
    assert_eq!(reacted["reactions"][0]["mine"], true);
    let again = json!({"chat_id": "2000", "message_id": "5001", "emoji": "❤"});
    assert_eq!(
        s.ok("react", again).await,
        reacted,
        "a repeat took the reaction back"
    );
    let sent = s
        .ok(
            "send_message",
            json!({"chat_id": "2000", "text": "Phở nhé", "reply_to": "5001"}),
        )
        .await;
    assert_eq!(
        (&sent["text"], &sent["answers"]),
        (&json!("Phở nhé"), &json!("Tối nay ăn gì?"))
    );
    s.refused(
        "recall_message",
        json!({"chat_id": "2000", "message_id": "5001"}),
    )
    .await;
    s.ok(
        "recall_message",
        json!({"chat_id": "2000", "message_id": sent["id"]}),
    )
    .await;
    assert_eq!(
        s.world.requests(),
        [
            "/api/message/reaction",
            "/api/message/quote",
            "/api/message/undo"
        ]
    );

    let state = s.world.core.full_snapshot().await.unwrap().conversations;
    assert_eq!(
        state.open_conversation_id, None,
        "the user's open chat moved"
    );
    assert_eq!(
        state
            .conversations
            .iter()
            .find(|c| c.id == "2000")
            .unwrap()
            .unread,
        2,
        "marked as read"
    );

    let mut told = Vec::new();
    while let Ok(news) = s.news.try_recv() {
        if let News::Did { what, .. } = news {
            told.push(what);
        }
    }
    assert!(
        told.contains(&"Gửi “Phở nhé”".to_owned()) && told.contains(&"Đọc tin nhắn".to_owned()),
        "{told:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn goes_only_where_the_user_allows() {
    let s = start().await;
    let now = access(&s.world, s.dir.path()).await;
    for chat in ["g3000", "2002", "9"] {
        s.refused("read_messages", json!({"chat_id": chat})).await;
        s.refused("search_messages", json!({"chat_id": chat, "query": "a"}))
            .await;
        s.refused("send_message", json!({"chat_id": chat, "text": "?"}))
            .await;
        s.refused(
            "react",
            json!({"chat_id": chat, "message_id": "5004", "emoji": "👍"}),
        )
        .await;
    }
    // A message of another chat, named through one that is allowed.
    s.refused(
        "view_photo",
        json!({"chat_id": "2000", "message_id": "5004"}),
    )
    .await;

    s.agents.allow(Some(Access {
        per_minute: 0,
        ..now.clone()
    }));
    s.ok("read_messages", json!({"chat_id": "2000"})).await;
    s.refused("send_message", json!({"chat_id": "2000", "text": "?"}))
        .await;
    s.refused(
        "react",
        json!({"chat_id": "2000", "message_id": "5001", "emoji": "👍"}),
    )
    .await;
    s.refused(
        "recall_message",
        json!({"chat_id": "2000", "message_id": "5003"}),
    )
    .await;

    for none in [
        Access {
            locked: true,
            ..now.clone()
        },
        Access { store: None, ..now },
    ] {
        s.agents.allow(Some(none));
        s.refused("list_chats", json!({})).await;
        s.refused("read_messages", json!({"chat_id": "2000"})).await;
        s.refused("wait_for_messages", json!({"seconds": 0})).await;
        s.refused("send_message", json!({"chat_id": "2000", "text": "?"}))
            .await;
    }
    assert!(s.world.requests().is_empty(), "{:?}", s.world.requests());

    s.agents.allow(None);
    let cut_off = async {
        // One that slips in before the connection ends gets nothing either.
        while let Ok(answer) = s
            .agent
            .call_tool(CallToolRequestParams::new("list_chats"))
            .await
        {
            assert_eq!(answer.is_error, Some(true), "{answer:?}");
        }
    };
    tokio::time::timeout(Duration::from_secs(5), cut_off)
        .await
        .expect("cut off at once");
}

#[tokio::test(flavor = "multi_thread")]
async fn says_why_a_message_cannot_be_touched() {
    let s = start().await;
    s.agents.allow(Some(Access {
        per_minute: 1,
        ..access(&s.world, s.dir.path()).await
    }));
    olaz_store::Store::open(s.dir.path().join(STORE))
        .unwrap()
        .save_messages(&[world::sent("4000", "2000", now_ms() - 90_000_000)])
        .unwrap();
    let old = json!({"chat_id": "2000", "message_id": "4000"});
    let why = s.refused("recall_message", old).await;
    assert!(why.contains("24 giờ"), "{why}");

    let mine = json!({"chat_id": "2000", "message_id": "5003"});
    s.ok("recall_message", mine).await;
    let gone = json!({"chat_id": "2000", "message_id": "5003", "emoji": "👍"});
    let why = s.refused("react", gone).await;
    assert!(why.contains("thu hồi"), "{why}");
    // The refused reaction left the one of this minute.
    s.ok("send_message", json!({"chat_id": "2000", "text": "một"}))
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sends_no_more_than_the_limit() {
    let s = start().await;
    s.agents.allow(Some(Access {
        per_minute: 2,
        ..access(&s.world, s.dir.path()).await
    }));
    s.ok("send_message", json!({"chat_id": "2000", "text": "một"}))
        .await;
    s.ok(
        "react",
        json!({"chat_id": "2000", "message_id": "5001", "emoji": "👍"}),
    )
    .await;
    let why = s
        .refused("send_message", json!({"chat_id": "2000", "text": "ba"}))
        .await;
    assert!(why.contains("Đã đủ 2 tin"), "{why}");
    assert_eq!(s.world.requests().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn sends_any_file_but_hidden_ones_and_its_own() {
    let mut s = start().await;
    let now = access(&s.world, s.dir.path()).await;
    let send = |path: &Path| json!({"chat_id": "2000", "path": path.to_str().unwrap()});
    // `tempdir` makes hidden folders.
    let home = tempfile::Builder::new().prefix("nha").tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    std::fs::create_dir_all(home.join("con/.ssh")).unwrap();
    for file in [
        "a.pdf",
        "hong.pdf",
        "phim.mp4",
        "con/b.png",
        ".env",
        "con/.ssh/khoa",
    ] {
        std::fs::write(home.join(file), "x").unwrap();
    }
    let link = |to: PathBuf, name: &str| std::os::unix::fs::symlink(to, home.join(name)).unwrap();
    link(home.join("con/.ssh"), "chia-khoa");
    link(s.dir.path().to_owned(), "olaz");
    link(home.join("a.pdf"), "tat.pdf");

    let data = s.dir.path().join(STORE);
    assert_eq!(s.refused("send_file", send(&data)).await, PRIVATE);
    for path in [".env", "con/.ssh/khoa", "chia-khoa/khoa", "con/../.env"] {
        let why = s.refused("send_file", send(&home.join(path))).await;
        assert!(why.contains("tệp ẩn"), "{path}: {why}");
    }
    for path in [
        home.join("con"),
        home.join("khong-co.pdf"),
        "a.pdf".into(),
        "".into(),
    ] {
        let why = s.refused("send_file", send(&path)).await;
        assert!(why.contains("Không có tệp này"), "{path:?}: {why}");
    }
    let other = json!({"chat_id": "g3000", "path": home.join("a.pdf")});
    s.refused("send_file", other).await;
    assert!(s.files.lock().unwrap().is_empty());

    // What was refused did not count: exactly three are left of this minute.
    s.agents.allow(Some(Access {
        per_minute: 3,
        ..now.clone()
    }));
    let sent = s.ok("send_file", send(&home.join("tat.pdf"))).await;
    assert_eq!(sent["sent"], true);
    s.ok("send_file", send(&home.join("con/b.png"))).await;
    let why = s.refused("send_file", send(&home.join("hong.pdf"))).await;
    assert_eq!(why, "Mất mạng.");
    let why = s.refused("send_file", send(&home.join("a.pdf"))).await;
    assert!(why.contains("Đã đủ 3 tin"), "{why}");
    // Still on its way when the agent would stop waiting.
    s.agents.allow(Some(now.clone()));
    let slow = s.ok("send_file", send(&home.join("phim.mp4"))).await;
    assert_eq!(
        (&slow["sent"], &slow["uploading"]),
        (&json!(false), &json!(true))
    );

    for none in [
        Access {
            per_minute: 0,
            ..now.clone()
        },
        Access {
            locked: true,
            ..now
        },
    ] {
        s.agents.allow(Some(none));
        s.refused("send_file", send(&home.join("a.pdf"))).await;
    }
    let real = |path: &str| {
        (
            "2000".to_owned(),
            home.join(path).to_str().unwrap().to_owned(),
        )
    };
    assert_eq!(*s.files.lock().unwrap(), [real("a.pdf"), real("con/b.png")]);

    let mut told = Vec::new();
    while let Ok(news) = s.news.try_recv() {
        if let News::Did { what, .. } = news {
            told.push(what);
        }
    }
    let shown = [
        "Gửi tệp “a.pdf”",
        "Gửi tệp “b.png”",
        "Gửi tệp “hong.pdf”",
        "Không gửi được tệp “hong.pdf”: Mất mạng.",
        "Gửi tệp “phim.mp4”",
    ];
    assert_eq!(told, shown);
}

#[test]
fn olaz_own_files_stay() {
    let home = tempfile::Builder::new().prefix("nha").tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    for file in [
        "Data/Olaz/tin.db",
        "Data/Olaz/logs/engine.log",
        "Caches/Olaz/files/anh.jpg",
        "olaz.plist",
        "Caches/a.pdf",
    ] {
        let file = home.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "x").unwrap();
    }
    std::os::unix::fs::symlink(home.join("Caches/Olaz"), home.join("vong")).unwrap();
    // One is not there, which keeps nothing else back.
    let own = ["chua-co", "Data/Olaz", "Caches/Olaz", "olaz.plist"].map(|p| home.join(p));
    let ask = |path: &str| sendable(&own, home.join(path).to_str().unwrap());
    for path in [
        "Data/Olaz/tin.db",
        "Data/Olaz/logs/engine.log",
        "Caches/Olaz/files/anh.jpg",
        "vong/files/anh.jpg",
        "olaz.plist",
    ] {
        assert_eq!(ask(path), Err(PRIVATE), "{path}");
    }
    assert!(ask("Caches/a.pdf").is_ok());
}

#[test]
fn the_limit_moves_with_the_clock() {
    let (mut meter, start) = (Meter::default(), Instant::now());
    let at = |s| start + Duration::from_secs(s);
    assert!(meter.take(2, at(0)).is_ok() && meter.take(2, at(50)).is_ok());
    assert!(meter.take(2, at(59)).unwrap_err().contains("sau 2 giây"));
    assert!(meter.take(2, at(60)).is_ok(), "the first is a minute old");
    assert!(meter.take(2, at(61)).unwrap_err().contains("sau 50 giây"));
    // The user lowered the limit: both of the last minute count.
    assert!(meter.take(1, at(61)).unwrap_err().contains("sau 60 giây"));
    assert!(meter.take(1, at(120)).is_ok());
}

impl Scene {
    fn save(&self, rows: &[StoredMessage]) {
        let mut store = olaz_store::Store::open(self.dir.path().join(STORE)).unwrap();
        store.save_messages(rows).unwrap();
    }

    /// What came after `cursor`, by id, and the next one.
    async fn news_after(&self, cursor: &Value) -> (Vec<String>, Value) {
        let heard = self
            .ok("wait_for_messages", json!({"cursor": cursor, "seconds": 0}))
            .await;
        let ids = heard["messages"].as_array().unwrap().iter();
        let ids = ids.map(|m| m["id"].as_str().unwrap().to_owned()).collect();
        (ids, heard["cursor"].clone())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn shows_the_original_photo_when_an_agent_can_take_it() {
    let s = start().await;
    let photo = |url: &str, height| Kind::Photo {
        url: Some(url.to_owned()),
        width: 100,
        height,
    };
    s.save(&[
        world::attached("1", photo("demo:jxl", 100)),
        world::attached("2", photo("demo:heavy", 100)),
        world::attached("3", photo("demo:lotus", 9000)),
    ]);
    let ask = |id: &str| json!({"chat_id": "2000", "message_id": id, "original": true});
    let shown = s.call("view_photo", ask("5002")).await;
    let image = shown.content[0].as_image().unwrap();
    assert_eq!(
        (image.mime_type.as_str(), &image.data),
        ("image/png", &BASE64_STANDARD.encode(b"\x89PNG"))
    );
    for id in ["1", "2", "3"] {
        assert_eq!(s.refused("view_photo", ask(id)).await, USE_DOWNLOAD);
        // The smaller copy is still there.
        let small = json!({"chat_id": "2000", "message_id": id});
        assert_ne!(s.call("view_photo", small).await.is_error, Some(true));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_what_a_message_carries_once() {
    let s = start().await;
    let at = |name: &str| s.dir.path().join(name).to_str().unwrap().to_owned();
    for name in ["tep", "anh", "phim"] {
        std::fs::write(at(name), name).unwrap();
    }
    let file = |url: String| Kind::File {
        name: "Báo cáo.pdf".to_owned(),
        size: 3,
        url: Some(url),
    };
    let (width, height) = (1, 1);
    let url = Some(format!("demo:{}", at("anh")));
    s.save(&[
        world::attached("1", file(format!("demo:{}", at("tep")))),
        world::attached("2", Kind::Photo { url, width, height }),
        world::attached("3", file(format!("demo:slow:{}", at("phim")))),
        world::attached("4", file(format!("demo:{}", at("het-han")))),
    ]);
    let ask = |id: &str| json!({"chat_id": "2000", "message_id": id});
    let read = s.ok("read_messages", json!({"chat_id": "2000"})).await;
    let shown = read.as_array().unwrap().iter().find(|m| m["id"] == "1");
    assert_eq!(shown.unwrap()["file"], "Báo cáo.pdf");
    assert_eq!(shown.unwrap()["file_size"], 3);
    assert_eq!(read[0]["file"], json!(null));

    // Reading is enough: nothing is sent.
    s.agents.allow(Some(Access {
        per_minute: 0,
        ..access(&s.world, s.dir.path()).await
    }));
    let got = s.ok("download_file", ask("1")).await;
    assert_eq!(got["path"], at("kept-Báo cáo.pdf"));
    // Moved away by the user: fetched again. Still there: the same one, not a second copy.
    std::fs::write(at("kept-Báo cáo.pdf"), "cũ").unwrap();
    s.ok("download_file", ask("1")).await;
    assert_eq!(
        std::fs::read_to_string(at("kept-Báo cáo.pdf")).unwrap(),
        "cũ"
    );
    std::fs::remove_file(at("kept-Báo cáo.pdf")).unwrap();
    s.ok("download_file", ask("1")).await;
    assert_eq!(
        std::fs::read_to_string(at("kept-Báo cáo.pdf")).unwrap(),
        "tep"
    );

    let photo = s.ok("download_file", ask("2")).await;
    let path = photo["path"].as_str().unwrap();
    assert!(path.contains("kept-Zalo_20"), "{path}");

    let slow = s.ok("download_file", ask("3")).await;
    assert_eq!(
        (&slow["path"], &slow["downloading"]),
        (&json!(null), &json!(true))
    );
    s.ok("download_file", ask("3")).await;
    let done = s.ok("download_file", ask("3")).await;
    assert_eq!(done["path"], at("kept-Báo cáo.pdf"));

    let why = s.refused("download_file", ask("4")).await;
    assert!(why.contains("quá hạn"), "{why}");
    s.refused("download_file", ask("5001")).await;
    s.refused(
        "download_file",
        json!({"chat_id": "g3000", "message_id": "5004"}),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hears_what_a_lost_connection_held_back() {
    let s = start().await;
    let now = now_ms();
    let from = s.ok("wait_for_messages", json!({"seconds": 0})).await["cursor"].clone();
    // After three hours away the live message comes first, those in between only later.
    s.save(&[world::received("6000", "2000", now + 10_800_000)]);
    let (live, cursor) = s.news_after(&from).await;
    assert_eq!(live, ["6000"]);
    s.save(&[
        world::received("6001", "2000", now + 3_600_000),
        world::received("4000", "2000", now - 86_400_000),
        world::sent("6002", "2000", now + 3_600_001),
    ]);
    let (late, next) = s.news_after(&cursor).await;
    assert_eq!(late, ["6001"], "neither history nor the user's own");
    assert!(s.news_after(&next).await.0.is_empty());
    // An answer that got lost is given again.
    assert_eq!(s.news_after(&cursor).await, (late, next));
}

#[tokio::test(flavor = "multi_thread")]
async fn hears_a_message_that_takes_the_place_of_a_deleted_one() {
    let s = start().await;
    let from = s.ok("wait_for_messages", json!({"seconds": 0})).await["cursor"].clone();
    let path = s.dir.path().join(STORE);
    let row = || {
        ReadOnlyStore::open(&path)
            .unwrap()
            .arrivals_now(0)
            .unwrap()
            .row
    };
    let before = row();
    let mut store = olaz_store::Store::open(&path).unwrap();
    store.delete_message("2002", "5005").unwrap();
    s.save(&[world::received("6000", "2000", now_ms())]);
    assert_eq!(row(), before, "SQLite gave the number away again");
    let (heard, next) = s.news_after(&from).await;
    assert_eq!(heard, ["6000"]);
    assert!(s.news_after(&next).await.0.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_synced_history_does_not_hold_up_the_news() {
    let s = start().await;
    let from = s.ok("wait_for_messages", json!({"seconds": 0})).await["cursor"].clone();
    let day = now_ms() - 86_400_000;
    let mut rows: Vec<_> = (0..3000)
        .map(|n| world::received(&format!("h{n}"), "2000", day - n))
        .collect();
    let now = now_ms();
    rows.extend((0..150).map(|n| world::received(&format!("n{n}"), "2000", now + n)));
    s.save(&rows);
    let (first, next) = s.news_after(&from).await;
    let (second, next) = s.news_after(&next).await;
    assert_eq!((first.len(), first[0].as_str()), (100, "n0"));
    assert_eq!((second.len(), second[0].as_str()), (50, "n100"));
    assert!(s.news_after(&next).await.0.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cursor_of_another_store_keeps_only_its_date() {
    let s = start().await;
    let from = s.ok("wait_for_messages", json!({"seconds": 0})).await;
    let from = from["cursor"].as_str().unwrap();
    let (numbers, _) = from.rsplit_once('.').unwrap();
    s.save(&[world::received("6000", "2000", now_ms())]);
    let (heard, next) = s.news_after(&json!(format!("{numbers}.1"))).await;
    assert_eq!(heard, ["6000"], "not the messages it already held");
    assert!(s.news_after(&next).await.0.is_empty());
    for bad in ["", "5", "a.b.c.d", "1.2.3", "1.2.3.4.5"] {
        let why = json!({"cursor": bad, "seconds": 0});
        assert_eq!(s.refused("wait_for_messages", why).await, BAD_CURSOR);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_on_past_messages_of_one_moment() {
    let s = start().await;
    let day = now_ms() - 86_400_000;
    s.save(&["1", "2", "3"].map(|id| world::received(id, "2000", day)));
    let mut seen = Vec::new();
    let mut before = json!({"chat_id": "2000", "limit": 1});
    for _ in 0..6 {
        let page = s.ok("read_messages", before).await;
        seen.push(page[0]["id"].as_str().unwrap().to_owned());
        before = json!({"chat_id": "2000", "limit": 1, "before_ms": page[0]["time_ms"], "before_id": page[0]["id"]});
    }
    assert_eq!(seen, ["5003", "5002", "5001", "3", "2", "1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn hears_a_new_message() {
    let s = start().await;
    let from = s.ok("wait_for_messages", json!({"seconds": 0})).await;
    let waiting = s.ok(
        "wait_for_messages",
        json!({"cursor": from["cursor"], "seconds": 20}),
    );
    let (heard, ()) = tokio::join!(waiting, async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        s.world
            .receive("5101", ("2002", "Bí mật"), "Không cho agent")
            .await;
        s.world
            .receive("5100", ("2000", "Mai Anh"), "Đến nơi rồi")
            .await;
    });
    let heard = heard["messages"].as_array().unwrap();
    assert_eq!((heard.len(), &heard[0]["text"]), (1, &json!("Đến nơi rồi")));
}

#[tokio::test(flavor = "multi_thread")]
async fn history_saved_late_is_no_news() {
    let s = start().await;
    let from = s.ok("wait_for_messages", json!({"seconds": 0})).await;
    // The user scrolled up: a page older than the three messages the chat already had.
    let mut store = olaz_store::Store::open(s.dir.path().join(STORE)).unwrap();
    store
        .save_messages(&[world::received("4000", "2000", now_ms() - 86_400_000)])
        .unwrap();
    let old = s
        .ok(
            "wait_for_messages",
            json!({"cursor": from["cursor"], "seconds": 0}),
        )
        .await;
    assert_eq!(old["messages"], json!([]));

    // A little older than the newest one, brought only now by a new connection.
    store
        .save_messages(&[world::received("5006", "2000", now_ms() - 380_000)])
        .unwrap();
    let new = s
        .ok(
            "wait_for_messages",
            json!({"cursor": old["cursor"], "seconds": 0}),
        )
        .await;
    assert_eq!(new["messages"][0]["id"], "5006");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_that_leaves_at_once_shuts_no_door() {
    let s = start().await;
    for _ in 0..20 {
        drop(Pipe::connect(socket(s.dir.path())).unwrap());
    }
    let late = tokio::net::UnixStream::connect(socket(s.dir.path()))
        .await
        .unwrap();
    ().serve(late).await.expect("still open");
}
