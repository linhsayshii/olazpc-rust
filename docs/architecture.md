# Architecture

Olaz has two apps over one Rust core: a SwiftUI app for macOS and a GTK 4 app for Linux. The core speaks Zalo's PC protocol (`zpw_ver=695`), keeps the state and stores the messages; an app draws, and lends the core what only the system has (files, notifications, camera).

```
 macOS app (SwiftUI, AppKit)            Linux app (GTK 4, libadwaita)
 Sources/Olaz                           linux/src
        | UniFFI (olaz-ffi)                    | direct Rust calls
        +------------------+-------------------+
                           v
   olaz-core   state, decisions, texts          olaz-call    voice and video
        |                                       olaz-agent   MCP server for AI agents
        v
   olaz-api -> olaz-net    HTTP        olaz-store   SQLite, search index
   olaz-ws                 realtime    olaz-media   downloads and cache
   olaz-wire               parsing     olaz-sync    phone sync formats
   olaz-crypto, olaz-json  helpers     olaz-signal, olaz-e2ee   1-1 encryption
```

One line for each crate is at the top of its `src/lib.rs`. Reasons for the choices below are in [DECISIONS.md](../rust/DECISIONS.md) (ADR).

## The core

`olaz-core` is one actor (ADR-016). Everything goes through it in the same way:

1. An app sends a `Command`, or the WebSocket delivers an event.
2. `reduce` changes `CoreState` and returns effects. It does no I/O and reads no clock, so recorded cases (`cases/*.jsonl`) can replay it.
3. The effect runner makes the network calls and asks the app, through the trait `Host`, for what only it can do.
4. The app takes the changes with `next_changes` and redraws. That queue has one reader.

Work that no other state depends on, such as quick messages, privacy settings or a phone sync, runs beside the actor (`features.rs`, `phone_sync.rs`, ADR-033, ADR-040).

On the Mac, `ZaloEngine` mirrors the state for SwiftUI (`ZaloEngine+Core.swift`), with one `ZaloEngine+<Feature>.swift` for each feature, and `ShellModel` holds the navigation. On Linux, `host.rs` implements `Host`, `model.rs` turns changes into rows, and only `ui/` knows GTK.

## Network

- **HTTP** (`olaz-net`): requests are signed and their parameters encrypted (`ParamCipher`). Each service has several hosts. A GET moves on to the next host after a failure; a POST only when the server cannot have processed it, so a message is not posted twice.
- **Realtime** (`olaz-ws`): the `zpw_ws` WebSocket carries binary frames, encrypted and compressed. It notices a silent connection and reconnects.
- **Message ids** are 64-bit and do not fit a `Double`. Parse raw server bytes with `olaz-json` or `JSONLossless`, never plain `JSONSerialization`.

The protocol itself is in [REVERSE-ENGINEERING-NOTES.md](../REVERSE-ENGINEERING-NOTES.md).

## Data on disk

| | macOS | Linux |
|---|---|---|
| Folder | `~/Library/Application Support/Olaz/` | `~/.local/share/olaz/` |
| Login | sealed file | sealed file, key in the desktop's keyring if there is one |
| Log | `logs/engine.log` | stderr |

- Messages are in one SQLite file for each account, `history.sqlite3` (WAL). Both apps use the same format. It is not encrypted; the app lock only covers the window.
- Search has its own FTS5 file, `history.sqlite3.search-v1`, for all chats and for one. It holds words without accents, not message texts, and is rebuilt if deleted. Each match is checked against the stored message (ADR-037, ADR-038).
- Logs hold the shape of events, never tokens or message bodies.

## End-to-end encryption

Only 1-1 chats, with Zalo's variant of Signal. On the Mac, `olaz-signal` does it; Zalo's `libsignal-protocol.js` in JavaScriptCore stays as a fallback, used when the Rust store cannot load or with `defaults write app.olaz.mac olaz.e2eeRust -bool false`. On Linux, `olaz-e2ee` does all of it in Rust. A key store that cannot be read turns encryption off; it never makes a new identity (ADR-015, ADR-041).

## Media, calls and phone sync

- **Media:** `olaz-media` downloads, with DNS over HTTPS as a fallback, and caches files. Uploads are decided in the core; the app reads and prepares the bytes (ADR-031).
- **Calls:** `olaz-call` holds the call's state, relay, SRTP and Opus; `olaz-call-devices` the sound, and for Linux the camera and H.264. The Mac takes camera and H.264 from the system, and can fall back to VNG's `ZaloCall` (ADR-039).
- **Phone sync:** the core asks the phone, downloads and decrypts the batches, and writes them to the store (`olaz-sync`, ADR-040). The backup to the phone still runs Zalo's WASM on the Mac and is Rust on Linux.

The Mac app downloads the official Zalo PC from VNG in the background and checks its signature. Only `ZaloCall` and the backup to the phone need it.

## AI agents

An agent starts Olaz with `--mcp`, which only joins it to the running app over a Unix socket that answers the same user. `olaz-agent` holds the eight tools and the limit of messages per minute. The app tells it which chats are allowed; hidden chats and a locked app give nothing (ADR-042). For users: [agent-mcp.md](agent-mcp.md).

## Adding a feature

1. Endpoint in `olaz-api`, parsing in `olaz-wire`.
2. State, decisions and Vietnamese texts in `olaz-core`: a file in `reduce/` with recorded cases, or a command in `features.rs` when no state reads it.
3. Mac: `olaz-ffi`, then `./scripts/build-rust.sh`, a `ZaloEngine+<Feature>.swift` and a view.
4. Linux: a view in `linux/src/ui/`.
5. Rust tests, and a suite in `Tests/OlazTests`.

The official Zalo PC is the reference for behaviour, wording and server calls.

## Building and testing

```bash
./scripts/build-rust.sh && swift build && swift test   # macOS
( cd rust && cargo test )                              # core
( cd linux && cargo test )                             # Linux app
( cd linux && cargo run --release -- --demo )          # Linux app, made-up data
```

Tests use made-up payloads and local servers; none reaches Zalo or opens a microphone or camera. A test that makes a `ZaloEngine` must pass a temporary `dataDirectory` and `useKeychain: false`. How CI runs the Swift suite is in `scripts/gate-core.sh`, releases in [RELEASING.md](RELEASING.md).
