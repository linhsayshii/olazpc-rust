//! An agent with only `olaz-mcp`'s stdin and stdout, against a real core with a made-up server.

#[path = "../examples/demo/world.rs"]
mod world;

use std::sync::atomic::Ordering;

use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult, ContentBlock};
use rmcp::service::{RoleClient, RunningService};
use serde_json::{Value, json};
use world::World;

/// The connection, and the process that stops when it is dropped.
struct Agent(RunningService<RoleClient, ()>, #[allow(dead_code)] tokio::process::Child);

impl Agent {
    async fn call(&self, tool: &'static str, args: Value) -> CallToolResult {
        let Value::Object(args) = args else { panic!("arguments are an object") };
        self.0.call_tool(CallToolRequestParams::new(tool).with_arguments(args)).await.unwrap()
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

async fn start() -> (World, Agent, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (store, socket) = (dir.path().join("history.sqlite3"), dir.path().join("agent.sock"));
    let world = World::new(&store);
    let server = olaz_mcp::Olaz::new(world.core.clone(), world.app.clone(), &store).unwrap();
    tokio::spawn(olaz_mcp::serve(server, olaz_mcp::listen(&socket).unwrap()));
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_olaz-mcp"))
        .arg(&socket)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let pipes = (child.stdout.take().unwrap(), child.stdin.take().unwrap());
    let client = ().serve(pipes).await.unwrap();
    (world, Agent(client, child), dir)
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_sends_reacts_and_recalls() {
    let (world, agent, _dir) = start().await;
    let chats = agent.ok("list_chats", json!({})).await;
    assert_eq!(chats.as_array().unwrap().len(), 2, "the hidden chat stays hidden: {chats}");
    let read = agent.ok("read_messages", json!({"chat_id": "2000"})).await;
    assert_eq!(read.as_array().unwrap().len(), 3);
    assert_eq!(read[1]["photo"], true);
    let found = agent.ok("search_messages", json!({"chat_id": "2000", "query": "tối nay"})).await;
    assert_eq!(found[0]["id"], "5001");
    let photo = agent.call("view_photo", json!({"chat_id": "2000", "message_id": "5002"})).await;
    assert!(matches!(&photo.content[0], ContentBlock::Image(i) if i.mime_type == "image/jpeg" && i.data.len() > 1000));
    assert!(world.requests().is_empty(), "reading asked the server: {:?}", world.requests());

    let reacted = agent.ok("react", json!({"chat_id": "2000", "message_id": "5001", "emoji": "❤️"})).await;
    assert_eq!(reacted["reactions"][0]["mine"], true);
    let sent = agent.ok("send_message", json!({"chat_id": "2000", "text": "Phở nhé", "reply_to": "5001"})).await;
    assert_eq!((&sent["text"], &sent["answers"]), (&json!("Phở nhé"), &json!("Tối nay ăn gì?")));
    let id = sent["id"].clone();
    agent.ok("recall_message", json!({"chat_id": "2000", "message_id": id})).await;
    assert_eq!(world.app.asked.lock().unwrap().len(), 3);
    assert_eq!(world.requests(), ["/api/message/reaction", "/api/message/quote", "/api/message/undo"]);

    let snapshot = world.core.full_snapshot().await.unwrap();
    assert_eq!(snapshot.conversations.open_conversation_id, None, "the user's open chat moved");
    assert_eq!(
        snapshot.conversations.conversations.iter().find(|c| c.id == "2000").unwrap().unread,
        2,
        "reading marked the chat read"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_leaves_without_a_yes() {
    let (world, agent, _dir) = start().await;
    world.app.says_yes.store(false, Ordering::Relaxed);
    agent.refused("send_message", json!({"chat_id": "2000", "text": "Phở nhé"})).await;
    agent.refused("react", json!({"chat_id": "2000", "message_id": "5001", "emoji": "👍"})).await;
    agent.refused("recall_message", json!({"chat_id": "2000", "message_id": "5003"})).await;
    agent.refused("recall_message", json!({"chat_id": "2000", "message_id": "5001"})).await;
    agent.refused("read_messages", json!({"chat_id": "2002"})).await;
    agent.refused("send_message", json!({"chat_id": "2002", "text": "?"})).await;
    world.app.locked.store(true, Ordering::Relaxed);
    agent.refused("list_chats", json!({})).await;
    assert!(world.requests().is_empty(), "{:?}", world.requests());
}

#[tokio::test(flavor = "multi_thread")]
async fn hears_a_new_message() {
    let (world, agent, _dir) = start().await;
    let start = agent.ok("wait_for_messages", json!({"seconds": 0})).await;
    let waiting = agent.ok("wait_for_messages", json!({"cursor": start["cursor"], "seconds": 20}));
    let (heard, ()) = tokio::join!(waiting, async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        world.receive("5100", ("2000", "Mai Anh"), "Đến nơi rồi").await;
    });
    assert_eq!(heard["messages"][0]["text"], "Đến nơi rồi");
}
