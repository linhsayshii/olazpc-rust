# olaz-mcp (research prototype)

Lets an AI agent use the running Olaz over MCP: read chats, look at photos, send, react, recall, wait for messages.
Not part of any Olaz build, never run against a real account.

- `src/lib.rs`: the MCP server. The app would hold it, over its own `CoreHandle`, on a Unix socket only the user can open.
- `src/main.rs`: `olaz-mcp`, what the agent starts. It joins stdin and stdout to that socket and knows nothing else.
- `examples/demo`: the real core and store with made-up people and a server that only says yes.

```bash
cargo test
cargo run --example demo -- /tmp/olaz.sock      # in one terminal
claude mcp add olaz-demo -- $PWD/target/debug/olaz-mcp /tmp/olaz.sock
```

Rules the server keeps: hidden chats do not exist for the agent, nothing works while the app is locked, every send,
reaction and recall is approved in the app (`App::approve`), reading marks nothing as read and moves no window.

Before a product: see the `shortcut:` comments, and the user must see in the app that an agent is connected.
