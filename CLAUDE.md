# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project

Olaz is an unofficial, reverse-engineered native macOS Zalo client (SwiftUI + a Swift protocol engine with a Rust core exported via UniFFI). This repo is standalone (https://github.com/linhsayshii/olazpc-rust, no longer a fork) and continues the GPL-3.0 project by Quan Nguyen (qnguyen3/zalo-swift-re), whose app and reverse-engineering work it builds on; see `NOTICE.md`. The ongoing goal is feature parity with the official **Zalo PC for macOS** (client `zpw_ver=695`, Zalo PC 26.11.x): when implementing or fixing a feature, the official client's behavior, wording (Vietnamese UI strings) and server calls are the reference. See `README.md` and `REVERSE-ENGINEERING-NOTES.md` for the wire protocol (signing, ParamCipher, QR login, `zpw_ws` framing and cmd numbers, service-map failover).

Requirements: macOS 26+, Swift 6 toolchain (Xcode, not just CommandLineTools: SwiftUI macros need Xcode's plugins; the scripts auto-pick `/Applications/Xcode*.app` via `DEVELOPER_DIR`). No third-party SwiftPM dependencies. Rust via rustup (1.91+; `build-rust.sh` adds the arm64/x86_64 darwin targets); on a fresh checkout run `./scripts/build-rust.sh` before `swift build` (it produces the git-ignored `rust/build/OlazCoreFFI.xcframework`).

## Commands

```bash
./scripts/build-rust.sh                      # fresh checkout / after Rust changes: xcframework + Swift bindings
swift build                                  # debug build → .build/debug/Olaz
swift test                                   # all tests (Swift Testing: @Suite / @Test / #expect); see the note below
swift test --filter PollTests                # one suite
swift test --filter PollTests/detailParsing  # one test
./scripts/make-app.sh debug                  # bundle build/Olaz.app (ad-hoc signed with JIT entitlement)
open build/Olaz.app
./scripts/release.sh                         # Developer ID sign + notarize → dist/ (needs keychain profile)
```

CI/release workflows live in `.github/workflows/` (`ci.yml`, `release.yml`; see `docs/RELEASING.md`).

Running the tests:

- The scripts pick Xcode by themselves; a bare `swift build` / `swift test` does not. When `xcode-select -p` is the CommandLineTools, set `DEVELOPER_DIR` to an Xcode first (`export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer`), or the SwiftUI macros fail to load.
- A test that reads the real AppKit event queue (`NSApp.nextEvent`, a mouse tracking loop) can stop the helper's main run loop, and the run then ends with exit code 0 and no summary; feed such a loop its events with `trackMouse` (`SelectableMessageTextTests`). Exit code 0 alone is no proof: run the full suite the way `scripts/gate-core.sh` and CI do: `swift test --no-parallel --skip "$TIMING_SWIFT"`, check the log with `scripts/check-test-summary.py`, then run the timing tests alone on a quiet machine. The 19 XCTest recorder suites take about 20 minutes.

Run the bundled app (not the bare binary) for real use: the JIT entitlement in `scripts/Olaz.entitlements` is required for JavaScriptCore, and the SwiftPM resource bundle `Olaz_Olaz.bundle` (JSModules/, Resources/) is copied into the .app and located by `JSBridge/ResourceLocator.swift`.

Headless harness (`main.swift` → `ZaloRuntime/EngineProbe.swift`):

```bash
.build/debug/Olaz --engine-probe login 5        # live QR ticket + PNG
.build/debug/Olaz --engine-probe status 5       # validate saved Keychain session
.build/debug/Olaz --engine-probe audit
.build/debug/Olaz --engine-probe selftest-cloud
open build/Olaz.app --args --ui-smoke <outdir>  # GUI smoke: window screenshots + outline row counts
```

Env vars: `OLAZ_DEBUG_RESPONSES` (log raw API responses). `OLAZ_VERSION`, `OLAZ_BUILD`, `OLAZ_SIGN_IDENTITY`, `OLAZ_NOTARY_PROFILE` for the scripts.

Runtime data lives under `~/Library/Application Support/Olaz/`: `ZaloData/` (SQLite WAL store, session), `ZaloRuntime/` (official Zalo pieces, see below), `logs/engine.log` (shapes only, never tokens or message bodies; keep it that way). Bundle id `app.olaz.mac`.

Zalo allows one PC session per account: quit the official Zalo PC while testing Olaz live.

## Architecture

```
SwiftUI views (App/, Shell/, Views/)  ── @Environment(ZaloEngine.self), ShellModel
        │
ZaloEngine (@MainActor @Observable)   ── ZaloRuntime/ZaloEngine.swift + ZaloEngine+<Feature>.swift
        │
Protocol hosts (ZaloRuntime/Protocol/) ── ZaloSessionClient(+Core), ZaloMediaUpload, ZaloWebSocket, ZaloSQLiteStore,
        │                                 ZaloE2EEManager, ZaloWebKitMigrator, ZaloWireParser (helpers only)
        ▼
Rust core (Sources/OlazCore via UniFFI) ── rust/crates/olaz-* (crypto, wire, ws, net, store, api, media, signal, sync, call, ffi)
        │
JSBridge/ (JavaScriptCore)            ── JSRuntime (WebCrypto shim over CryptoKit), SignalE2EE, JSModules/*.js
```

- **`ZaloEngine` is the single source of truth.** One instance is created in `App/OlazApp.swift` and injected with `.environment(engine)`. Its `phase` (`starting → preparing(RuntimeSetup) → login → signingIn → ready`) drives `App/RootView.swift`. Feature logic is split into `ZaloEngine+<Feature>.swift` extensions (Chat, Media, Poll, Cloud, Contacts, GroupCall, Transfer, Search, Stickers, Notifications, MessageActions, ConversationActions…); feature state structs live alongside (`ChatModels.swift`, `CardSheetModels.swift`, `Models.swift`). Domain state and logic live in `olaz-core` (`CoreEngine`); `ZaloEngine` mirrors it (`ZaloEngine+Core.swift`, `applyCoreChanges`) and keeps view-only caches. Adding a feature usually means: typed endpoint in `olaz-api` → parsing in `olaz-wire` → state, decisions and texts in `olaz-core` (a `reduce/` domain with recorded cases, or an off-actor command like `features.rs` when nothing in `CoreState` reads it, ADR-033) → FFI in `olaz-ffi` → mirror + glue in a `ZaloEngine+X.swift` → view in `Views/` → Rust tests plus a `Tests/OlazTests/*Tests.swift` suite. There is no Swift `ZaloAPIService` any more (removed in beta.9, ADR-033).
- **`ShellModel`** (`Shell/ShellModel.swift`) owns navigation: sidebar destination → content column (conversation list variants: inbox/“Khác”/unread/stranger folder/hidden chats/label/Cloud) → detail column (chat + inspector). Shell names mirror the official tabs.
- **HTTP**: every Zalo API request goes through `ZaloSessionClient` (`get`/`post`/`postMultipart`/`rawRequest`), which delegates unconditionally to the Rust core (`CoreApi`, `CoreHttp`, `CoreRawHttp` in `olaz-api`/`olaz-net`), applying ParamCipher encryption, `signkey`, and per-service host failover from `ZaloDomains` (`SERVICE_MAP_V3`; a GET fails over on 404/5xx/network, a POST only when the server cannot have processed it (404, no connection), or a message could be posted twice; never on `ZaloSessionError`). Don't build URLSession requests to Zalo directly.
- **Realtime**: `ZaloWebSocket` delegates connection management, `zpw_ws` binary frame decoding (header `u8 ver | u16 LE cmd | u8 subCmd`, AES-GCM + gzip/zlib), and queue cursors unconditionally to Rust `CoreWs` (`olaz-ws`); `ZaloEngine` dispatches by cmd. Message ids are 64-bit and exceed `Double` precision: Rust uses `serde_json` (`arbitrary_precision`), and Swift callers parse through `JSONLossless` (in `ZaloCrypto.swift`), never plain `JSONSerialization` on raw server bytes.
- **Storage**: `ZaloSQLiteStore` is an actor over SQLite3 (WAL) that delegates core message, conversation, search, and preference operations unconditionally to Rust `CoreStore` (`olaz-store`), while keeping the schema DDL, migrations and the E2EE repair helpers on `sqlite3`. `ZaloWebKitMigrator` reads the legacy WebKit IndexedDB from older Olaz/SwiftZalo builds; `App/LegacyMigration.swift` migrates the old `dev.swiftzalo.app` bundle id and must run before anything opens cookies/preferences. The launch E2EE repair scans each row once (`e2eeRepairRowid2` preference, same rule in Swift and Rust). See ADR-036. Every message search reads one index file, `history.sqlite3.search-v1`, which only ever reads the store (ADR-037); the search inside a chat filters it by conversation and, while it cannot answer, scans that chat on the store worker's own read-only connection (ADR-038).
- **E2EE**: 1-1 Signal E2EE runs in Rust `olaz-signal` (`CoreSignal`) behind `ZaloE2EEManager`, keys persisted in SQLite. Zalo's own `libsignal-protocol.js` in JavaScriptCore stays as the fallback (ADR-015): it takes over for a launch when the Rust store cannot load, and `olaz.e2eeRust` = false or `OLAZ_E2EE_RUST=0` makes it decide again, with Rust comparing in shadow. Both read and write the same saved store.
- **Phone → Mac history sync**: the core runs the whole transfer (`olaz-sync` formats, `olaz-core` `phone_sync.rs`, ADR-040): it needs no WASM, no JavaScript and no zstd on the Mac. `CoreEngine` in `olaz-ffi` owns the `PhoneSyncRunner`, feeds it the phone's events and cancels it before a sign-out; `ZaloEngine+Transfer.swift` is only the offer, the buttons and the card's state (`CoreHost.phoneSyncChanged`). The backup to the phone (`ZaloEngine+PCBackup.swift`) still runs Zalo's backup WASM from the official `app.asar` in JavaScriptCore; `pc_backup.rs` is its Rust version for Linux.
- **Official runtime**: `ZaloRuntimeInstaller` downloads the pinned official Zalo PC DMG from VNG (or copies an installed `Zalo.app` of the same version), verifies VNG's signature and keeps `ZaloHelper.app` under `~/Library/Application Support/Olaz/ZaloRuntime/current/`. Olaz redistributes no VNG files but the two call sounds in `NOTICE.md`; `.gitignore` excludes extracted assets (`reanalysis/app_extracted/`, `lang_vi.json`, Zalo logos).
- **Bumping Zalo**: edit `ZaloRuntime.pinned` (`version`, `url`, `sha256` in `Sources/Olaz/ZaloRuntime/ZaloRuntimeInstaller.swift`), run `python3 scripts/check-e2ee-group-flag.py` on the new `app.asar` (if it fails, reopen U17 at `rust-core-plan/u17-group-e2ee`), and retest.
- **Uploads**: photo / file / video uploads, plain and E2EE (`ZaloMediaUpload*.swift`), are host calls of the `olaz-core` media domain (ADR-031): Swift keeps the bytes, ImageIO and CryptoKit, every request goes through `CoreHttp`. E2EE `listParams` entries and the send itself come from `olaz-api` (`e2ee_list_param_entry`, `CoreApi.sendE2eeMessage`).
- **App lock**: `AppLock` (`ZaloRuntime/AppLock.swift`, `Views/AppLockViews.swift`) is local to this Mac: a 4-digit code as salted PBKDF2 in the preferences (never the Keychain: with the self-signed certificate macOS lets only the build that wrote an item read it, and the prompt blocks the launch), asked for at every launch and on `⌘L`. While `engine.appLock.isLocked`, an AppKit cover (`AppLockCover.swift`) hides the shell, which stays mounted because rebuilding it froze the window for 0.43 s (it is taken down for a sheet, full screen or a closed window), the open chat is closed, and banners carry no name, text or inline reply. A new window, menu command or notification action must check it. Do not count on `.onDisappear` to put something away on lock: `MainShellView.putAway` does.
- **Folders**: the core lets a readable folder through as `<name>.zip`; the host zips it (`olaz-media` `folder_zip.rs`) inside the upload call. A folder message (`fType` 2) is marked by its text "[Thư mục] <name>" (`folder_text`, `ChatMessage.folderName`), there is no stored field.
- **Calls in Rust**: `olaz-call` places and takes calls, 1-1 and in groups, without `ZaloCall`, `olaz-call-devices` gives it sound (and, for Linux, camera and OpenH264) (ADR-039). On macOS `CoreCalls` (`olaz-ffi` `calls.rs`) feeds `RustCalls.swift` (state, tones), `CallVideo.swift` (AVFoundation camera, VideoToolbox H.264) and `Views/CallWindow.swift`; used unless `OlazPrefs.rustCalls` is off (Settings ▸ Chung, on by default since beta 13). Its log lines reach engine.log as `call: …`. Never open a microphone, camera or real call in a test. `cargo run -p olaz-call-devices --example try_devices` tries a machine's devices without calling anybody. The hidden preference `olaz.callToVideoTrial` tries to turn a voice call into a video call; it does not work and must stay off for users. What follows is the path when the switch is off.
- **Calls**: call signalling (`ZaloVoiceCallProtocol.swift`, `/api/voicecall/*`, `/api/znoise`) stays Swift with the call host. `CallBridge`/`CallTransport` launch VNG's signed `ZaloCall` (inside `ZaloHelper.app`) once the session is ready, like the official `launch_native_in_startup` (default on), and keep it running between calls; they talk to it over an AES-128-CBC framed UNIX socket (`UnixSocketServer`) and kill it on quit (`applicationWillTerminate`; ZaloCall does not exit when its sockets close) or account change. Replies to the helper go through `sendToRunningNative`, never a send that starts a helper: a ZaloCall without `init` answers `makeCall` with `killMe`.
- **Media**: `MediaLoader` loads CDN media and files unconditionally through Rust `CoreMedia` (`olaz-media`, which owns DoH fallback for `*.zadn.vn`, pinned TLS, and the disk files cache; Swift keeps `URLCache` image bytes, ImageIO decode, `NSCache`, and quarantine); `DoHResolver` and `PinnedHTTPSClient` are kept solely for `ZaloRuntimeInstaller`. A body shorter than its `Content-Length` is an error, and an empty cached photo counts as absent: "Thử lại" overwrites the entry, because `removeCachedResponse` leaves it readable for seconds.
- **AI agents**: they use the running app over MCP, on the Mac and on Linux (`olaz-agent`, ADR-042): an agent starts Olaz with `--mcp`, which only joins it to the app's socket, so `main.swift` handles it before anything that touches the data folder. Off at first. `AgentAccess.swift` tells the core what is allowed after every change; hidden chats and a locked app give nothing.
- **Linux app**: `linux/` is a GTK 4 / libadwaita app in Rust over `olaz-core`, in its own Cargo workspace, with its own CI (`.github/workflows/linux.yml`: tests, `.deb`, Arch package). A change in `rust/crates` must keep it building (`cd linux && cargo test`). Its look, wording and behaviour follow the Mac app; what differs is in `linux/README.md` (ADR-041).

## Performance

`docs/chat-scroll-perf.md` covers scrolling (the AppKit-backed message and conversation lists, `Olaz --scroll-bench`). `docs/app-performance.md` covers launch, incoming messages, opening a chat and in-chat search, with what is still open. Two rules those pages rest on:

- A view above the message list must not read what changes on every message. `ConversationDetail` hands `ChatView` and `ChatInspector` a `ConversationSummary.withoutActivity` (no preview, no unread count); a view that needs the unread count reads it from the engine itself, as `ChatReadTracker` does. `ChatFrameRenderTests` counts `ChatView.body` runs.
- Host callbacks that only feed the test trace check `engine.hasHostTrace` off the main actor and return at once without it. Do not add main-actor hops to a host callback on the frame path.

## Gotchas

- `ZaloWireParser` is now only a namespace of small synchronous id / format helpers (pinned to `olaz-wire` by `rust/crates/olaz-wire/tests/golden/helpers.json`, read by `helpers_golden.rs` and `HelperGoldenTests.swift`), the `StoredMessage` codec, and thin adapters to the Rust parser. Change a helper on both sides and in that file together.
- `ZaloEngine()` with no arguments uses the real data directory and Keychain. Tests must pass a temp `dataDirectory` and `useKeychain: false`, above all when they start a core (`ensureCoreEngine()`).
- Some doc comments (e.g. `ZaloRuntimeInstaller.swift`, `reanalysis/bridge-spec.md`) still describe the earlier WKWebView/Electron-preload host architecture. The current app has no WKWebView; treat those as historical context for how the official client behaves.
- `Parking/` is old code, not part of any SwiftPM target (targets build only `Sources/Olaz` and `Tests/OlazTests`).
- Tests use `@testable import Olaz` and exercise parsers/state with inline JSON fixtures shaped like real server payloads (plus local HTTP servers like `FakeZaloServer`); there are no live-network tests.
- UI strings are Vietnamese, matching the official client.
