# Rust port decisions

## ADR-001: Target platform is macOS only
Status: accepted (2026-11-22)
Context: Olaz is a macOS SwiftUI app. The owner wants better performance and smoother UI, on macOS only.
Decision: The Rust core targets `aarch64-apple-darwin` and `x86_64-apple-darwin`. No iOS/Android work.
Consequences: macOS-only crates and APIs (Keychain, Security.framework) are allowed in later units.

## ADR-002: Rust core + native SwiftUI UI
Status: accepted (2026-11-22)
Context: UI smoothness comes from SwiftUI; protocol, crypto, parsing and storage are pure logic that Rust can run off the main actor.
Decision: Port the protocol engine to a Rust core. Keep SwiftUI views. Swift calls Rust through UniFFI (one `olaz-ffi` crate, built as a static lib/XCFramework and linked from `Package.swift`).
Consequences: `Views/`, `Shell/`, `App/` stay Swift. `ZaloEngine` shrinks to a thin `@Observable` adapter over Rust state.

## ADR-003: First milestone is core chat
Status: accepted (2026-11-22)
Context: Porting all 53k lines at once is too risky.
Decision: Milestone 1 = crypto/signing/ParamCipher, lossless JSON, wire parser, `zpw_ws` framing, SQLite store, session HTTP client with failover, QR login, send/receive text. Later: media, poll, cloud, calls, E2EE, phone sync, migrators.
Consequences: E2EE (`libsignal-protocol.js`) and phone sync (libzproto WASM) stay in JavaScriptCore until their own wave.

## ADR-004: Cargo workspace under `rust/` in this repo
Status: accepted (2026-11-22)
Context: The Swift app must keep running while units move.
Decision: One workspace `rust/`, one crate per unit in `rust/crates/<name>`. The Swift app switches module by module to the Rust core; old Swift stays as reference until its unit is cut over.
Consequences: `rust/target/` is git-ignored.

## ADR-005: Equivalence bar = Swift behavior
Status: accepted (2026-11-22)
Context: `rust-anything` does not support Swift, so its `record`/`diff` cannot run. The Swift tests (`Tests/OlazTests`) hold inline fixtures shaped like real server payloads.
Decision: Each unit ports the relevant Swift test fixtures as Rust tests with identical expected values. Deterministic functions (hashing, AES-CBC with zero IV, signkey, ParamCipher, frame codec) also get golden vectors produced by running the Swift code. Byte-for-byte equality for crypto and wire formats; equal-after-parse for JSON.
Consequences: A mismatch is a bug in the port, never in the fixture.

## ADR-006: Same on-disk formats
Status: accepted (2026-11-22)
Context: Users already have `~/Library/Application Support/Olaz/ZaloData/` SQLite stores.
Decision: `olaz-store` opens the existing database with the exact same schema, table and column names, WAL mode, and migrations. No schema change in milestone 1.
Consequences: Swift and Rust can read the same DB during cutover.

## ADR-007: Crate choices
Status: accepted (2026-11-22)
Decision: `serde_json` with `arbitrary_precision` (lossless 64-bit ids, replaces `JSONLossless`); RustCrypto (`aes`, `cbc`, `aes-gcm`, `md-5`, `sha2`, `base64`, `hex`); `flate2` (zlib/gzip); `rusqlite` with `bundled`; `tokio` + `reqwest` (rustls) + `tokio-tungstenite` for networking; `uniffi` for FFI; `thiserror` for errors.
Consequences: No `unsafe` in unit crates. No `unwrap`/`expect` outside tests.

## ADR-008: Logging stays shape-only
Status: accepted (2026-11-22)
Context: `logs/engine.log` must never contain tokens or message bodies.
Decision: Rust logging (`tracing`) logs shapes and lengths only, same rule.

## ADR-009: Never rely on serde_json Map order
Status: accepted (2026-11-22)
Context: `olaz-wire` enables serde_json `preserve_order`; Cargo unifies features across the workspace, which silently changed `olaz-ws` key order and broke a golden test.
Decision: Code that needs a key order sorts explicitly; code that needs insertion order relies on `preserve_order` being on workspace-wide. MSRV is 1.88 (`sha2` 0.11).
Consequences: Unit tests must run with `cargo test --workspace`, not only `-p`, before a unit is marked done.

## ADR-010: One SQLite library per process
Status: accepted (2026-11-22)
Context: Swift links the system `libsqlite3`; `olaz-store` used rusqlite `bundled`, a second SQLite copy in the same process. Two copies on the same WAL file break POSIX advisory locking (closing a connection in one copy drops the other's locks), which can corrupt the DB.
Decision: rusqlite links the system SQLite (no `bundled`). Same library, same locks.
Consequences: SQLite version = the macOS one. Swift and Rust may share the DB file during cutover.

## ADR-011: Cutover behind a flag
Status: superseded by ADR-017 (2026-11-24); originally accepted (2026-11-22)
Context: No live check has run yet; Zalo allows one PC session per account.
Decision: The Rust chat path is enabled by `OLAZ_RUST_CORE=1` (env) or the `olaz.rustCore` UserDefaults bool. Default off until the live check passes; then default on, then delete the Swift path.
Consequences: Both paths must build and pass tests until the Swift path is deleted.

## ADR-012: Rust chat path on by default
Status: superseded by ADR-017 (2026-11-24); originally accepted (2026-11-23), superseded the default in ADR-011
Context: Live check on 2026-11-23 passed for receive (1-1, group, media), history paging, send text/mention/quote, seen, reactions, recall, delete-for-me, restart persistence. Typing and in-message search fail on both paths (pre-existing bugs, not port regressions).
Decision: `RustCore.isEnabled` defaults to true. `OLAZ_RUST_CORE=0` or `olaz.rustCore=false` falls back to Swift. The Swift chat path is deleted only after a commit and a period of daily use.
Consequences: Tests run with the Rust path unless they set the flag; `OLAZ_RUST_CORE=0 swift test` covers the fallback.

## ADR-013: Typed history and lookups; non-plain ws envelopes stay raw
Status: accepted (2026-11-23), wave 5a
Context: After 4a only the realtime path was typed end to end. History HTTP answers crossed as lossless JSON that Swift parsed to a dictionary, re-serialised and handed back to the core; the single-message store lookup returned a raw row that Swift re-decoded.
Decision:
- `CoreApi.fetch_history` returns `HistoryRecord { has_more, is_old, last_msg_id, uids, batch }`. `batch` is a `HistoryBatch` object that keeps the parsed answer in Rust; Swift resolves `uids` to contact names (a MainActor lookup) and calls `batch.events(my_uid, options)` for the typed `WireEvent`s, the same two-phase shape as `WirePayload`. `batch.raw_json()` remains only for the callers that read raw fields (`applyBatchResponse` seeding, cloud-message lookups, `EngineProbe`); no hot-path caller uses it. The Swift path wraps its dictionary in the same `ZaloHistoryPage`.
- `CoreStore.message_chat` returns the typed `StoredChat`; Swift uses it where it only needs a `ChatMessage` (`findMessageForMedia`, remote reactions). `CoreStore.message` stays for `resolveServerAndClientIds`, which needs the raw `client_id` column and the raw JSON fallback.
- Non-plain `zpw_ws` envelopes stay raw (`WsListener.on_event`, `payload_json`). They are: E2EE cmds 535/551/552 and any envelope with a Signal cipher (decrypted by the Swift/JS Signal layer, which needs the JSON), `error_code != 0` (duplicate login), control/sync items (typing, mute, voip: parsed in Swift, there is no Rust parser for them), mobile-sync events (`ZaloPhoneSync`, Swift/WASM), 534/570, and the auth answer (cmd 1). The only ones Rust already interprets itself are auth (queue seeding) and `file_done`/`video_done` (waiter wake-up inside `olaz-ws`); Swift reads only `error_code` of the former and re-records the latter redundantly. They occur a handful of times per session, none on the message hot path, so typing them would add FFI surface without a measurable gain until the E2EE and control consumers move to Rust.
Consequences: History pages parsed in Rust never exist as a Swift dictionary on the Rust path. `HistoryRecord` lost its `raw_json` field and its `Eq` derive (it holds an object handle). Polling results (`fetch_chat_from_polling`) still cross as JSON (fallback path, not the chat hot path).


## ADR-014: Media layer in Rust; explicit cancellation token; webpki roots
Status: accepted (2026-11-23), wave 5c
Context: `MediaLoader` / `DownloadManager` network and disk work ran on Swift actors. UniFFI's Swift bindings do NOT cancel the Rust future when the awaiting Swift `Task` is cancelled (`uniffiRustCallAsync` only frees it after completion), so "drop on cancel" does not hold. `rustls-tls-native-roots` cost ~1.4 s per reqwest client on first use (keychain trust evaluation).
Decision:
- `olaz-media` owns fetch, DNS policy (system probe, DoH fallback, dead hosts, same endpoints/TTLs), pinned TLS (a reqwest client whose resolver is the DoH answer: SNI and certificate validation stay on the real hostname), single-flight that aborts when the last waiter leaves, a 6-slot semaphore, deadlines and idle timeouts, the files cache with the unchanged `<stableHash>.<ext>` layout, part files, atomic rename, LRU trim, and `SecureStream` decrypt.
- Every async `CoreMedia` export takes a `MediaCancel`; Swift wraps calls in `withTaskCancellationHandler` and calls `cancel()`. A cancelled call returns at once and the work future is dropped, which aborts the transfer and removes temp files (tested in Rust and Swift: the server sees the connection close).
- Swift keeps `ZaloMediaURL` parsing, ImageIO decode, `NSCache`, the image-bytes `URLCache`, and quarantine (a `MediaPublishHook` called before the final rename). The error enum is `MediaCoreError` (`MediaFailure` already exists in `RemoteImage.swift`).
- webpki roots only, matching `olaz-net`.
Consequences: clients are built lazily on the first Rust fetch; `OLAZ_RUST_CORE=0` restores the URLSession / Network.framework path.

## ADR-015: E2EE in Rust = libsignal v0.73.0, vendored with a 5-line Zalo patch; JS-format records stay the interchange format
Status: accepted for the cutover plan (2026-11-23), wave 6b (compatibility spike). Wave 6c (2026-11-23) landed steps 1-3 of the cutover plan: shadow decrypt on by default, authoritative switch behind a flag, JS fallback tested (see "Wave 6c: what landed"). Rust is the default since 2026-12-31 (see "U0b phase 2"). Step 3's deletion of the JS runtime is NOT done: JS stays in the tree.
Context: 1-1 Signal E2EE runs Zalo's own `libsignal-protocol.js` in JavaScriptCore (`ZaloE2EEManager` + `zalo-e2ee.js`). The owner chose the official `libsignal-protocol` crate (AGPL-3.0, GPL-3.0 repo, acceptable). Question: can it read what JS persisted, produce ciphertexts JS accepts, and write records JS reads back, so the JS path can stay as a fallback during rollout?

### What JS stores and sends (read from `vendor/libsignal-protocol.js` and `zalo-e2ee.js`)
- Library: VNG's fork of `libsignal-protocol-javascript` (Zalo PC 26.10.20 `app.asar`), protocol v3, X3DH, `libsignal.VERSION = 2`. Fork changes that matter: KDF `info` strings `ZaloText` (X3DH), `ZaloRatchet` (DH ratchet step), `ZaloMessageKeys` (per-message keys) instead of `Whisper*`; version byte fixed at `0x33`; `getSessionTs` hook (the Olaz glue returns `undefined`, so inert).
- Persistence: ONE SQLite `preferences` value, key `zaloE2EEPCStoreV1`, a JSON text written by `ZaloE2EE.pc.serializeState`: `{version:1, registrationId, nextPreKeyId, signedPreKeyId, identity:{pubKey,privKey} (base64, 33-byte 0x05-prefixed public, 32-byte private), preKeys:{id:{pubKey,privKey}}, signedPreKeys:{id:{pubKey,privKey,signature}} (signature base64, 64 bytes), sessions:{"<uid>_<dev>.<dev>": "<JS SessionRecord.serialize() text>"}, trusted:{"<uid>_<dev>": base64 identity key}}`. The PC device is deviceId 2; peer addresses are `name = "<uid>_<dev>"`, `device = <dev>`, string form `name.dev`; identity trust is keyed by name (TOFU). `e2eeThreadsV1` (the list of E2EE conversations) is unrelated and stays Swift.
- Session record (`SessionRecord.serialize()`): JSON `{"sessions": {<baseKey>: S}, "version": "v1"}`, keys and chain ids are binary strings (one char per byte, U+0000..U+00FF). `S = {registrationId (remote), currentRatchet:{rootKey, lastRemoteEphemeralKey, previousCounter, ephemeralKeyPair:{pubKey,privKey}}, indexInfo:{remoteIdentityKey, closed (-1 open, else ms), baseKey, baseKeyType (1 ours, 2 theirs)}, oldRatchetList:[{added, ephemeralKey}], pendingPreKey?:{signedKeyId, baseKey, preKeyId?}, <chainId = ratchet pubkey>: {chainType (1 sending, 2 receiving), chainKey:{counter, key?}, messageKeys:{<index>: <32-byte seed>}}}`. `chainKey.counter` is the index of the LAST derived message key (-1 on a fresh chain) and `key` is the chain key after it; closed receiver chains lose `key` but keep skipped `messageKeys` (seeds, not expanded keys).
- Wire (cmd 535/551/552 envelopes stay raw JSON, ADR-013): a cipher is base64 of `[type: 3 PreKeyWhisperMessage | 1 WhisperMessage][0x33 | protobuf]`; a WhisperMessage ends with an 8-byte MAC = HMAC-SHA256(macKey, senderIK33 || receiverIK33 || 0x33 || protobuf)[..8]; body is AES-256-CBC, keys from HKDF-SHA256(seed, salt 0, `ZaloMessageKeys`) = cipher 32 | mac 32 | iv 16. PreKeyWhisperMessage proto: preKeyId=1, baseKey=2, identityKey=3, message=4, registrationId=5, signedPreKeyId=6.

### Compatibility result
Same as libsignal v3 except the four labels/bytes below, so a Rust implementation is possible with a tiny patch.
- libsignal-protocol 0.74+ is unusable: X3DH is rejected ("X3DH no longer supported") and SPQR is mandatory. v0.73.0 is the last tag that starts and accepts v3 sessions. Pinned there.
- Upstream does NOT interoperate unpatched: it derives with `WhisperText` / `WhisperRatchet` / `WhisperMessageKeys` and writes version byte `0x34` (low nibble = current version 4), which JS rejects (`(v & 15) > 3`) and which changes the MAC input. A negative control confirmed both: restoring `WhisperText` breaks JS->Rust decryption of an X3DH message; restoring `0x34` breaks every Rust->JS message.
- Patch (`rust/vendor/libsignal-protocol/zalo-source.patch`, 5 changed lines, applied through `[patch."https://github.com/signalapp/libsignal"]` so `olaz-signal` still declares the git tag): the three labels, and the low nibble of the version byte in `SignalMessage::new` / `PreKeySignalMessage::new`. The decode side needed no change. Vendoring also replaced `build.rs`/`prost-build` with pre-generated prost code (no `protoc` needed) and inlined the workspace manifest.
- Verdicts (fixtures from the REAL bundled JS library run in node, fresh test keys; `rust/crates/olaz-signal/tests/`):
  - JS -> Rust: PASS. Rust loads JS-written stores (identity, prekeys, signed prekeys, sessions with skipped keys and closed chains) and decrypts all 13 JS ciphertexts of the scenario from the JS snapshot taken just before each one: X3DH with a one-time prekey, three PreKeyWhisperMessages delivered 2,1,3, replies delivered out of order, five-message bursts delivered 4,2,5,1,3, several DH ratchet turns, a skipped key held across a snapshot, plus a tamper check.
  - Rust -> JS: PASS. Rust Alice starts from a JS Bob's bundle (XEdDSA signature verified both ways), PreKey and plain messages decrypt in JS, out of order, and Bob's replies decrypt in Rust. A Rust-created, Rust-advanced store (holding a skipped key) written as `zaloE2EEPCStoreV1` JSON is accepted by `initOrRestore`, JS decrypts the skipped message from it, JS continues the session, and Rust reads the JS-rewritten store and keeps talking.
  - Record round trip: JS -> Rust -> JS is semantically identical for all 52 session records in the 29 snapshots (7 with skipped message keys, 23 closed receiver chains) (only synthesised `oldRatchetList.added` clocks differ); every JS snapshot, converted by Rust without any Rust crypto, is accepted by JS which then decrypts the next ciphertext. Rust -> JS -> Rust -> JS is a fixed point and the converted sessions keep working (including skipped keys).
- Field mapping (convert.rs): `index = counter + 1` for every chain; `session_version = 3`; `alice_base_key = indexInfo.baseKey`; `remote_registration_id = registrationId`; JS sessions closed != -1 become libsignal previous sessions (newest first); libsignal keeps receiver chains oldest first (newest last, trimmed at 5), JS's current one is `lastRemoteEphemeralKey`; skipped keys map 1:1 because libsignal 0.73 also stores them as seeds. Derived on import: `local_identity_public`, `local_registration_id` (from the store), pending-prekey timestamp (import time).
- Losses and the rules that cover them: (1) `baseKeyType`, `closed`, `lastRemoteEphemeralKey` have no libsignal field; they are recoverable from the JS JSON itself on re-import, so the JSON is a complete carrier and nothing is lost across a Rust write/JS read/Rust read cycle; (2) libsignal Alice's unused initial receiver chain is dropped when writing JS; (3) a Bob that has not yet received anything has no sending chain in JS and none in the import (libsignal then refuses to encrypt, as JS does); (4) JS closed receiver chains (no key) import with an all-zero chain key placeholder and export back as closed; messages beyond their skipped keys fail MAC in both; (5) timestamps JS never had (signed prekey age) are set to import time.

### Cutover plan (wave 6c)
1. Shadow decrypt (no behaviour change): in `ZaloE2EEManager`, for every incoming cipher JS stays authoritative; in parallel Rust loads the JS store snapshot taken just before the JS decrypt (cache the parsed store by JSON hash), decrypts, and only compares plaintext; never persists. Log shapes only (match / mismatch / Rust error class), no bodies, no keys (ADR-008). Exit criterion: a week of daily use with zero mismatches.
2. Switch decrypt, then encrypt, behind a flag (`OLAZ_E2EE_RUST`, UserDefaults `olaz.e2eeRust`): Rust becomes authoritative and persists `to_js_json()` into the SAME `zaloE2EEPCStoreV1` key, so JS can read it back any time. Move `initOrRestore`, `refillPreKeys`, bundle building, `processPreKeyBundle`, `encryptBatch`, `listSessions` onto the Rust store (the API of `ratchet_ops.rs` mirrors `ZaloE2EE.pc`).
3. Fallback: flipping the flag off makes JS restore from the last Rust-written JSON (tested: `rust_written_records_are_continued_by_js_and_read_back_by_rust`). Keep the JS runtime and `libsignal-protocol.js` loadable until two releases pass clean, then delete (this also retires a JavaScriptCore context and the `window` shim).
4. Keep the fixture generator (`tests/js/gen_fixtures.js`) and the node interop tests; they are the regression oracle if the patch is ever rebased.

### Wave 6c: what landed
- FFI: `olaz-ffi/src/signal.rs`. `signal_init_or_restore(saved_json) -> CoreSignal` (`""` generates), `CoreSignal.{restored, registration_id, bundle_payload_json, export_store_json, refill_pre_keys, decrypt_cipher, encrypt_cipher, process_prekey_bundle, has_session, list_sessions}`, and the free `signal_shadow_decrypt(store_json, sender_uid, device, cipher_b64)`. Mapping to `ZaloE2EE.pc.*`: initOrRestore/exportStore/refillPreKeys/decryptCipher/encryptCipher/hasSession/listSessions/processPreKeyBundle one to one; `encryptBatch` (per target, per value, a failing target is dropped) and the text / uint32 framing stay in Swift (`ZaloE2EEManager`). Errors are `CoreError.Parse` / `.Crypto` carrying only a class name (`SignalError::kind`, e.g. `protocol_invalidmessage`), never uids or keys. Work runs on the blocking pool (libsignal store futures are `?Send` and never suspend); calls are milliseconds, so no `MediaCancel`-style token.
- One deliberate deviation from JS: `initOrRestore` on a non-empty saved value that fails to parse is an error, not a silent new identity. The manager then logs `e2ee: rust init failed kind=...`, uses JS for that launch and does not overwrite the stored JSON.
- `ZaloE2EEManager(mode:logSink:)`; `E2EERustMode` is `.off` / `.shadow` / `.authoritative` (`ZaloE2EEShadow.swift`).
- Shadow (the default until U0b phase 2): before each JS decrypt attempt the manager takes the JS store JSON as of that moment (`ZaloE2EE.pc.exportStore`, cached until a JS operation mutates the store), starts a detached utility task that calls `signal_shadow_decrypt` (store loaded from the snapshot, never persisted, dropped), runs the JS decrypt, then a second detached task awaits Rust and compares: string format against the JS text, uint32 against the first 4 bytes. At most 8 shadow jobs in flight; more are counted as skipped. JS remains the only writer of `zaloE2EEPCStoreV1` (a test asserts the persisted value equals JS's own export and that no Rust store exists). Cost on the real path: one `exportStore` per mutation plus task creation.
- Log shapes: `e2ee-shadow: match type=<prekey|whisper>`, `e2ee-shadow: mismatch type=... reason=<plaintext_differs|js_failed_rust_ok|rust_error_<parse|crypto_<kind>|internal|other>>`, `e2ee-shadow: totals matches=.. mismatches=.. errors=.. skipped=.. bothFailed=..` (on `reset()`, and on demand). Both-failed attempts (the manager tries devices 2/0/1 in turn, wrong ones fail) are counted, not logged.
- Both-failed attempts, per message (2026-12-22): `e2ee: undecryptable stored=<no|locked|readable|unknown> failed=[<bucket> <dev>:<class> ...,...]`, one bracket entry per cipher no candidate device opened, classes from the live backend (JS: `duplicate`, `no_session`, `bad_mac`, ..., `other`; Rust: `CoreError` class). `stored=readable` with `duplicate` is a message the server sent again; `no` / `locked` is one the user cannot read here. An init session that fails gets the same `failed=[..]` on its own line.
- Reading the counters: `engine.e2eeShadowCounters` (`E2EEShadowStats.Snapshot`: matches, mismatches, errors = shadow plumbing failures, skipped, bothFailed), `engine.logE2EEShadowTotals()`, or grep `e2ee-shadow:` in `engine.log`. Exit criterion stays: a week of daily use with zero `mismatch` lines.
- Switch (until U0b phase 2, which turned the default round): `OLAZ_E2EE_RUST=1` or `defaults write app.olaz.mac olaz.e2eeRust -bool true` (read once per manager; `OLAZ_E2EE_RUST=0` forces shadow). `OLAZ_RUST_CORE=0` turns both modes off. Authoritative: decrypt, encrypt, bundle processing, prekey refill and `listSessions` run on `CoreSignal`; the JS runtime is not even loaded. Persistence keeps the JS path's timing: export at init, after each envelope / init-session batch when something decrypted (dirty flag), immediately after `encryptBatch` and after a prekey refill, all via `setPreferenceString(zaloE2EEPCStoreV1)`. Flip the flag off and JS restores from the Rust-written JSON (tests: Rust-authoritative conversation, then a JS-only manager continues it and a Rust manager continues after that).
- Tests: `olaz-ffi/src/signal_tests.rs` (13 fixture decrypts through the FFI and shadow entry, generate/exchange/export/reload, error classes), `Tests/OlazTests/RustE2EEModeTests.swift` (shadow counts + no writes + no plaintext in logs, switch with a JavaScriptCore peer and JS reading the store, switch-off restore, corrupt-store fallback, flag resolution, comparator).
- Not done: group/uint32 orchestration is unchanged Swift; no live traffic has been shadowed yet; deleting the JS runtime waits for the two clean releases of step 3.

### U0b phase 1 (2026-11-30): lifetime evidence and what the shadow does not cover
- Why: `engine.log` rotates (current + previous only), so a week of shadow lines does not survive; the flip needs cumulative counts.
- Lifetime record: in shadow mode every verdict also goes to `e2ee-shadow-lifetime.json` next to the account's `history.sqlite3` (`ZaloData/accounts/<account>/`), written atomically on each verdict (`E2EEShadowLifetime`, `E2EEShadowStats.attachLifetime` / `finish`). Buckets `peer.prekey`, `peer.whisper` (1-1 from another user), `own.prekey`, `own.whisper` (copies from this account's other devices), each with matches / mismatches / errors (shadow plumbing) / bothFailed / skipped; a `mismatchReasons` class histogram; UTC `since` / `last` / `lastMismatch`. Shapes only: no uid, key, cipher or plaintext (tested on the file). Decoding is tolerant (missing fields are zero); an unreadable file starts a fresh record. Authoritative mode writes nothing.
- Reading: `e2ee-shadow: lifetime matches=.. mismatches=.. errors=.. bothFailed=.. skipped=.. peer.prekey=m<matches>/x<mismatches>/e<errors> peer.whisper=.. own.prekey=.. own.whisper=.. reasons=<class:count,..|-> since=.. last=..` is logged when the account's store is first prepared (launch), every 20 verdicts, and on logout after a launch that shadowed something; `engine.e2eeShadowLifetime`; or the JSON file itself.
- Flip evidence (ticket U0b): matches > 0 in both `prekey` and `whisper` buckets, mismatches = 0, errors explained.
- What the shadow covers: every incoming 1-1 decrypt on the JS path (`decryptOnce`): message content, quote text / name / attach / owner global id, sticker uint32 fields, media `e2esession` keys and params, cmd 535 missed messages, cmd 543 / 516 incoming session init (prekey), own-device copies.
- Gaps, and how the authoritative-mode live check covers each:
  1. Outgoing encrypt (`encryptBatch` for text / quote / sticker / contact card / file / photo / video, the init-session ack in `encryptOne`, the resend path): ciphertexts are randomised, nothing to compare. Live check: send each kind to a peer with a phone and a second device; oracle = the recipients' delivery reports (`e2ee deliver` err=0, no err -1 / -7 resend requests) and the message readable on both devices; `e2ee send: encrypt ... out=[peer:..,own:..]` shows the own-device fan-out.
  2. Outgoing session setup (`processPreKeyBundle` from cmd 541, replacing a session after a registration id change). Live check: message a peer with no session, or after the peer signs in on a new device: `e2ee send: sessions ... processed=[peer:<dev>:new:ok]`, then delivery err=0.
  3. Local key lifecycle in Rust (`initOrRestore` generating a new identity, bundle JSON for cmd 540, `refillPreKeys` for cmd 549 / 542). Live check: after the flip, launch logs `e2ee: rust authoritative restored=true` and `e2ee: server bundle matched keyId=..` (same registration id as JS, no resubmit); a refill (rare) is checked by tests plus a later incoming session on a refilled prekey.
  4. Rust owning the store over time: the shadow loads a fresh JS snapshot per decrypt and throws it away, so Rust never carries its own sessions across messages or launches (skipped keys kept for days, closed sessions, consumed prekeys, its own `to_js_json` re-imported). Live check: a few days authoritative with quit / relaunch, sessions survive (no new prekey-type init after a restart, delivery err=0); flip the flag off once and JS restores from the Rust JSON (already tested).
  5. `listSessions` / `hasSession` answers (devices, registration ids) that drive bundle refetch and own-device fan-out. Live check: the same `e2ee send: sessions devices=[..] fetch=no` for a known peer before and after the flip.
  6. Skipped jobs (more than 8 in flight during a history burst) and both-failed attempts (a wrong device candidate) are counted, not compared; Rust's error class is not kept when both fail.
  7. Group / sender-key E2EE: implemented in neither path (U17, `scripts/check-e2ee-group-flag.py`); nothing to shadow.

### U0b phase 2 (2026-12-31): Rust by default, JS as the fallback
- Evidence: a week of shadow on the user's Mac (2026-12-20 to 2026-12-27) gave 250 matches, 0 mismatches and 0 errors, 2 of them prekey. Then Rust decided on that Mac from 2026-12-28: after 54 hours, 32 messages received and none locked, 26 of 26 sends delivered (text, quote, photo, file, sticker), the same server bundle in 16 of 16 checks. When this was written no peer had opened a new session and Olaz had not been relaunched on the store Rust wrote; tests cover both.
- Default: `.authoritative`. Back to JS with Rust in shadow: `defaults write app.olaz.mac olaz.e2eeRust -bool false` and a relaunch, or `OLAZ_E2EE_RUST=0`. JS reads the store Rust wrote. A Rust store that cannot load still falls back to JS for that launch.
- One load at a time: `prepare` is called at launch and by every envelope and send. Two loads at once could put the saved keys back over a session that had already moved on, or make two identities on a new account; later callers now wait for the first. A load that ends after `reset()` is dropped, and nothing is loaded before the account's store is open.
- Next: after two releases without a fault, delete the JS runtime (step 3; `feat/u0b-flip` has a first version).

### Risks
- A patched, vendored third-party crate (AGPL-3.0; the repo is GPL-3.0, compatible). The patch is 5 lines and negative-controlled, but a rebase onto a newer tag is impossible while Zalo stays on v3 (0.74+ removed it); v0.73.0 gets no upstream fixes. Mitigation: Zalo's protocol is frozen; the crate has no network or parsing of untrusted structure beyond protobuf messages.
- Behavioural differences not proven against live Zalo traffic: libsignal trims receiver chains at 5 (JS 10) and previous sessions at 40; max forward jump 25,000 (JS 2,000); unacknowledged pending-prekey sessions older than 30 days refuse to encrypt (JS never expires; import resets the clock); a missing one-time prekey id errors instead of JS's log-and-continue (both fail MAC anyway); JS `getSessionTs`/`onPreventPromoteSession` is not modelled (inert in Olaz). The shadow phase exists to catch these.
- Rust writing a record may drop skipped keys on chains beyond the 5th (JS would have kept them); acceptable (messages that old are not decryptable after fallback).
- Two writers of `zaloE2EEPCStoreV1` during shadow/fallback: shadow never writes; switching is one-way per launch; never run JS and Rust authoritative at once.
- Test coverage gaps: no real Zalo ciphertext (privacy rule: test keys only); no group E2EE (Zalo groups are not Signal here); uint32-format ciphers (`format: 'uint32'`) and `encryptBatch` multi-target orchestration are Swift/glue logic not ported yet.

### Build cost (measured 2026-11-23, M-series, release, `scripts/build-rust.sh`, both targets arm64 + x86_64)
Measured with a temporary FFI probe that linked `olaz-signal` into `olaz-ffi` (reverted; the committed `olaz-ffi` does not depend on it, so the shipped xcframework is unchanged by this wave):
- Builds for macOS arm64 and x86_64 (the script builds both and lipo-merges): yes, both compiled and linked.
- Build time: cold `./scripts/build-rust.sh` baseline 192 s; warm baseline (relink only) 59 s; with the Signal stack linked 283 s while the new crates compiled cold, so about +3.5 min on a cold cache (about +110 s per architecture) and an unmeasured, small increment once cached. New dependency crates: libsignal-protocol, libsignal-core, signal-crypto, libcrux-ml-kem, rayon, curve25519-dalek, x25519-dalek, prost (no `boring`, no C code, no `protoc`).
- Size: universal static lib 149,965,944 -> 182,053,112 bytes (+32 MB, +21%); xcframework 143 MB -> 174 MB. A static archive keeps every object, so that overstates the shipped cost: an isolated release binary of the whole Signal stack (generate, X3DH, encrypt, decrypt, JSON export), stripped, is 1.16 MB on arm64, so expect about +1 MB per architecture in the final app binary after dead-stripping. The `rayon` and `libcrux-ml-kem` (Kyber) code is dead weight for v3 and can be trimmed later by vendoring away the `kyber`/`rayon` parts if size matters.
- Debug `cargo build -p olaz-signal` from scratch: 33 s. `cargo test --workspace` adds about 1 s of test time (the node interop tests spawn one node process each).

## ADR-016: `olaz-core` actor, pure reducer, change stream, and session domain (U1b)

- **Context**: Waves 1–6 moved protocol primitives (crypto, wire parser, WS, SQLite, HTTP, media, E2EE) into Rust crates, but domain state and orchestration (`bootSession`, QR login flow, expiry, logout, and later chat/contacts/groups/polls) still live in `@MainActor ZaloEngine`. Moving domains one by one needs a deterministic, testable core architecture (plan decisions D1–D9) that shares the existing `CoreSession` with remaining Swift-owned feature calls and replays recorded Swift behavior cases verbatim.
- **Decision**:
  1. **Single tokio actor + pure reducer (`olaz-core`)**: One tokio actor (`actor.rs`) owns `CoreState` and processes `Input` (external `Command` + internal `Event`) from an unbounded `mpsc` channel on `olaz-ffi`'s shared multi-thread runtime (`runtime.rs`). All domain logic lives in pure functions `reduce(&mut CoreState, Input) -> (Vec<Effect>, DirtyKeys)` with no I/O, clock, or randomness inside `reduce`.
  2. **Pull-based `ChangeStream` (D2/D3)**: Dirty keys (`DirtyKey::Session` for U1b; high-frequency keys like messages/conversations coalesce in place in `O(dirty keys)` memory) advance a monotonic `version: u64`. Low-frequency `Session` lifecycle transitions are buffered in a bounded queue (cap 64, consecutive-duplicate coalescing) so fast loopback or local responses never drop intermediate `waiting_confirm` / `signing_in` / `ready` snapshots before Swift pulls. Swift runs a single `@MainActor` `while let batch = try await core.nextChanges()` loop. `apply_account_profile` is async end-to-end (returns the reduced `version: u64`; Swift awaits mirror application of that version), and `current_version()` lets host lifecycle gates wait for mirror drain without blocking the actor.
  3. **Ordered `CoreHost` worker vs concurrent network effects**: `EffectRunner` (`runner.rs`) runs `Effect::Host(...)` calls serially in emitted order on a dedicated single-consumer worker (preserving exact `host` ordering, e.g. `clear_session` then `reset_domains` before cleanup), while network effects (`RequestQr`, `WaitQrScan`, `WaitQrConfirm`, `CompleteLogin`, `CheckSessionStatus`, `SyncProfileMe`) run as generation-tagged spawned tasks aborted on cancellation/logout/expiry. The actor loop never awaits I/O or host callbacks inline.
  4. **Single `CoreSession` credential owner + typed errors**: `ZaloSessionClient.sharedCoreSession()` creates one `CoreSession::with_config(imei, computer_name, domains_json)` shared by `CoreEngine`, `CoreApi`, and `CoreHttp`. Keychain / local vault sealing (`0x4A` / legacy `0x49`) and `native-session.json` file I/O remain in Swift via `CoreHost` (`load_saved_session`, `persist_session`, `mark_expired`, `clear_session`); credential snapshot JSON crosses FFI only and is redacted in manual `Debug` impls. Session failure reasons stay typed (`FailReason::Text(String) | Core(CoreFailKind)`) until Swift renders `.core` through `RustCore.mapError(...).localizedDescription`, preserving locale-accurate Foundation descriptions.
  5. **Replay runner (`tests/cases.rs`)**: Plugs a `ScriptedTransport` directly into `olaz_net::SessionClient` (reusing the real request builders and `ParamCipher`/AES crypto) under `tokio::time::pause()`, so 60 s QR deadlines and multi-host failover execute faithfully in milliseconds.
- **Consequences**:
  - `phase`, `profile`, `signOutNotice`, and `selfConversationId` on `ZaloEngine` are now a pure mirror written exclusively from `CoreEngine.nextChanges()` (`ZaloEngine.swift` / `ZaloEngine+Core.swift`); SwiftUI views are untouched.
  - `OLAZ_RUST_CORE=0` no longer drives the session flow (old Swift `bootSession` / `startQRLoginFlow` deleted; U0a removes remaining Swift fallback code).
  - Release-build round-trip delivery (`applyAccountProfile` -> actor reduce -> `next_changes()` -> `@MainActor` mirror) measures min 33.4 us, p50 41.9 us, p95 78.5 us, max 730.8 us (n=100, arm64 macOS).

## ADR-017: Swift fallback removed
Status: accepted (2026-11-24), supersedes ADR-011 and ADR-012 (and the `OLAZ_RUST_CORE=0` opt-out in ADR-014)
Context: Waves 1–6a moved signing/crypto, wire batch parsing, `zpw_ws` WebSocket transport/cursors, SQLite core store, session/raw HTTP with failover, API service calls, and media/file downloads onto the Rust core (`OlazCore`), and U1a added the local `FakeZaloServer` + session recorder gate. Keeping the Swift fallback and the `OLAZ_RUST_CORE` / `olaz.rustCore` opt-out required maintaining two code paths, `URLSession` injection hooks, and duplicate parity tests.
Decision:
- Delete `RustCore.isEnabled`, `OLAZ_RUST_CORE`, `olaz.rustCore`, every `useRustCore` parameter/property, and the Swift fallback implementations for HTTP (`ZaloSessionClient(urlSession:)`), API (`ZaloAPIService`), WebSocket (`ZaloWebSocket`), SQLite core operations (`ZaloSQLiteStore`), wire batch walking (`ZaloWireParser`), media/file fetching (`MediaLoader` / `DownloadManager`), and session-mode E2EE flagging.
- Move Swift `URLProtocol`-stubbed tests onto `FakeZaloServer` (`ZaloDomains(isolated: true)`), switch `:memory:` SQLite tests sharing Rust `CoreStore` onto temp-dir DB files, and ensure every removed Swift parity test has matching golden vectors in the Rust workspace tests.
- Keep Swift code that still has live non-fallback callers: `ZaloCrypto` helpers (`ZaloSessionClient`, `ZaloAPIService+Cloud`, `EngineProbe`), `DoHResolver` / `PinnedHTTPSClient` / `HTTPResponseParser` (`ZaloRuntimeInstaller`), `ZaloSQLiteStore` verbatim schema DDL and unported migrations/cloud queries, `ZaloWireParser` single-message/encode helpers, and E2EE JS/shadow (`ZaloE2EEManager` / `ZaloE2EEShadow`, deferred to U0b).
Consequences: Rust is the sole implementation of the ported layers (3,626 Swift production lines and 1,354 Swift test lines removed; net −4,236 Swift lines across 30 files). `ZaloSessionClient` no longer takes a custom `URLSession`; HTTP tests exercise the real Rust `olaz-net` stack against local servers.

## ADR-018: Transport domain in `olaz-core` (U2)
Status: accepted (2026-11-25)
Context: After U1b, `ZaloEngine` still owned the WebSocket connection (`ZaloWebSocket`), its `@MainActor` event loop, the 4 s HTTP long-poll loop (`startLongPollLoop` / `drainChatPolling`), WS queue cursors, `pollState`, and all `cmd` / control / sync / E2EE / VoIP frame classification. Every WS frame — including protocol no-ops, control items, and cursor updates — hopped onto the `@MainActor` before dispatch.
Decision:
1. **Core ownership of transport**: `olaz-core` (`reduce/transport.rs`, `reduce/classify.rs`, `runner.rs`, `ws_driver.rs`) now owns WebSocket lifecycle (`StartWs` / `StopWs` via `WsDriver` over `olaz_ws::WsHandle`), the HTTP long-poll loop (`StartLpTimer` 4 s / `FetchPollBatch` / `StopLongPoll`, 10-batch cap per tick, auth-error `600`/`-102` session expiry), WS frame & control classification (`classify`), WS queue cursors, and `poll_state`. Diagnostic lines emit via `Effect::EngineLog` (`tracing`, shape-only, ADR-008). Swift's `ZaloWebSocket` facade and `ZaloEngine` pass-throughs (`ws_send_frame`, `ws_send_request`, `ws_wait_for_file_done`, `ws_record_file_done`, `ws_is_authed`, `ws_current_cursors`, `ws_seed_cursors`) delegate to the core-owned `WsDriver`.
2. **Host-call surface for Swift-owned handlers**: Until later units (U3–U10) move into `olaz-core`, the reducer routes domain work serially over `CoreHost` (`on_ws_started`, `on_long_poll_started`, `load_transport_state`, `persist_poll_state`, `persist_ws_cursors`, `apply_batch`, `apply_parsed_events` with `CoreWirePayload`, `mobile_sync`, `e2ee_signal`, `e2ee_deliver_reports`, `e2ee_connected`, `e2ee_disconnected`, `voip_control`, `show_typing`, `pin_topic`, `group_notice`, `mute`). Plain chat frames (`501`/`502`/`521`/`522`) are parsed in Rust and cross via `apply_parsed_events` with zero JSON re-encode; `classify_control_envelope` exposes the pure classifier for direct Swift unit tests so Swift carries zero duplicate control parsing.
3. **Reactive auth watch (`watch_authed`)**: Replaced Swift's 0.5 s `ZaloWebSocket` polling loop for WS authentication state with `olaz_ws::WsHandle::watch_authed()` (a `tokio::sync::watch` receiver). `LiveWsDriver` forwards transitions directly as `Input::WsAuthChanged`, driving `e2ee_connected` / `e2ee_disconnected` and pausing/resuming long-poll ticks with zero idle polling.
4. **`drain_chat_polling` command**: Added `Command::DrainChatPolling { max_batches, notify_incoming }` (`CoreEngine::drain_chat_polling`), returning the applied event count once the drain finishes. Calls arriving while `Phase::Ready` before `lp_running` starts are queued until long-poll initializes; concurrent drains serialize behind the active drain and settle on logout/expiry/stop.
5. **Deliberate behavior changes**:
   - **Serialized poll owner**: Bootstrap, periodic 4 s ticks, and first-login transfer drains now serialize through one poll owner in `olaz-core` (with `PollBatchApplied` acknowledgement before advancing to the next batch), eliminating the Swift race where concurrent `fetchChatFromPolling` calls could interleave with the same `pollState`.
   - **Frame applied before cursor persist**: `LiveWsDriver` (and `olaz-ffi/src/ws.rs`) uses `biased;` in its `tokio::select!` loop (and `ZaloWSEvent.cursorsChanged` stays ordered behind frame delivery) so an incoming WS frame is always applied before its updated queue cursors are persisted, replacing the old fair `select!` coin flip that could persist a cursor ahead of an unapplied frame.
Consequences:
- All 26 recorded transport cases (`cases/transport.jsonl`) and 20 session cases (`cases/session.jsonl`) replay 100% identically (`./scripts/gate-core.sh transport` and `session` 6/6 pass).
- Release-mode MainActor WS-frame benchmark (`swift test -c release`, Darwin `THREAD_BASIC_INFO` main-thread CPU & wall time, `N = 500` frames/run, median of 5 runs after warmup, `hostTrace = nil`, `feat/u2-transport` `e4d819d` vs pre-U2 `main` `b4385d4`):
  - `typed_chat_501` (`cmd=501` text): MainActor CPU `81.12 -> 72.43 µs/frame` (−10.7%); wall `798.00 -> 731.43 µs/frame` (−8.3%).
  - `control_mix_601` (`cmd=601` typing / self-typing / `file_done` / mute): MainActor CPU `83.03 -> 46.06 µs/frame` (−44.5%); wall `189.70 -> 130.78 µs/frame` (−31.1%).
  - `protocol_noop_cmd1` (`cmd=1` auth/noop): MainActor CPU `53.37 -> 0.20 µs/frame` (−99.6%, ~267x); wall `113.30 -> 29.76 µs/frame` (−73.7%).
## ADR-019: Conversations & conversation actions domain in `olaz-core` (U3)
Status: accepted (2026-11-25)
Context: After U2, `ZaloEngine` still owned the conversation list (`conversations`), sorting, unread counts, preview/mention rendering, labels, filters, stranger box (`conversationExtras`), action flags (`conversationActions`), hidden chats & PIN verification/unlock state (`conversationUI`), confirmation prompts (`conversationPrompt`), and all SQLite conversation/preference persistence on `@MainActor`. Every incoming WS message burst mutated, re-sorted, rebuilt flags/extras, and saved the full conversation list on `@MainActor`.
Decision:
1. **Core ownership of conversations & conversation actions**: `olaz-core` (`conversations/`, `reduce/conversations.rs`, `reduce/conversation_actions.rs`, `runner.rs`) and `olaz-api` (conversation action & hidden-chat endpoints) now own the conversation list, sorting, unread & preview updates, mention preview refresh, missing-name resolution, labels/filters/stranger box, pin/unpin/pin-board, archive/move, delete, mark read/unread, and hidden-chat PIN/hide/unhide/search/sync flows. `olaz-ffi` (`olaz-ffi/src/conversations.rs`) exports typed `CoreEngine` commands and coalesced `CoreChangesRecord` fields (`conversations`, `conversation_flags`, `conversation_extras`, `conversation_ui`, `conversation_prompt`); `ZaloEngine` mirrors them passively via `applyCoreChanges(_:)`.
2. **Serial SQLite store worker & flush-on-settle**: `SessionEffectRunner` runs conversation/preference SQLite writes off `@MainActor` on a dedicated serial store worker (sharing `CoreStore` via `ZaloSQLiteStore.coreStoreHandle`), and `CoreEngine::settle()` invokes `flush_store()` so recorder snapshots and tests observe deterministic DB state without race windows.
3. **Offline helper & `transportSettleTrace` hop guard**: `CoreOfflineConversations` supports synchronous/offline unit tests that invoke conversation helpers on unstarted `ZaloEngine` instances without spinning up a live actor. `ZaloEngine.transportSettleTrace` maintains an `OSAllocatedUnfairLock<Bool>` flag (`hasTransportSettleTrace`) guarding all 4 `MainActor.run { engine.transportSettleTrace?() }` hops in `ZaloEngineCoreHost`, making the recorder trace hook zero-cost when unset.
4. **Deliberate behavior changes & preserved Swift parity quirks**:
   - **Off-MainActor list updates**: Conversation list mutations, sorting, flag/extras rebuilding, and serial SQLite persistence now run off `@MainActor` in `olaz-core` and deliver coalesced snapshots via `CoreChangesRecord`, eliminating per-message `@MainActor` list/sort/DB work during bursts.
   - **Deterministic `.sortedKeys` JSON serialization**: Local and server conversation label JSON serialization (`ZaloEngine+Conversations.swift`, `ZaloAPIService.swift`) now serializes via Rust `serde_json` / `BTreeMap`, matching Swift's `.sortedKeys` deterministic key order.
   - **Preserved Swift parity quirk — batch recall/delete preview (`recall_preview_via_batch` / `delete_preview_via_batch`)**: Pre-U3 Swift `applyParsedEvents` snapshotted `updatedSummaries` before calling `applyRemoteRecall` and wrote it back afterward, leaving the pre-recall preview text intact on batch recalls/deletes. Preserved verbatim (`applyRemoteRecall(..., updateConversationPreview: false)` inside `applyParsedEventsCollectingDelta`) for 100% oracle parity; flagged here as an explicit candidate for a future fix once parity gates are updated.
   - **Preserved Swift parity quirk — `confirmDeleteConversation` preference persistence**: `confirmDeleteConversation` clears in-memory `pinnedIds` / `archivedIds` / `unreadMarks` and deletes the conversation row from SQLite without re-persisting those preference arrays to SQLite, matching the recorded Swift behavior verbatim.
   - **Preserved Swift parity quirk — preview mention rendering**: `updateConversationOnMessage` rewrites `@mentions` in previews while `applyParsedEvents` uses `messagePreviewLabel`; both paths are preserved verbatim per path as recorded.
Consequences:
- All four core gates pass 6/6 (`./scripts/gate-core.sh` for `conversations` 14/14, `conversation_actions` 19/19, `transport` 26/26, `session` 20/20, including all slow cases with `OLAZ_SLOW_CASES=1`).
- Swift mirror cutover removed 930 lines and added 728 lines (net −202 lines across `ZaloEngine*` in `4f21cf0`).
- Release-mode MainActor benchmark (`swift test -c release`, Darwin `THREAD_BASIC_INFO` main-thread CPU & wall time, median of 5 runs after 1 warmup, `hostTrace = nil`, `transportSettleTrace = nil`, `feat/u3-conversations` `1bd793d` vs pre-U3 `origin/main` `4e7997a`):
  - `burst_200_msgs` (200 seeded conversations in SQLite + 200 incoming WS `cmd=501` messages across 40 conversations): MainActor CPU `205.81 -> 19.80 ms` (`1029.03 -> 99.00 µs/msg`, −90.4%, ~10.4x); wall `327.40 -> 93.77 ms` (`1637.01 -> 468.86 µs/msg`, −71.4%, ~3.5x).
  - `typed_chat_501` (`N = 500`, 20 seeded conversations): MainActor CPU `104.21 -> 55.18 ms` (`208.42 -> 110.36 µs/frame`, −47.1%); wall `523.92 -> 594.74 ms` (`1047.85 -> 1189.47 µs/frame`, +13.5%, within loopback/SQLite variance; initial run `579.98 -> 488.04 ms`, −15.9%).
  - `control_mix_601` (`N = 500`, typing / self-typing / `file_done` / mute): MainActor CPU `55.72 -> 51.97 ms` (`111.45 -> 103.94 µs/frame`, −6.7%); wall `272.37 -> 273.75 ms` (`544.74 -> 547.51 µs/frame`, +0.5%).
  - `protocol_noop_cmd1` (`N = 500`, `cmd=1` auth/noop): MainActor CPU `0.13 -> 0.13 ms` (`0.25 -> 0.27 µs/frame`, flat); wall `43.03 -> 34.96 ms` (`86.06 -> 69.92 µs/frame`, −18.8%).

### Addendum (2026-11-25): User-approved bug fixes via `known-diffs.jsonl`

The user approved fixing three pre-port Swift bugs previously preserved verbatim during U3 parity cutover (`user-decisions/index.md`, items 2 & 3). Historical `cases/*.jsonl` recordings remain untouched; the exact port outputs are recorded in `rust/crates/olaz-core/cases/known-diffs.jsonl` and enforced by both the Rust replay runner (`tests/cases.rs`) and the Swift recorder freshness tests (`CaseFile.swift`) under the exact-`actual` + stale-entry-fails rule:

1. **Batch recall preview (`conversations` / `recall_preview_via_batch`)**: Pass 2 `Undo` events in `applyParsedEventsCollectingDelta` (Swift, which still owns the message layer until U4) and `RecordingHost::apply_events_pass1` (Rust test host) now emit `ConvPreviewOverride` entries in `BatchApplyDelta.preview_overrides` whenever the recalled message is the latest message of the conversation. `ConversationsState::apply_batch_delta` applies overrides after Pass 1 updates (guarded by `existing_date <= target_date_ms + 1_000`) and persists via `StoreOp::SetConversationPreview`, updating both memory and SQLite previews to `"Tin nhắn đã được thu hồi"`. Standalone `applyRemoteRecall` also routes through `commitBatchDeltaToCore` so live and offline paths stay identical.
2. **Batch delete preview (`conversations` / `delete_preview_via_batch`)**: Pass 2 `Delete` events (and standalone `applyRemoteDelete`) now recompute the conversation preview from the newest remaining message across in-memory `messages[convId]` and SQLite `messages(convId, limit: 1)`, emitting `ConvPreviewOverride` and persisting via `StoreOp::SetConversationPreview` (bypassing `save_conversations`'s monotonic `preview_ts` guard so rolling back to an older message or clearing persists across restarts). When no message remains, `preview` is set to `None` / `nil` (persisted as `preview_text = ""`, `preview_ts = 0`, `preview_from_me = false`), which round-trips back to `None` on load and lets `ConversationListRows` fall back to the empty-chat subtitle.
3. **Delete conversation preference persistence (`conversation_actions` / `delete`)**: `Input::DeleteApiDone` in `olaz-core/src/reduce/conversations.rs` now emits `StoreOp::SetPreferenceStrings` for `pinnedIds`, `archivedIds`, and `unreadMarks` whenever the deleted conversation was removed from those sets, preventing deleted pinned conversations from reappearing in `pinnedIds` on restart and consuming pin-limit slots. Swift's `confirmDeleteConversation` already delegates unconditionally to `olaz-core` after U3, so no Swift production change was needed for this fix.

## ADR-020: Messages & Launch Bootstrap Domain Ownership in `olaz-core` (U4)

Date: 2026-11-25
Status: Accepted (U4 complete)

Context:
After U3 (`olaz-core` owning session, transport, conversations, and conversation actions), Swift still owned `messages`, `hasMoreHistory`, `historyTicks`, `historyFreshness`, `openConversation` / `loadOlderMessages`, `performBootstrapSync` (steps 1–8), and `applyBatchResponse` / `applyParsedEvents` Pass 1 & Pass 2 message ingestion, returning a `BatchApplyDeltaRecord` (`ConvMessageDeltaRecord` + `ConvPreviewOverrideRecord`) back across FFI on every WS/HTTP batch. Unit 4 extracts the message windows, history pagination, batch ingestion, and full launch bootstrap into `olaz-core` while preserving sub-millisecond synchronous first-frame chat rendering and bridging not-yet-ported Swift domains (U5 send/composer, U6 reactions/recalls/deletes, U7 auto-delete, U9 contacts UI, U10 group create, U11 pins, U13 cloud, U15 transfer, search).

Decision:
1. **Core ownership of message windows, history pagination, batch ingestion, and launch bootstrap**:
   - `olaz-core` (`messages.rs`, `reduce/messages.rs`, `reduce/bootstrap.rs`, `runner.rs`) now owns `windows: HashMap<String, Vec<ChatMessage>>`, `has_more_history`, `history_ticks`, `history_freshness`, `history_full_refresh_due`, open/close conversation, older-page cursor resolution & pagination, sender-profile resolution, WS/LP/direct batch Pass 1 & Pass 2 ingestion, and the 8-step launch bootstrap (`aliases`, `pins`/`archived`/`mutes`, labels, hidden chats, contacts sync, `drain_chat_polling`, `preload` + 25-thread chunks, self-cloud & 6-wide group history, missing-name resolution, daily `historyFullRefreshAt` gate, and `refresh_cloud`).
   - Incremental window updates cross UniFFI (`rust/crates/olaz-ffi/src/messages.rs`) as `WindowDeltaRecord` (`Reset`, `Append`, `Patch { upserts, removed_ids }`), coalesced monotonically inside `MessagesState::record_window_op` (`Reset` dominates; consecutive `Append`s concatenate; `Patch` + `Append` merge cleanly; tail `client_id -> server_id` upgrades emit `Patch`). `ZaloEngine.applyCoreChanges(_:)` (`Sources/Olaz/ZaloRuntime/ZaloEngine+Core.swift:1278-1369`) applies `messagesResetAll`, `windowDeltas`, `messageMeta`, and `contacts` passively off the `ChangeStream`.
   - Single `Arc<ZaloApi>` sharing: `CoreEngine::shared_api()` (`rust/crates/olaz-ffi/src/core.rs:2111`) exposes the runner's `ZaloApi` so `ZaloSessionClient.attachCoreApi(_:)` (`Sources/Olaz/ZaloRuntime/Protocol/ZaloSessionClient.swift:109`) shares a single monotonic `client_id` counter across Rust core and remaining Swift feature calls.
   - Single-owner bootstrap (no double-bootstrap): `ZaloEngine.startBootstrapRefresh` and the legacy Swift `performBootstrapSync` / `fetchAndMergeHistory` / `resolveMissingSenderProfiles` bodies are deleted (`Sources/Olaz/ZaloRuntime/ZaloEngine.swift:603`, `Sources/Olaz/ZaloRuntime/ZaloEngine+Chat.swift:8-60`). On boot, `ZaloEngineCoreHost.onBootstrapStarted()` (`Sources/Olaz/ZaloRuntime/ZaloEngine+Core.swift:259-275`) only checks `traceHost("start_bootstrap")`, seeds pre-boot caches into core when allowed, drains the mirror, marks boot complete, and returns `allowBootstrap` so `HostJob::StartBootstrap` in `olaz-core` is the sole dispatcher of `Command::Bootstrap`.

2. **First-frame synchronous WAL read on `openConversation`**:
   - Calling an async actor before populating `ZaloEngine.messages[id]` would introduce an empty-chat flash on the first SwiftUI display-link frame. `ZaloEngine.openConversation(_:)` (`Sources/Olaz/ZaloRuntime/ZaloEngine+Chat.swift:20-28`) retains the `< 0.5 ms` synchronous read-only WAL snapshot (`sqliteStore?.readDecodedMessagesNow(convId: id, limit: 50)`), populates `messages[id]` immediately for the first rendered frame, and passes `preloadedRecords` into `core.openConversationAndWait(id:preloaded:)` (`Sources/Olaz/ZaloRuntime/ZaloEngine+Chat.swift:36`). Core seeds its window from `preloaded` without a redundant SQLite read, fetches recent server history (unless `history_freshness[id] == UpToDate`), resolves missing sender profiles, refreshes board pins, and triggers `mark_read`.

3. **Contacts partial ownership (until U9)**:
   - Launch bootstrap step 2 executes the full contacts sync (`friends`, `groups`, `group_details`, `friend_global_ids`, friend recommendations/sent requests, Vietnamese sort keys/sections, and SQLite preference persistence for `contactsFriends`, `contactsGroups`, `groupDetails`, `friendGlobalIds`, `receivedFriendRequests`, `sentFriendRequests`) inside `olaz-core` (`ContactsState` in `messages.rs`, mirrored via `CoreChangesRecord.contacts` -> `applyContactsMirror(_:)` at `Sources/Olaz/ZaloRuntime/ZaloEngine+Core.swift:1477`).
   - Interactive contact mutations (accept/reject/send/cancel friend requests, manual contact tab refresh, alias edits, block/unfriend) remain in `ZaloEngine+Contacts.swift` until U9 and push state back into core via `pushCoreContactsIfRunning()` -> `core.seedContacts(contacts:)` (`Sources/Olaz/ZaloRuntime/ZaloEngine+Core.swift:1463-1466`) and `pushCoreIdentitiesIfRunning()`.

4. **Retired U3 FFI batch-delta scaffolding & standalone preview-override flush fix**:
   - Retired from `olaz-ffi` (`rust/crates/olaz-ffi/src/conversations.rs`, `rust/crates/olaz-ffi/src/core.rs`) and `ZaloEngine`: `BatchApplyDeltaRecord`, `ConvMessageDeltaRecord`, `CoreHost::apply_batch`, `CoreHost::apply_parsed_events`, `CoreEngine::apply_batch_delta`, `CoreOfflineConversations::apply_batch_delta`, `ZaloEngine.applyBatchResponseCollectingDelta`, `ZaloEngine.applyParsedEventsCollectingDelta`, and `ZaloEngine.commitBatchDeltaToCore`. Batch conversation updates (`BatchApplyDelta` / `ConvMessageDelta`) are now computed and applied purely inside `olaz-core` (`reduce/messages.rs` -> `conversations::apply_batch_delta`).
   - Kept `ConvPreviewOverrideRecord` + `CoreEngine::apply_preview_override` (`rust/crates/olaz-ffi/src/core.rs:1504-1522`) and `CoreOfflineConversations::apply_preview_override` (`core.rs:876-886`) solely for U6's still-Swift `applyRemoteRecall` (`Sources/Olaz/ZaloRuntime/ZaloEngine.swift:1623`) and `applyRemoteDelete` (`ZaloEngine.swift:1734`) host callbacks via `commitPreviewOverrideToCore(_:)` (`Sources/Olaz/ZaloRuntime/ZaloEngine+Core.swift:1680`).
   - **Preview-override flush fix**: When `applyRemoteRecall` / `applyRemoteDelete` runs inside a `HostJob` during `CoreEngine::flush_all()`, calling `core.flush_all()` re-entrantly from the host callback deadlocks `runner.flush_host()`. Conversely, returning from `apply_preview_override` after `handle.request_unit(...)` without setting `persist_conversations: true` and awaiting `runner.flush_store().await` left `StoreOp::SetConversationPreview` queued behind `CoreEngine::flush_all()`'s store barrier. Setting `persist_conversations: true` and awaiting `runner.flush_store().await` directly inside `CoreEngine::apply_preview_override` guarantees SQLite `conversations` preview rollback/recall state is durable before the host callback returns, without touching `flush_host()`.

5. **Temporary write-through & seed helpers (retired as U5–U15 land)**:
   - `CoreEngine.writeThroughUpsertMessage(msg:replacingClientId:)` — called from:
     - `Sources/Olaz/ZaloRuntime/ZaloEngine.swift:1096` (`mergeMessageIntoMemory`, non-core callers)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine.swift:1510` (`applyRemoteReaction` — retires in U6)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine.swift:1589` (`applyRemoteRecall` — retires in U6)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+Chat.swift:250` (`sendSticker` optimistic row — retires in U5)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+Chat.swift:570` (`setLocalSendStatus` — retires in U5)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+Chat.swift:592` (`upgradeLocalSentMessage` — retires in U5)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+MessageActions.swift:399,412` (`resolveServerAndClientIds` clientId->serverId upgrade — retires in U6)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+MessageActions.swift:589` (`performReact` optimistic toggle — retires in U6)
   - `CoreEngine.writeThroughReplaceWindow(convId:messages:)` — called from:
     - `Sources/Olaz/ZaloRuntime/ZaloEngine.swift:1011` (`mergeMessagesIntoMemory` bulk merge)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+Core.swift:941` (`ensureCoreEngine` initial pre-boot window seed)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+Core.swift:1400` (`syncDirectMessageChangesToCore` `messages.didSet` observer for direct Swift/test window assignments)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+Transfer.swift:1216` (phone-sync bulk history import — retires in U15)
   - `CoreEngine.writeThroughRemoveMessages(convId:ids:)` — called from: (removed 2026-12-23, nothing called it any more)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine.swift:1667` (`applyRemoteDelete` — retires in U6)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+AutoDelete.swift:55` (TTL expiry sweep — retires in U7)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+Composer.swift:367` (`retryFailedMessage` — retires in U5)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+Chat.swift:124,237` (`sendText` / `sendSticker` failed optimistic cleanup — retires in U5)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+MessageActions.swift:523` (`deleteMessagesForMe` — retires in U6)
   - `CoreEngine.writeThroughRemoveWindow(convId:)` — called from:
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+Core.swift:1397` (`syncDirectMessageChangesToCore` when `messages[convId] = nil`)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+ConversationActions.swift:376` (`confirmDeleteConversation` local window cleanup)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+GroupCreate.swift:485` (`leaveGroup` — retires in U10)
   - `CoreEngine.writeThroughSetHasMore(convId:hasMore:)` — called from:
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+Core.swift:946` (`ensureCoreEngine` pre-boot `hasMoreHistory` seed)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+Search.swift:137` (`jumpToMessage` older-window load)
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+Transfer.swift:1218,1222` (phone-sync import — retires in U15)
   - `CoreEngine.refreshReactionNames(convId:)` — called from:
     - `Sources/Olaz/ZaloRuntime/ZaloEngine.swift:1245` (`refreshReactionNames(in:)`, invoked from `ZaloEngine+Contacts.swift:211` and `ZaloEngine+Chat.swift:417` — retires in U6/U9)
   - `CoreEngine.seedContacts(contacts:)` & `CoreEngine.seedHistoryFreshness(entries:)` — called from:
     - `Sources/Olaz/ZaloRuntime/ZaloEngine+Core.swift:1465` (`pushCoreContactsIfRunning`) and `Sources/Olaz/ZaloRuntime/ZaloEngine+Core.swift:1474` (`pushCoreHistoryFreshnessIfRunning`).

Consequences:
- All 6 core gates pass 6/6 (`./scripts/gate-core.sh` for `messages` 15/15, `bootstrap` 10/10, `session` 20/20, `transport` 26/26, `conversations` 14/14, `conversation_actions` 19/19 — 104/104 golden cases incl. slow cases with `OLAZ_SLOW_CASES=1`).
- Retiring the U3 FFI delta types and legacy Swift bootstrap/history bodies removed 1,376 lines and added 168 lines in commit `872a81f` (net −1,208 lines across `Sources/Olaz`, `Sources/OlazCore`, and `olaz-ffi`).

## ADR-021: Send & typing domain in `olaz-core` (U5)
Status: accepted (2026-11-25)
Context: After U4 moved messages and bootstrap into `olaz-core`, `ZaloEngine` still owned text/mention/quote/reply send orchestration (`sendMessage`, optimistic local insertion, `textProperties` / mentions / quote payload building, auto-delete TTL stamping, E2EE delegation, read-receipt dedup & server ack, and incoming/outgoing typing indicators with expiry and throttle timers) on `@MainActor`. Moving send & typing into `olaz-core` also must not regress `@MainActor` send-to-row-visible latency.
Decision:
1. **Core ownership of send & typing (`olaz-core` + `olaz-api`)**: `olaz-core` (`send.rs`, `reduce/send.rs`, `typing.rs`, `runner.rs`) and `olaz-api` (`send_text`, `send_typing_event`, `mark_read`, `text_properties` builder) now own optimistic local message creation, mention/quote/TTL payload assembly, send-error rollback/retry handling, read-receipt deduplication (`mark_read`), incoming typing indicator state with 8 s auto-expiry timers, and outgoing typing throttle (5 s) / send-typing preference state. `olaz-ffi` (`olaz-ffi/src/core.rs`, `olaz-ffi/src/send.rs`) exports typed `CoreEngine` commands (`send_text`, `mark_read`, `set_e2ee_threads`, `set_auto_delete_ttl`, `handle_typing`, `notify_typing`, `reset_outgoing_typing`, `set_send_typing_enabled`) and coalesced `CoreChangesRecord` fields (`typing_indicators`, `send_typing_enabled`).
2. **Synchronous `@MainActor` optimistic mirror**: To keep tap-to-row-visible latency as low as (or better than) pre-U5 Swift without waiting for an actor round-trip before SwiftUI sees the optimistic row, `ZaloEngine.sendMessage` synchronously allocates the client ID from the shared counter and inserts the optimistic `ChatMessage` (plus conversation preview bump) into the `@MainActor` mirror immediately, then dispatches `core.sendText(...)` with that pre-allocated `clientId`. When `olaz-core` finishes reducing and emits the matching window update / send completion, the mirror reconciles seamlessly on the same `clientId`.
3. **Shared client-id counter**: `CoreSession` exposes a process-wide monotonic `next_client_id()` counter (also seedable for deterministic replay tests) shared between Rust (`olaz-core` / `olaz-api`) and Swift (`ZaloEngine`), ensuring the synchronous optimistic mirror, `olaz-core` send reducer, E2EE send bridge, and media/reaction paths never collide on `clientId` and match recorded client IDs verbatim.
4. **`isE2EEConversationSync`**: E2EE thread membership is mirrored synchronously via `ZaloEngine.isE2EEConversationSync(_:)` (and synced into `olaz-core` via `Command::SetE2eeThreads`) so `sendMessage` can classify plain vs. Signal E2EE threads synchronously on `@MainActor` without awaiting an async hop to `ZaloE2EEManager`, while Signal encryption itself remains in Swift until E2EE cutover (`HostCall::SendE2eeText`).
5. **`show_typing` stays a host call**: Transport's `classify` / `reduce_transport` continues routing incoming typing control frames (`cmd=601` / `act=typing`) through `HostCall::ShowTyping` (which Swift forwards to `core.handleTyping(...)` and recorder hooks trace verbatim), preserving 100% `transport.jsonl` oracle parity without altering U2 host traces.
Consequences:
- All 7 core gates pass 6/6 (`./scripts/gate-core.sh` for `send` 12/12 + `session` 20/20 + `transport` 26/26 + `conversations` 14/14 + `conversation_actions` 19/19 + `messages` 28/28 + `bootstrap` 15/15 = 134/134 golden cases, plus `send_scenarios` paused-time timer tests and full `swift test`).
- Interleaved apples-to-apples release benchmark (`swift test -c release --filter SendLatencyBenchTests`, `n=200`, warmup `10`, 5 interleaved pairs alternating baseline `main` `e8f5c14` and U5 `2a45f19` on the same host load):
  - Pair 1: `main` p50=0.136 ms / p95=0.181 ms | U5 p50=0.108 ms / p95=0.156 ms
  - Pair 2: `main` p50=0.139 ms / p95=0.194 ms | U5 p50=0.111 ms / p95=0.191 ms
  - Pair 3: `main` p50=0.144 ms / p95=0.196 ms | U5 p50=0.125 ms / p95=0.186 ms
  - Pair 4: `main` p50=0.161 ms / p95=0.235 ms | U5 p50=0.116 ms / p95=0.145 ms
  - Pair 5: `main` p50=0.142 ms / p95=0.200 ms | U5 p50=0.106 ms / p95=0.161 ms
  - **Median of 5**: `main` p50=**0.142 ms**, p95=**0.196 ms** -> U5 p50=**0.111 ms** (−21.8%), p95=**0.161 ms** (−17.9%). U5 beats baseline on every pair.
## ADR-022: Message actions & auto-delete domain in `olaz-core` (U6)
Status: accepted (2026-11-26)
Context: After U5 moved send & typing into `olaz-core`, `ZaloEngine` still owned message reactions (local toggle, server sync, remote dedup `seenReactionEventIds`, reaction name refresh), recall (`recallMessage` + `applyRemoteRecall`), delete-for-me (`deleteForMe`, 6 s undo timer, multi-select `deleteSelectedMessages`, `applyRemoteDelete`), message selection mode (`selectionMode`, `selectedMessageIds`), and per-conversation auto-delete TTL & expiry sweeps (`setAutoDelete`, `sweepExpiredMessages`, `autoDeleteByConv`). Moving these flows off `@MainActor` also required proving that optimistic MainActor updates cannot be reverted by older in-flight core deltas and that live remote reaction bursts do not stall.
Decision:
1. **Core ownership of message actions & auto-delete (`olaz-core` + `olaz-api`)**: `olaz-core` (`actions.rs`, `reduce/mod.rs`, `reduce/messages.rs`, `reduce/conversations.rs`, `runner.rs`) and `olaz-api` (`autodelete.rs` plus reaction/recall/delete endpoints) now own `ActionsState` (pending reactions, seen-reaction dedup keys persisted to SQLite preferences, 6 s delete-undo timer, selection state, per-conversation auto-delete TTL & 30 s expiry sweep timer), single-writer remote reaction/recall/delete handling across both Pass 2 batch ingestion and direct commands, and server-error rollback/reconciliation. `olaz-ffi` (`olaz-ffi/src/core.rs`) exports typed `CoreEngine` commands (`react_message`, `recall_message`, `delete_messages_for_me`, `undo_delete`, `commit_pending_delete`, `apply_remote_reaction`, `apply_remote_recall`, `apply_remote_delete`, `record_seen_reaction_keys`, `seed_seen_reaction_keys`, `set_auto_delete`, `sweep_expired_messages`, and selection commands) and coalesced `CoreChangesRecord` fields (`delete_undo`, `selection_mode`, `selected_message_ids`, `auto_delete_by_conv`).
2. **Version-fenced optimistic `@MainActor` overlays**: To preserve instant tap-to-visible responsiveness without waiting for an actor hop, `ZaloEngine` records short-lived optimistic overlays on `@MainActor` (`optimisticMessageOverlays`) for `performReact`, `deleteForMe`, and `undoDelete`, each fenced to the target core version returned by the dispatched command (with pending fence tasks drained by `settleForRecording()`). `ZaloEngine.applyCoreChanges(_:)` reapplies any overlay whose `targetVersion > max(batch.version, appliedMirrorVersion)` and prunes overlays once the core delta at or beyond `targetVersion` arrives. This guarantees an older in-flight `CoreChangesRecord` delta can never revert a newer optimistic change, error rollbacks reconcile authoritatively, and zero overlays leak (`CoreMessageActionsMirrorTests`, 4/4 tests).
3. **Zero-stall live burst path & `hasU4HostTrace` guard**: Pass 2 remote reactions/recalls/deletes in `applyParsedEvents` reduce natively inside `olaz-core` without per-event Swift round-trips, and `hasU4HostTrace` (lock-guarded boolean on `ZaloEngine`) elides `MainActor.run` trace hops whenever no recorder trace hook is attached. Direct `applyRemoteReaction` / `applyRemoteRecall` / `applyRemoteDelete` calls settle cleanly without stalling bursts of 200 live events.
4. **Explicit match & persistence policies**:
   - `RemoteDeleteMatchPolicy::IdAndClientId`: remote deletes match both server `msg_id` and `client_id` consistently across in-memory windows and SQLite.
   - `Command::RecordSeenReactionKeys { keys, persist }`: synchronizes persisted reaction-dedup keys between SQLite preferences and `olaz-core` across restarts (`ReactionFixTests/persistedReactionDedupPollStateAndWSCursorsSurviveRestart`).
   - `CoreHost::apply_remote_recall` / `apply_remote_delete` thread the `persist_conversations` parameter added in PR #12.
5. **Preserved Swift parity quirk — `remote_recall_not_last_and_store_only`**: Kept verbatim in `olaz-core` for 100% `message_actions.jsonl` (29/29) oracle parity (including PR #12's `persist_conversations` wiring).
Consequences:
- All 8 ported domains pass `./scripts/gate-core.sh all` (7/7 checks, 153/153 golden cases: `message_actions` 29/29, `send` 20/20, `messages` 15/15, `bootstrap` 10/10, `conversations` 14/14, `conversation_actions` 19/19, `transport` 26/26, `session` 20/20; plus `actions_scenarios` 5/5 paused-time timer tests, `CoreMessageActionsMirrorTests` 4/4, and full `swift test`).
- Interleaved apples-to-apples release benchmark (`swift test -c release --filter MessageActionLatencyBenchTests`, warmup `10`, `n=200`, `burst=200`, 5 interleaved pairs alternating `origin/main` `6c8b6a9` and `feat/u6-port` `07ba774` on the same host):
  - Pair 1: `main` react p50/p95=0.177/0.206 ms, delete=0.069/0.081 ms, burst-direct=99.42 ms, burst-batch=248.96 ms | U6 react=0.079/0.104 ms, delete=0.018/0.023 ms, burst-direct=74.55 ms, burst-batch=66.86 ms
  - Pair 2: `main` react p50/p95=0.178/0.215 ms, delete=0.070/0.080 ms, burst-direct=101.33 ms, burst-batch=250.22 ms | U6 react=0.079/0.104 ms, delete=0.016/0.023 ms, burst-direct=75.52 ms, burst-batch=64.28 ms
  - Pair 3: `main` react p50/p95=0.181/0.206 ms, delete=0.070/0.080 ms, burst-direct=97.70 ms, burst-batch=247.99 ms | U6 react=0.079/0.112 ms, delete=0.018/0.024 ms, burst-direct=81.20 ms, burst-batch=63.93 ms
  - Pair 4: `main` react p50/p95=0.177/0.207 ms, delete=0.070/0.082 ms, burst-direct=99.38 ms, burst-batch=251.40 ms | U6 react=0.079/0.096 ms, delete=0.018/0.024 ms, burst-direct=75.28 ms, burst-batch=65.46 ms
  - Pair 5: `main` react p50/p95=0.181/0.204 ms, delete=0.070/0.081 ms, burst-direct=96.77 ms, burst-batch=251.50 ms | U6 react=0.079/0.109 ms, delete=0.018/0.025 ms, burst-direct=74.82 ms, burst-batch=63.41 ms
  - **Median of 5**:
    - `react-to-visible` MainActor (`n=200`): `main` p50=**0.178 ms**, p95=**0.206 ms** -> U6 p50=**0.079 ms** (−55.6%, 2.25x), p95=**0.104 ms** (−49.5%, 1.98x).
    - `delete-to-hidden` MainActor (`n=200`): `main` p50=**0.070 ms**, p95=**0.081 ms** -> U6 p50=**0.018 ms** (−74.3%, 3.89x), p95=**0.024 ms** (−70.4%, 3.38x).
    - `remote-react-burst-direct` (`n=200`): `main` **99.38 ms** (`0.497 ms/ev`) -> U6 **75.28 ms** (`0.376 ms/ev`, −24.3%, 1.32x).
    - `remote-react-burst-batch` (`n=200`): `main` **250.22 ms** (`1.251 ms/ev`) -> U6 **64.28 ms** (`0.321 ms/ev`, −74.3%, 3.89x).
    - U6 beats baseline on every metric on all 5 pairs.

## ADR-023: Forward domain in `olaz-core` and contact-card endpoint in `olaz-api` (U8)
Status: accepted (2026-11-26)
Context: After U5 moved text/E2EE send orchestration into `olaz-core`, message forwarding (`requestForward`, `forwardSelection`, `forward`, `forwardAll`, and `sendContactCardAPI`) still lived in Swift (`ZaloEngine+MessageActions.swift`, `ZaloEngine+Selection.swift`, `ZaloAPIService.swift`). Multi-message selection state (`messageSelection`, `beginSelection`, `toggleSelection`, `endSelection`) belongs to U6 and is actively being ported on a parallel branch; media resolution and media/file upload remain Swift-owned until U15/U13.
Decision:
1. **Contact-card send endpoint in `olaz-api` (`messaging.rs`)**: Added `SendContactCardParams`, `build_send_contact_card_request`, and `ZaloApi::send_contact_card`, exposed to Swift via `CoreApi::send_contact_card` (`ZaloSessionClient.sendContactCardAPI` now delegates to Rust and is shared with the composer).
2. **Core ownership of forward state machine (`olaz-core` `forward.rs`, `reduce/forward.rs`)**: `olaz-core` owns `ForwardRequest`, `ForwardState`, guard checks (`requestForward` blocked-card vs hidden no-op; `forwardSelection` blocked-card when any message cannot be forwarded), serial multi-message (`forwardAll`) and multi-target (`forward`) orchestration across all message kinds (text, link fallback chain `url -> text -> title`, contact card API + local message merge + SQLite persist + conversation preview bump, photo local -> CDN download -> temp file cleanup fallback, file resolve -> send, other kinds text fallback), and request clearing on `LogOut`, session expiry, conversation switch/close, or explicit `ClearForwardRequest`.
3. **Selection remains Swift-owned until U6**: No `BeginSelection`/`ToggleSelection`/`EndSelection` commands or `DirtyKey::Selection` in U8. `ZaloEngine.forwardSelection()` passes Swift's selected `[ChatMessage]` (oldest first) to `Command::ForwardSelection`; on successful multi-message `ForwardAll`, `olaz-core` sets `DirtyKey::ForwardClearSelection` (`CoreChanges.clear_selection = true`), which Swift mirrors by calling `endSelection()`.
4. **Reuse of U5 send path & client-id allocation**: Forwarded text/link/fallback targets invoke `reduce/send.rs`'s `start_send_text` with `SendCompletion::Forward { forward_id }` (reusing optimistic message merge, E2EE routing via synced `e2ee_threads`, auto-delete TTL, store persist, conversation preview update, and failure rollback). Because the shared `AtomicI64` client-id counter lives on `SessionClient` outside the pure reducer (ADR-021), core-initiated text forwards emit `Effect::AllocClientId { forward_id }`, which the runner resolves synchronously via `self.client.next_client_id()` into `Input::ForwardClientIdAllocated` without blocking I/O.
5. **Media & file host callbacks until U15/U13**: Photo and file forwarding emit typed host effects (`ShowCard`, `ResolveMedia`, `ResolveFile`, `FetchMediaData`, `SendMedia { cleanup_after }`, `SendFiles`) handled by `ZaloEngineCoreHost` (with `cleanup_after` deleting CDN temp files in a `defer` block matching Swift's exact lifecycle).
Consequences:
- `olaz-api` 52/52, `olaz-core` 74/74 unit tests, `olaz-ffi` 49/49, `olaz-core` hygiene 0 violations, `cargo clippy --workspace --all-targets -- -D warnings` clean.
- All 8 ported case domains pass 132/132 with zero new `known-diffs.jsonl` entries (`bootstrap` 10/10, `conversation_actions` 19/19, `conversations` 14/14, `forward` 8/8 incl. Hydrogen's re-recorded `send_logs`, `messages` 15/15, `send` 20/20, `session` 20/20, `transport` 26/26).
- `./scripts/gate-core.sh all` passes 7/7 checks (Rust fmt/clippy/workspace tests, all 8 `cases` domains, `olaz-core` hygiene, `build-rust.sh` + `OlazCore.swift` bindings check, full `swift build` + `swift test`, all 8 `RecorderTests` with `OLAZ_SLOW_CASES=1`, and quiet-host wall-clock budget tests).
- 20x stressed `RecorderTests` under 4x `yes`: local 20/20 pass (0/20 fail); GitHub Actions `stress.yml` (5 runners x 4 runs, run `45681011531`) 20/20 pass on `ForwardRecorderTests` and all 10 other non-Poll recorder suites (only `PollRecorderTests` failed with the pre-existing SQLite disk I/O harness bug).

## ADR-024: Group polls domain in `olaz-core` (U12)
Status: accepted (2026-11-25)
Context: After U4 (messages/bootstrap) and U5 (send/typing), `ZaloEngine+Poll.swift` still owned `polls` (`PollStore`: `details`, `failed`, `pins`), `PollClock` (`watched`, `lastAttempt`, `seenMessages`, `refreshTasks`, `didEvictWatched`), all group poll network flows (`watchPoll`, `retryPoll`, `rewatchPolls`, `refreshPoll`, `pollVoters`, `refreshPollPin`, `pinPoll`, `unpinPoll`, `votePoll`, `lockPoll`, `sharePoll`, `createPoll`), live poll event handling (`notePollMessages`, `handlePoll(state:)`, `resetPolls`), and pure draft/config/voters/pin-confirm models on `@MainActor`.
Decision:
1. **Core ownership of `PollsState`, `PollClock`, and pure poll models (`olaz-core` + `olaz-api` + `olaz-ffi`)**:
   - `olaz-core::polls` (`rust/crates/olaz-core/src/polls.rs`), `reduce/polls.rs`, and `runner.rs` now own `PollsState` (`details`, `pins`, `failed`, `clock: PollClock`), all pure poll models (`PollDetail`, `PollVoteDraft`, `PollVoters`, `PollConfig`, `PollCapabilities`, `PollCreateDraft`, `PollPinState`, `PollPinConfirm`, `PollActionResult`), group-id resolution (`resolve_poll_group_id`), admin/creator detection (`is_group_admin_or_creator`), detail normalization (`normalize_poll_detail`), and all poll network orchestrations via `olaz-api::polls` (`rust/crates/olaz-api/src/polls.rs`).
   - `olaz-ffi` (`rust/crates/olaz-ffi/src/polls.rs`, `core.rs`) exports typed `CoreEngine` commands, `PollsMirrorRecord` inside `CoreChangesRecord`, and pure FFI functions so `PollDetail`, `PollVoteDraft`, `PollConfig`, `PollCreateDraft`, `PollVoters`, `PollPinConfirm`, and `PollViews.swift` share a single Rust implementation with zero duplicated Swift logic.
2. **Explicit-time (`now_ms`) throttle & debounce timers**:
   - Neither `reduce` nor `PollsState` reads wall clocks: 5 s `watchPoll` retry throttling and 120 s `notePollMessages` freshness filtering take `now_ms: i64` as explicit command inputs.
   - Per-poll 1.5 s `notePollMessages` debouncing allocates a monotonic `(poll_id, seq)` token in `PollClock.pending_refresh` and emits `Effect::ArmPollDebounce { poll_id, seq, delay_ms: 1500 }` (`CoreHost::arm_poll_debounce` / `cancel_all_poll_debounces`). When the host claims the timer (Swift `@MainActor` `pollDebounceSleep` seam or live task), Swift dispatches `firePollDebounce(pollId:seq:nowMs:)` on expiry; when the host returns `false` (standalone Rust tests), `SessionEffectRunner` schedules an abortable `tokio::time::sleep` task (honoring `tokio::time::pause()`). Stale `seq` tokens no-op cleanly.
3. **Temporary `// U7:` read-only board mirror & dual-writer race prevention**:
   - Until U7 moves board pins into `olaz-core`, `refresh_board_pins` remains the traced U4 `CoreHost` boundary. `CoreState` holds a minimal read-only mirror (`board_pins`, `board_raw_topics`) written through from Swift (`syncBoardPins`, `syncBoardRawTopics`, `clearBoardCaches`), with every Swift call site marked `// U7:` for removal in U7.
   - To prevent dual-writer races, `CoreChangesRecord` never emits `board_pins` back to Swift (`ZaloEngine.pins` stays single-writer in Swift until U7), and `PollsMirrorRecord` carries monotonic `sync_epoch` and `next_debounce_seq` counters so late pre-reset or pre-plan core deltas cannot overwrite newer Swift `resetPolls()` or synchronous `notePollMessages` state.
4. **Shared `getmg-v2` group metadata helper for U10 reuse**:
   - Missing group metadata during `refreshPoll` is fetched through shared `olaz_api::groups::fetch_groups_v2_request` (`ZaloApi::fetch_groups_v2` on `/api/group/getmg-v2`) and merged via shared `olaz_core::polls::merge_fetched_group_metadata` into `ContactsState.cached_group_details`. U10 (`groups` port) should reuse this request builder and merge helper rather than introducing a duplicate copy.
5. **User-approved bug fixes (`known-diffs.jsonl`, `user-decisions` item 8) & preserved quirks**:
   - **Fix #1 (`friend_board` default host)**: `olaz-net` `default_service_hosts("friend_board")` and Swift `ZaloDomains.additionalDefaultServices["friend_board"]` provide `https://friendboard-wpa.chat.zalo.me` (and guard `heal_from_verified` / `healFromVerified` with `key != "friend_board"`), enabling 1-1 board unpin even when `zpw_service_map_v3` omits `friend_board` while leaving `defaultServiceMapV3.keys` untouched.
   - **Fix #2 (`refreshPollPin` real board limit)**: `refreshPollPin` uses `pins[conv].limit` when cached (and `0` when uncached or 1-1, matching `PollPinState()`), and `pinPoll` limit confirmation uses `max(items.len(), board.limit)` instead of hard-coding `5`.
   - **Fix #3 (Voter UID normalization & unified unknown name)**: Voter UIDs and `isMe` normalize `"u"`/`"g"` prefixes and `"_<digits>"` device suffixes (`normalize_poll_uid`), and unknown creator/voter names both use `"Người dùng Zalo"` everywhere (replacing `"Thành viên"` / `"Người dùng"`).
   - **Fix #4 (`seenMessages` FIFO eviction)**: `PollClock` evicts the oldest seen poll-event message IDs past 2,000 entries (`VecDeque` + `HashSet`) instead of wiping the entire set.
   - **Preserved parity quirks**: Poll write errors collapsed to `"network"`, `createPoll` with `pin = true` skipping the replace-oldest prompt (`pinSkipped = true`), 500-entry `watched` eviction behavior, and `resolvePollGroupId` candidate fallback order remain verbatim as recorded.

## ADR-025: In-conversation search, window jump, and quoted-message lookup in `olaz-core` (U14)
Status: accepted (2026-11-26)
Context: After U5, in-conversation search (`searchMessages`, `messageMatchesSearchQuery`), cold-window jumping (`ensureMessageLoaded`), and quoted-message lookup (`loadQuotedMessage`) still ran in Swift (`ZaloEngine+Search.swift`), duplicating filtering logic across memory and SQLite. Swift previously matched via `query.trimmingCharacters(in: .whitespacesAndNewlines)` and `haystack.lowercased().contains(trimmed.lowercased())` while SQLite used ASCII-only `LIKE ? ESCAPE '\'`, causing four known divergences: (1) SQLite missed non-ASCII case folds and could underfill `limit` if a page contained many recalled/filtered rows, (2) SQLite only checked `text` and missed card/media/call/sticker fields, (3) `ensureMessageLoaded` and `loadQuotedMessage` could re-insert or resolve pending-deleted or recalled messages, and (4) `ensureMessageLoaded` fell back to inserting `message` even if it was pending-deleted.
Decision:
1. **Shared Unicode search folding (`olaz-store/src/search_text.rs`)**: Added `trim_search_query` (exact 26-char Swift `CharacterSet.whitespacesAndNewlines` set incl. `U+200B`, excl. `U+FEFF`), `fold_search_text` (Unicode lowercase + `icu_normalizer` NFC), and `folded_contains` (with `icu_properties` combining-mark boundary checks so `a` does not match `a\u{0302}\u{0301}` and `i` does not match Turkish `İ` `i\u{0307}` while NFC/NFD `ấ`, `Đ`/`đ`, Kelvin `K` `U+212A`, and `ß`/`ẞ` match Swift `lowercased().contains`). Registered SQLite custom functions (`olaz_search_match`, `olaz_search_raw_match`) on `Store` so in-memory search and SQLite search execute the exact same Rust predicate.
2. **Core ownership (`olaz-core`: `search.rs`, `reduce/search.rs`)**:
   - `Command::SearchMessages`: scans in-memory window first, then pages through SQLite via cursor (`before_ts_ms`, `before_id`) until `limit` (clamped `1..=500`) is filled or store is exhausted (Fix 1), checking `text`, caption, file/link/card/call/contact/sticker fields (Fix 2), deduplicating by `id` and `client_id`, excluding recalled, E2EE placeholders, and `state.actions.delete_undo.pending_deleted_keys(&conv_id)` (U6 core pending-delete state), and sorting `(date_ms DESC, id DESC)`.
   - `Command::EnsureMessageLoaded`: checks live window, fetches `decoded_messages_around` via store worker, merges non-pending-deleted rows into `state.messages`, sets `has_more_history` with `DirtyKey::MessageMeta` when `window.has_more_older`, and inserts `message` only if not pending-deleted (Fix 4).
   - `Command::LoadQuotedMessage`: resolves `quote.msg_id`/`cli_msg_id` in memory then store, skipping recalled and pending-deleted targets (Fix 3) and ensuring the target is loaded; falls back to newest earlier non-recalled, non-pending-deleted message matching trimmed text (and `is_mine` when `sender_name == "Bạn"`).
   - `SearchState::reset` completes all in-flight search/ensure/quote ops on logout and session expiry so no caller hangs.
3. **FFI & Swift cutover (`olaz-ffi/src/core.rs`, `ZaloEngine+Search.swift`)**: Exported `core_message_matches_search_query`, `CoreEngine.search_messages`, `CoreEngine.ensure_message_loaded`, and `CoreEngine.load_quoted_message`. `ZaloEngine+Search.swift` delegates to `CoreEngine` when running (waiting on `settledVersion` before returning) while keeping an offline fallback for unit tests that construct `ZaloEngine` without calling `start()`.
Consequences:
- `olaz-core --test cases -- search` passes 7/7 (0 new `known-diffs.jsonl` entries); unit tests cover NFC/NFD `ấ`, `Đ`/`đ`, Turkish `İ`, Kelvin `K` (`U+212A`), `ß`/`ẞ`, 26-char whitespace trim, 300 recalled rows paging loop, and Fixes 2–4 end-to-end.
- Interleaved apples-to-apples release benchmark (`Tests/OlazTests/SearchLatencyBenchTests.swift`, `OLAZ_SEARCH_BENCH_MSGS=10000`, `warmup=5`, `iters=30`, `swift test -c release -Xswiftc -enable-testing`, 5 interleaved pairs alternating baseline `origin/main` `6c8b6a9` and `feat/u14-port`):
  - `searchMessages[ascii]` (median of 5): `main` p50=**36.623 ms** / p95=**37.527 ms** -> U14 p50=**31.757 ms** (−13.3%) / p95=**32.355 ms** (−13.8%)
  - `searchMessages[unicode]` (median of 5): `main` p50=**36.366 ms** / p95=**37.315 ms** -> U14 p50=**34.104 ms** (−6.2%) / p95=**34.655 ms** (−7.1%) — faster even while upgrading SQLite from ASCII `LIKE` to full Unicode NFC/case folding and Fix 2 field inspection
  - `ensureMessageLoaded[cold-600]` (median of 5): `main` p50=**11.434 ms** / p95=**11.668 ms** -> U14 p50=**9.210 ms** (−19.5%) / p95=**9.405 ms** (−19.4%) — faster on 5/5 pairs

## ADR-026: U11 zCloud domain in `olaz-core` (2026-11-26)

- **Context**: `ZaloEngine+Cloud.swift` and `ZaloAPIService+Cloud.swift` previously owned zCloud quota/settings API fetching, `cloud-viewer-key` caching, SQLite + unsynced in-memory storage aggregation, sorted/paginated item listing, thumbnail/file download dispatch, item deletion, and offload/reset state in Swift.
- **Decision**:
  - Port zCloud API endpoints (`fetch_cloud_server_snapshot` over `zcloud` `/v2/storage/quota`, `/v2/cloud-settings/all`, `/v2/backup/key/get-meta`, `/v2/storage/my-cloud/meta`, plus viewer-key acquisition/caching on `SessionClient` cleared on logout and `reset_cloud`) into `olaz-api/src/cloud.rs` and `olaz-net`.
  - Port zCloud state (`CloudState`, `CloudSnapshotState`), pure snapshot aggregation/merge/sorting (`olaz-core/src/cloud.rs`), and reducer (`olaz-core/src/reduce/cloud.rs`) into `olaz-core`, publishing `DirtyKey::Cloud` (`CoreChanges.cloud`) to Swift.
  - Reuse U6's remote-delete pipeline (`HostCall::ApplyRemoteDelete` + `StoreOp::DeleteMessageAndCheckLatest` with optional `cloud_delete_op_id` completion hook) for `Command::CloudDelete` so deleting zCloud items removes them from memory, SQLite, and conversation previews before refreshing the cloud snapshot.
  - Reuse the U8-aligned host callbacks `Host::resolve_media` (`MediaResolutionRecord`) and `Host::resolve_file` (`FileResolutionRecord`) for `Command::CloudThumbnail` and `Command::CloudFetch`, keeping disk cache / media resolution on the Swift host until media resolution moves to Rust.
  - Preserve legacy Swift fallback in `ZaloEngine+Cloud.swift` only when `coreLifecycle.core == nil` (for standalone non-booted unit tests such as `Stage4FeaturesTests`), while all live and recorder flows delegate to `CoreEngine`.
  - Apply the 4 user-approved fixes (`user-decisions` item 12.1–12.4):
    1. Equal-total conversations in `apply_cloud_snapshot` tie-break by `name` (then `id`) (`cloud::tests::equal_totals_tie_break_by_name_item_12_1`).
    2. `olaz-store::Store::cloud_media_aggregation` selects raw `c.is_group` (removing `COALESCE(c.is_group, 0)`) so groups without a `conversations` row resolve via `is_group_id` and display `"Nhóm"` (2 `known-diffs` in `aggregation` + `olaz-store` unit test `cloud_media_aggregation_null_is_group_falls_back_to_is_group_id`).
    3. `cloudDelete` sends the message's `client_id` as `cli_msg_id` and, on API error, keeps the item locally and surfaces the error in `CloudActionResult` instead of deleting locally (62 `known-diffs` in `delete`).
    4. `cloudFetch` falls back to per-kind message sizes (`ESTIMATED_PHOTO_BYTES`, `ESTIMATED_VIDEO_BYTES`, `ESTIMATED_VOICE_BYTES`) when the resolved local file is missing on disk (3 `known-diffs` in `fetch_and_thumbnail`).
- **Verification**:
  - `cargo test -p olaz-core --test cases -- cloud`: 8/8 cases match (`aggregation`, `delete`, `fetch_and_thumbnail`, `list_memory_merge`, `list_store_only`, `offload_and_reset`, `refresh_server_snapshot`, `refresh_signed_out_and_no_store`) with 67 approved `known-diffs.jsonl` entries (`user-decisions` item 12.2–12.4) and 0 unexpected diffs.
  - `olaz-core` unit tests (including `equal_totals_tie_break_by_name_item_12_1`) + `olaz-store` unit tests (including `cloud_media_aggregation_null_is_group_falls_back_to_is_group_id`) + `olaz-api` cloud parser tests + `olaz-ffi` tests + `scripts/gate-core.sh all` (including `CloudRecorderTests` with `OLAZ_SLOW_CASES=1`).

## ADR-027: Stickers & composer side actions domain in `olaz-core` (U13)
Status: accepted (2026-11-26)
Context: After U5 (send/typing), U6 (message actions), and U8 (forward), `ZaloEngine+Stickers.swift` and `ZaloEngine+Composer.swift` still owned the sticker catalog/recents/search/suggest/send flows, own contact card (`myCard`, `sendMyCard`), reminder compose capabilities and creation (`reminderComposeInfo`, `createReminder`), the composer confirmation queue with its 300 ms promotion delay (`composerConfirm`, `queuedComposerConfirms`), and composer outcome reporting (`composerReport`) on `@MainActor`. In addition, both `sendMyCard` (user-decisions item 13.3) and contact-card forwarding (U8, user-decisions item 14.1) sent contact cards in plaintext over `/api/message/contact` even on 1-1 E2EE threads, and 1-1 `createReminder` ignored `pin` (user-decisions item 13.1).
Decision:
1. **Core ownership of stickers & composer side actions (`olaz-api`, `olaz-core`, `olaz-ffi`)**:
   - `olaz-api` (`stickers.rs`, `reminders.rs`) implements sticker catalog/category/search/suggest/send builders and parsers (including the built-in Củ hành pack) and the `/api/reminder/create` request builder.
   - `olaz-core` (`stickers.rs`, `composer.rs`, `reduce/stickers.rs`, `reduce/composer.rs`) owns `StickerState` (in-memory category/tab caches and `suggest_setting`), `ComposerState` (`active_confirm`, `queued_confirms`, monotonic `confirm_timer_gen`, in-flight contact-card sends), and the pure reminder compose info & title-limit validator (`< 3000` UTF-16 code units and `<= 3700` trimmed UTF-8 bytes, user-decisions item 13.2).
   - `olaz-ffi` (`core.rs`) exposes typed `CoreEngine` commands (`sticker_tabs`, `stickers_in_tab`, `search_stickers`, `typing_sticker_suggestions`, `send_sticker`, `sticker_setting`, `set_sticker_suggest`, `seed_sticker_suggest_setting`, `reset_stickers`, `my_card`, `send_my_card`, `reminder_compose_info`, `create_reminder`, `answer_composer_confirm`, `drop_composer_confirms`, `seed_composer_confirms`, `composer_report`, `reset_composer`), `CoreChangesRecord` mirrors (`sticker_suggest`, `composer_confirm`, `queued_composer_confirms`), and `CoreHost` callbacks (`send_e2ee_sticker`, `send_e2ee_contact_card`, `sleep_confirm_promote`).
2. **Sticker sends reuse the U5 send pipeline (`reduce/send.rs`)**:
   - `Command::SendSticker` routes through shared `enqueue_optimistic_send` (`SendKind::Sticker`) for optimistic merge, E2EE routing via `HostCall::SendE2eeSticker` (1-1 threads in `e2ee_threads`), plain `Effect::SendStickerApi` otherwise, store persistence (`SaveMessages` + `SaveRecentSticker`), conversation preview updates, and failure rollback (including removing empty windows created solely for the failed send).
3. **Shared contact-card send pipeline & E2EE host bridge (user-decisions items 13.3 & 14.1)**:
   - `reduce/composer.rs` exposes `start_contact_card_send(state, spec, on_done, out)` with `ContactCardContinuation::{SendMyCard, Forward}` and a single `Effect::SendContactCardApi { card_send_id, params }` (plain) vs `Effect::Host(HostCall::SendE2eeContactCard { .. })` (1-1 E2EE threads).
   - Both `Command::SendMyCard` (U13) and `ForwardClientBody::ContactCard` in `reduce/forward.rs` (U8) route through `start_contact_card_send`, eliminating the duplicate U8 contact-card API effect/input and encrypting forwarded contact cards on 1-1 E2EE threads with `is_e2ee = true`.
   - On the Swift host side, `ZaloE2EEManager.encryptContactCardMessage` encrypts contact cards matching the official VNG bundle shape (`_extractForwardContent` / `_rebuildEncryptedForwardContent` / `transformForwardMessage`) and `ZaloAPIService.sendE2EEMessageAPI` accepts the contact-card `msgType`.
4. **Deterministic composer confirm promotion timer**:
   - `AnswerComposerConfirm` bumps `confirm_timer_gen` and emits `Effect::StartConfirmPromoteDelay { confirm_gen, delay: 300ms }` as an untracked background timer (so `wait_idle()` never blocks on it). `CoreHost::sleep_confirm_promote` defaults to real sleep in production and hooks into Swift `composerConfirmSleep` / Rust `VirtualConfirmClock` in recorder/case tests for zero-flake determinism.
5. **User-approved bug fixes (`known-diffs.jsonl`)**:
   - **Item 13.1 (`reminders`)**: 1-1 `create_reminder` forwards `needPin: pin` instead of hardcoding `false`.
   - **Item 13.2 (`reminders`)**: Reminder title length validation enforces `< 3000` UTF-16 code units and `<= 3700` trimmed UTF-8 bytes with `"Bạn đã nhập quá số kí tự cho phép"`.
   - **Item 13.3 (`my_card_e2ee`)**: `send_my_card` encrypts contact cards on 1-1 E2EE threads via `send_e2ee_contact_card` instead of plain `POST /api/message/contact`.
   - **Item 14.1 (`forward_contact_card_e2ee`)**: Contact-card forwarding encrypts on 1-1 E2EE threads via shared `start_contact_card_send` / `send_e2ee_contact_card` instead of plain `POST /api/message/contact`.
Consequences:
- All 11 active `olaz-core` case domains pass (`stickers` 12/12, `forward` 9/9 including `forward_contact_card_e2ee`, `polls` 14/14, and all 8 earlier domains), with user-approved behavioral fixes explicitly documented in `known-diffs.jsonl`.
- `./scripts/gate-core.sh all` passes 7/7 checks across Rust, UniFFI bindings, Swift tests, all 11 Swift `RecorderTests` suites (`OLAZ_SLOW_CASES=1`), and quiet-host wall-clock budget tests.

## ADR-028: Board pins domain in `olaz-core` (U7)
Status: accepted (2026-11-26)
Context: After U6 moved reactions, recall, delete-for-me, and auto-delete into `olaz-core`, `ZaloEngine` still owned per-conversation board pin state (`pins`, `cachedBoardRawTopics`), board list fetching (`group_board /api/board/pin/list` and `friend_board /api/friendboard/list`), limit checking (`PinLimitDecision`), optimistic pin/unpin mutations, replace-oldest orchestration, WS pin-topic push event handling (`new_pin_topic` / `update_pin_topic` / `unpin_topic` / `reorder_pin_topic` and 1-1 `pin_create` / `pin_unpin` / `pin_reorder` / `pin_force_sync`), adapter `pins` state ingestion, and pinned-message jump lookup (`loadPinnedMessage`).
Decision:
1. **Core ownership of board pins (`olaz-api` + `olaz-core` + `olaz-ffi`)**:
   - `olaz-api` (`pins.rs`) owns `fetch_board_pins`, `pin_board_message`, and `unpin_board_topic` for both group (`group_board`) and 1-1 (`friend_board`) endpoints, along with `friend_board_list_box` (preserving top-level `version` and `pinLimit` when `unwrap_decrypted_response` promotes an encrypted `{data:[...], version, pinLimit}` object), `pin_topic_params`, `friend_board_unpin_topics`, and `board_topic_params`.
   - `olaz-core` (`pins.rs`, `reduce/pins.rs`, `runner.rs`, `actor.rs`) owns `PinsState` (`lists`, `raw_topics`, per-conversation `board_gen` monotonicity, in-flight pin/unpin busy guards, and pending pin/unpin/lookup ops), `DirtyKey::Pins`, `parse_board_topics`, `PinLimitDecision`, `can_pin_message`, `is_pinned`, `pin_error_shape`, and full reducer orchestration (limit check -> `MessageConfirmAction::Pin` / `ChooseMany` card, optimistic insert/remove, optional replace-oldest unpin -> refresh -> U6 `ResolveMessageIds` -> `PinBoardMessageApi` -> refresh, error rollback + `ShowCard`, `HandlePinsState`, `HandlePinTopicEvent`, and `LoadPinnedMessage`).
   - `olaz-ffi` (`core.rs`) exports `PinnedItemRecord`, `PinnedListEntryRecord`, `BoardRawTopicsEntryRecord`, `PinsSnapshotRecord`, `CoreChangesRecord.pins`, and typed `CoreEngine` commands (`refresh_board_pins`, `rewatch_pins`, `pin_message`, `pin_message_async`, `pin`, `request_unpin`, `request_unpin_message`, `unpin`, `handle_pins_state`, `handle_pin_topic_event`, `load_pinned_message`, `seed_pins`, `answer_message_confirm_async`).
2. **Per-conversation `board_gen` stale-refresh guard**: Optimistic pins/unpins and closed-chat invalidations bump `board_gen[conv_id]`. `Effect::RefreshBoardPins` carries the `req_gen` captured at dispatch; any `BoardPinsFetched` arriving with `req_gen < current_gen` drops its stale board update while still completing its pending op handle, preventing an earlier refresh from clobbering a newer optimistic pin.
3. **Host trace gates & temporary U14 `ensure_message_loaded` boundary**:
   - `CoreHost::refresh_board_pins` and `CoreHost::pin_topic` return `bool` so recorder traces (`traceU4Host` / `traceHost`) stay observable in exact host-call order while `olaz-core` runs the actual board API fetch / pin-topic reduction.
   - `CoreHost::ensure_message_loaded(conv_id, message) -> bool` is a temporary host boundary for `load_pinned_message` SQLite hits outside the loaded window until U14's core `ensure_message_loaded` lands on `main` (marked with `// U14` comments).
4. **Swift cutover**: `ZaloEngine+Core.swift` mirrors `batch.pins` into `pins` and `cachedBoardRawTopics` and seeds pre-boot pin caches via `pushCorePinsIfRunning()`. `ZaloEngine+Pins.swift` and `ZaloEngine+MessageActions.swift` delegate `refreshBoardPins`, `rewatchPins`, `pinMessage`, `pin`, `requestUnpin`, `answerMessageConfirm` (`.pin`/`.unpin`), `handlePins(state:)`, `handlePinTopicEvent`, and `loadPinnedMessage` to `CoreEngine`.
Consequences:
- All 12 recorded `cases/pins.jsonl` cases pass 12/12 with 0 known diffs; all 9 ported domains pass 165/165 golden cases (`pins` 12/12, `message_actions` 29/29, `send` 20/20, `messages` 15/15, `bootstrap` 10/10, `conversations` 14/14, `conversation_actions` 19/19, `transport` 26/26, `session` 20/20).
- `olaz-api` (58 unit tests), `olaz-core` (83 unit + 3 `pins_scenarios` + all domain scenarios), `olaz-ffi` (49 tests), `olaz-core` hygiene check, `swift test` (570 Swift Testing tests + all XCTest recorders incl. `PinRecorderTests`), and `./scripts/gate-core.sh pins` all pass.

## ADR-029: Contacts, friend requests, blocked users & O(1) identity mirror in `olaz-core` (U9)
Status: accepted (2026-11-27)
Context: After U4 (bootstrap & messages), `ContactsState` was only partially owned by `olaz-core`: full contacts sync (`performContactsSync`), friend requests (`acceptFriendRequest`, `declineFriendRequest`, `cancelFriendRequest`, `sendFriendRequest`), phone lookup (`findFriend(byPhone:)`, `resetFriendSearch`), adapter state (`handleContacts(state:)`), blocked users (`loadBlockedUsers`, `setBlocked`), alias saving (`saveAlias`), and Vietnamese/numeric collation (`contactFold`, `localizedStandardCompare`) still executed in Swift (`ZaloEngine+Contacts.swift`, `ZaloEngine+Block.swift`, `ZaloEngine+CardActions.swift`). In addition, `lookupPersonInfo` and `mentionDisplayName` scanned linear `friends` / `friend_global_ids` / `conversations` arrays or crossed FFI per row during SwiftUI view bodies, and three legacy Swift bugs (`user-decisions` item 6) remained: (6.1) inconsistent `"u"`-prefixed UID normalization across contacts sync, requests, phone search, block list, and card actions, (6.2) re-blocking an existing `blockedUsers` entry with an empty `name` overwriting its cached name and avatar, and (6.3) `findFriend(byPhone:)` marking `isFriend = true` before `friendsLoaded` became `true`.
Decision:
1. **Full `ContactsState` ownership in `olaz-core` (`messages.rs`, `reduce/contacts.rs`, `olaz-api/src/contacts.rs`)**:
   - `olaz-api/src/contacts.rs` implements all friend/request/phone-lookup/block-list/alias request builders and response parsers (`/api/social/friend/getfriends`, `/api/group/getlg/v4`, `/api/group/getmg-v2`, `/api/friend/requested/list`, `/api/friend/recommendsv2/list`, `/api/friend/accept`, `/api/friend/reject`, `/api/friend/undo`, `/api/friend/sendreq`, `/api/friend/profile/get`, `/api/friend/blocklistv2`, `/api/friend/block`, `/api/friend/unblock`, `/api/alias/update`, `/api/alias/remove`).
   - `olaz-core` owns `ContactsState` (`friends`, `groups`, `received`, `sent`, `pending_request_count`, `loading_requests`, `search`, `notice`, `friends_loaded`, `groups_loaded`, `blocked_users`, `aliases`, `friend_global_ids`, `cached_profiles`, `cached_group_details`), pure Vietnamese/fullwidth folding (`contact_fold` via `icu_normalizer` NFD + mark stripping + `đ`/`Đ` + NFKC ASCII halfwidth folding) and Foundation-equivalent natural collation (`localized_standard_cmp`), publishing `DirtyKey::Contacts` (`CoreChangesRecord.contacts`) to Swift.
   - `save_alias` persists `aliases` to SQLite (`SetPreferenceData`) and immediately refreshes live 1-1 conversation titles and message reaction names in `olaz-core`.
2. **O(1) indexed identity lookups in Rust & zero-FFI `@Observable` mirror caches in Swift**:
   - `IdentitySnapshot` (`messages.rs`, `actor.rs`) maintains pre-built `friends_by_id: HashMap<String, usize>` and `uid_by_global_id: HashMap<String, String>` (rebuilt on `from_core`, `UpdateIdentities`, and `SeedContacts`, with deterministic BTreeMap key order for shared `global_id`s), and `ConversationsState::ensure_known_contacts` builds `friends_by_id` / `groups_by_id` once per pass instead of scanning per conversation.
   - On `@MainActor`, `ZaloEngine` tracks an `@ObservationIgnored` `identityCacheVersion` bumped via `didSet` on `contacts`, `cachedAliases`, `cachedProfiles`, `cachedFriendGlobalIds`, `conversations`, and `profile`. `ZaloEngine.lookupPersonInfo`, `lookupConversationIdentity`, and `mentionDisplayName` read `@Observable` properties first (preserving SwiftUI dependency tracking) and resolve from lazy `Dictionary` indexes (`friendsById`, `groupsById`, `conversationFallbackById`, `friendUidByGlobalId`) in O(1) with zero per-row FFI hops.
3. **Canonical contact UID normalization & user-approved bug fixes (`user-decisions` item 6)**:
   - **Item 6.1 (`normalize_contact_uid` / `ZaloWireParser.normalizeContactUid`)**: Shared `olaz_wire::ids::normalize_contact_uid` strips a leading `'u'` prefix when followed by `1..=24` ASCII digits (not all `'0'`), without stripping `'g'` group prefixes or `'_'` device suffixes where `sanitize_profile_uid` was not used. Applied uniformly across `olaz-api/src/contacts.rs`, `olaz-core` contacts sync/requests/phone search/block list/aliases, and `ZaloEngine+CardActions.swift` (`contactCardState`, `contactProfile`, `prepareFriendRequest`, `submitFriendRequest`).
   - **Item 6.2 (`BlockedUserUpdated` preserve previous identity)**: Re-blocking an already-present `blocked_users` entry with an empty `name` captures its previous `name` and `avatar` before `retain` and falls back to them instead of overwriting with blank.
   - **Item 6.3 (`FriendFoundByPhone` `friends_loaded` guard)**: `FriendFoundByPhone` sets `is_friend = state.contacts.friends_loaded && state.contacts.friends.iter().any(...)` (and `!my_uid.is_empty()` for `is_self`), matching `contactCardState`.
Consequences:
- `olaz-wire` 40/40, `olaz-api` 66/66, `olaz-core` 117/117 unit tests, `olaz-ffi` 52/52; `collation_parity` + Swift `CoreContactsMirrorTests` verify 421 strings / 347 distinct sort keys (~60k pairwise comparisons) against live Foundation `String.localizedStandardCompare` with 0 mismatches, plus full O(1) mirror vs `CoreEngine` lookup/mention parity and `CardActions` UID normalization.
- All 14 active `olaz-core` case domains pass 218/218 (`contacts` 15/15, with 21 leaf entries in `known-diffs.jsonl` strictly from user-approved items 6.1, 6.2, and 6.3; 0 diffs in all 13 other domains).
- `ContactsLatencyBenchTests` (2,000 friends + 500 groups over `FakeZaloServer`): `performContactsSync` p50 = **194.43 ms**; 1,000 `@MainActor` `lookupPersonInfo` calls = **4.81 ms** (`4.8 µs`/lookup in debug Swift, zero FFI hops), 1,000 `mentionDisplayName` calls = **6.55 ms** (`6.5 µs`/lookup), and 1,000 Rust `IdentitySnapshot` FFI `lookup_person_info` calls = **2.68 ms** (`2.7 µs`/lookup). Release universal `libolaz_ffi.a` size: 271 MB.

## ADR-030: Groups domain in `olaz-core` (U10)
Status: accepted (2026-11-30)
Context: After U9 (`ContactsState` and `normalize_contact_uid` in `olaz-core`), group creation, avatar upload, rename, invite, kick, leave, metadata refresh/update, member loading & mention candidates, admin/pending/join-approval/group-link actions, and WebSocket `group_notice` event handling still live in Swift (`ZaloEngine+GroupCreate.swift`, `ZaloEngine+GroupAdmin.swift`, `ZaloEngine+GroupEvents.swift`, `ZaloEngine+Chat.swift`, `ZaloAPIService+GroupMgmt.swift`, `ZaloAPIService+GroupAdmin.swift`), with `cachedGroupDetails` and `cachedGroups` temporarily parked on `ContactsState` (and U12 duplicating `merge_fetched_group_metadata` in `polls.rs`). Three legacy Swift bugs are approved for fixing (`user-decisions` item 7, fixes 1–3 only).
Decision:
1. **Single `GroupsState` next to `ContactsState` (`olaz-core/src/groups.rs`, `CoreState.groups`)**:
   - `GroupsState` owns `details_json: BTreeMap<String, String>` (`cachedGroupDetails`, keyed by clean group id), `member_cache: BTreeMap<String, Vec<String>>` (`groupMemberCache`, keyed by `"g<grid>"`), and `cached_groups: BTreeMap<String, CachedGroup>` (`cachedGroups`, keyed by `"g<grid>"`), moving `group_details_json` and `cached_groups` off `ContactsState` as the single source of truth.
   - `GroupRoles` (`owner_id`, `admin_ids`, `join_appr`, `is_owner`, `is_admin`, `can_manage`) is derived purely from `details_json` via `GroupsState::roles(group_id, my_uid)` (and exposed as a pure FFI helper for synchronous `@MainActor` reads).
   - `DirtyKey::Groups` (`CoreChanges.groups` -> `details_json` + `member_cache`) and `DirtyKey::CachedGroups` (`CoreChanges.cached_groups` from `state.groups.cached_groups`) ship coalesced updates so Swift mirrors `cachedGroupDetails`, `groupMemberCache`, and `cachedGroups` passively.
   - Consolidates U12's `merge_fetched_group_metadata` into `olaz-core/src/groups.rs` so both U10 and U12 share one metadata update path.
2. **Single-step `apply_group_metadata_update` & `leave_group` (`olaz-core/src/groups.rs`, `reduce/groups.rs`)**:
   - `apply_group_metadata_update` updates `groups.details_json` (merging name, avatar, total member count, member ids from `memVerList` / `memIds` / `currentMems`, roles, and `setting`), `groups.member_cache`, `contacts.groups` (upsert + `localized_standard_cmp` sort), `conversations.conversations` (upsert preserving `pinned` + sort + `rebuild_flags_and_extras`), and `groups.cached_groups` in one pure reducer step, emitting `StoreOp::SaveConversations` and `StoreOp::SetPreferenceData("cachedGroups", ...)` together.
   - `leave_group` clears all per-group maps (`contacts.groups`, `groups.details_json`, `groups.member_cache`, `groups.cached_groups`, `messages` window/has_more/ticks, `typing`, `board_pins`, `open_conversation_id`), invokes the U3 `remove_local_conversation` path (list, store row, pins/archived/unread), persists `cachedGroups`, and sets `conversationUI.show(.success, "Đã rời nhóm")`.
3. **In-core `Route::GroupNotice` with preserved trace hook (U2/U5 precedent)**:
   - Port `ZaloWireParser.groupEventNotice` and `groupEventNoticeActs` to `olaz-wire/src/group_events.rs`.
   - `reduce/transport.rs` handles `Route::GroupNotice` directly via `reduce/groups.rs::handle_group_event_notice` (dropping `groups.member_cache` and `groups.details_json` for member-change acts only, resolving member names, normalizing `ts` seconds/ms/`now_ms`, synthesizing `gevt-<grid>-<act>-<ms>-<members>`, deduping against the in-memory message window only (a row already in SQLite is overwritten by the same id), persisting the synthetic message, and updating the conversation list), while continuing to emit `Effect::Host(HostCall::GroupNotice { act, data, ts })` as a one-way trace hook so `transport.jsonl` and recorder traces remain green while Swift `ZaloEngineCoreHost.groupNotice` stops mutating state when core is active.
4. **Avatar upload effect, `olaz-api/src/groups.rs`, and Swift boundaries**:
   - `olaz-api/src/groups.rs` adds `create_group`, `upload_group_avatar` (multipart `POST /api/group/upavatar` on service `"file"` over `olaz_net::SessionClient::post_multipart`), `rename_group`, `invite_group_members`, `kick_group_members`, `leave_group`, `set_group_admin`, `change_group_owner`, `set_group_member_blocked`, `fetch_group_pending`, `review_group_pending`, `update_group_settings`, `fetch_group_link`, and `set_group_link`, preserving exact Swift UID cleaning rules (`clean_group_member_ids` vs `strip_user_prefix`).
   - Swift keeps `GroupAvatarImage` JPEG encoding (passing `{ jpeg: Vec<u8>, side: i64 }` into `create_group`), create-sheet validation helpers (`isValidName`, `clampedName`), and `navigationRequest` (set directly on `GroupCreateOutcome::Created { id, .. }` without the 30x100 ms polling loop since metadata is applied in core). Admin/link error cards emit `HostCall::ShowCard` (U6); error diagnostics emit `Effect::EngineLog`.
5. **User-approved bug fixes (`user-decisions` item 7, fixes 1–3 only, via `known-diffs.jsonl`)**:
   - **7.1**: Created groups persist (SQLite conversation row + `cachedGroups` pref) even when `/api/group/getmg-v2` returns an empty `gridInfoMap` (`reason`: `"user-decisions item 7.1 (25/11): ..."`).
   - **7.2**: `"Chưa thêm được …"` notice in `invite` lists rejected names in invite order (deduplicated) rather than `Set` order; rejected ids the server returns that were not invited follow in response order, so none is dropped (`rejected_in_invite_order`).
   - **7.3**: `mention_candidates` preserves member-list order (deduplicated) and excludes self by normalized UID (`olaz_wire::ids::normalize_contact_uid`) (`reason`: `"user-decisions item 7.3 (25/11): ..."`).
6. **Module isolation**:
   - Keep U10 code in dedicated modules (`olaz-wire/src/group_events.rs`, `olaz-api/src/groups.rs`, `olaz-core/src/groups.rs`, `olaz-core/src/reduce/groups.rs`, `olaz-ffi/src/groups.rs`) with minimal wiring in `input.rs`, `effect.rs`, `runner.rs`, `state.rs`, `changes.rs`, `actor.rs`, and `reduce/transport.rs` to keep upcoming merges from `main` (U7, U16, U9) small.
7. **Live alias resolution in mention candidates (merged from `main` 7442420, beta.7)**:
   - `main` made Swift `mentionCandidates` map each cached member through `cachedAliases[normalizeContactUid(id)]` before the query filter, so a saved or removed alias shows up in `@`-mention suggestions at once. U10 moved that path to core, so `filter_mention_candidates` takes `contacts.aliases` and does the same: non-empty alias replaces the name (never for `@All`), matching and filtering use the resolved name, and `groups.member_cache` keeps the server names. `load_group_members` returns the same alias-resolved list on its mention path (cached or freshly fetched profiles), since Swift `loadGroupMembers` called `mentionCandidates(in:query: "")`, so the inspector member list shows aliases too; its fallback path names members through `lookup_person_info`. Covered by `reduce::groups::tests::mention_candidates_resolve_live_aliases_for_names_and_query`, `load_group_members_resolves_live_aliases_on_both_mention_paths` and Swift `CoreContactsMirrorTests.aliasEntryPointVisibilityAndPropagationAcrossChatListHeaderAndMentions`; recorded cases seed no aliases, so no case or known-diff changes.
Consequences:
- All 14 `groups.jsonl` cases replay in `olaz-core` (`"groups"` removed from `PENDING_DOMAINS`). Only fix 7.1 shows in the recordings (8 `known-diffs.jsonl` lines); 7.2 and 7.3 do not change any recorded case and are covered by unit tests in `reduce/groups.rs`. `ZaloEngine` group files reduce to thin Swift mirrors over `CoreEngine`.

## ADR-031: Media upload/download orchestration & shared media in `olaz-core` (U15)
Status: accepted (2026-11-27)
Context: After U8 (forward), U11 (cloud), and U13 (stickers/composer), `ZaloEngine+Composer.swift`, `ZaloEngine+Media.swift`, and `ZaloEngine+SharedMedia.swift` still owned outgoing media/file send orchestration (`sendMedia`, `sendFiles`, `validateOutgoingFile`, optimistic file send/rollback, `recordUploadedMessage`), media/file download resolution (`MediaResolver` 3-slot LIFO single-flight + 30 s `Unavailable` TTL cache, candidate extraction, scheme/local-file/fallback loop, `ChatFileResolver` filename sanitization & error mapping, `downloadedFilePaths` / `fileDownloadKey` / `rememberedDownloadedFile`), and shared media pagination (`sharedMedia`, SQLite keyset pagination + in-memory fallback) on `@MainActor`. Media file bytes, macOS security-scoped bookmarks, ImageIO/AVFoundation metadata/posters, and `MediaLoader` / `CloudFiles.stage` / `saveToDownloads` stay in Swift.
Decision:
1. **Isolated U15 modules (`olaz-store`, `olaz-core`, `olaz-ffi`)**:
   - `olaz-store`: no U15 change. The core reuses the existing `Store::shared_media_raw(conv_id, kind_tags, after_cursor, limit)` (newest-first keyset pagination: `ts_ms DESC, id DESC`, cursor `"<ts_ms>|<id>"`, clamped limit `1..=200`, `fetch_limit = limit + 1`), which returns raw JSON rows; `runner.rs` decodes them into `ChatMessage` items.
   - `olaz-core` (`media.rs`, `reduce/media.rs`): owns `MediaState` (`settled` verdict cache with 30 s TTL for `Unavailable` and permanent entries for `File`/`Expired`/`Unsupported`, 2000-entry prune, 3-slot LIFO single-flight queue, `downloaded_file_paths`, and in-flight upload/resolve state machines) plus pure helpers (`validate_outgoing_file`, `sanitized_file_name`, `file_download_key`, `file_load_error_is_permanent_gone`, `file_load_error_user_message`, `stable_hash_fnv1a64`, `extract_media_candidates`, `shared_media_memory`).
   - `olaz-ffi` (`core.rs`, `media_core.rs`): exports typed `CoreEngine` commands (`send_media_core`, `send_files_core`, `resolve_media_core(request_token)`, `cancel_media_resolve`, `resolve_file_core`, `shared_media_core`, `remember_downloaded_file`, `forget_downloaded_file`, `seed_downloaded_file_paths`, `seed_media_cloud_file_limit`, `reset_media`), pure free helpers (`media_file_download_key`, `media_sanitized_file_name`, `media_validate_outgoing_file_probe`, `media_file_load_error_*`), `CoreChangesRecord.downloaded_file_paths`, and `CoreHost` callbacks (incl. `media_now_ms`). The shared-media store-error case is a recorder seam answered in Swift; the core has no test-only switch.
   - Shared files (`state.rs`, `changes.rs`, `input.rs`, `effect.rs`, `actor.rs`, `runner.rs`, `reduce/mod.rs`) receive minimal delegation hooks to keep merges with U7/U9/U16 small.
2. **Zero media bytes cross FFI**:
   - Outgoing sends pass only paths and metadata over FFI. Swift's `read_outgoing_file` host callback reads file bytes into a per-`op_id` Swift buffer (with security-scoped resource handling) and returns metadata (`exists`, `is_dir`, `readable`, `size`, `media_type`); `image_dimensions`, `video_metadata`, `upload_photo`, `upload_video`, and `upload_file` consume the staged buffer by `op_id` and drop it on `release_outgoing_file`.
   - Incoming `resolve_media` / `resolve_file` pass only URLs, cache paths, `hash_prefix`, `force`, and error classes across FFI; Swift executes `MediaLoader` + container sniffing + `MediaCache` / `CloudFiles.stage` + `VideoPoster` and returns local paths or typed error kinds.
3. **Concurrent `runtime.spawn` execution for all U15 host I/O**:
   - All U15 I/O host calls (`read_outgoing_file`, `image_dimensions`, `video_metadata`, `upload_photo`, `upload_video`, `upload_file`, `media_cache_lookup`, `check_local_file`, `loader_fetch_media`, `video_poster`, `loader_fetch_file`, `stage_file`, `file_exists`) execute on `self.runtime.spawn(...)` in `runner.rs` (never on the serial `HostWorker`), preserving 3-way concurrent `resolve_media` execution and preventing deadlocks when U11's `CloudResolveMedia`/`CloudResolveFile` (on `HostWorker`) delegate to `engine.resolveMedia`/`resolveFile`.
   - Existing U8 (`SendMedia`, `SendFiles`, `ResolveMedia`, `ResolveFile`) and U11 (`CloudResolveMedia`, `CloudResolveFile`) `HostCall` variants remain untouched so `forward.jsonl` and `cloud.jsonl` stay green.
4. **User-approved E2EE media fixes (`known-diffs.jsonl`, user-decisions item 19)**:
   - Cold-start `send_files` and `send_media` load persisted `e2eeThreadsV1` before deciding E2EE on 1-1 chats (groups stay non-E2EE).
   - `send_media` on 1-1 E2EE threads encrypts photos (cmd `16004`, `/api/e2ee/pc/message/photo`) and videos (cmd `16012`, `/api/e2ee/pc/message/forward` with E2EE-only `16005` fallback) and fails closed if no peer Signal session can be established; `forward_photo_into_e2ee` inherits `send_media`'s E2EE photo path.
   - Official reference, Zalo PC 26.11.10 (zpw_ver 695), `pc-dist/compact-app-pc.cfeba43a9a8e4e40dda3.js` (character offsets): endpoint table `p(16004,"/api/e2ee/pc/message/photo")` @ 2976150, `p(16005,"/api/e2ee/pc/message/file")` @ 2976188, `p(16012,"/api/e2ee/pc/message/forward")` @ 2976265, group photo `16104` @ 2976822; `buildSendChunksInfo` (per-part `isE2EE` / `eeType`) @ 3957850; `generateThumb` @ 12485239; `_rebuildFileAsync` (key bundle `[desc, params, thumbKey, normalKey, hdKey, rawKey, oriKey, ...mentions]`) @ 12486016, called per device from the `encryptSendMsg` loop @ 12488524; `sendMsgE2ee("photo", ..., t ? 16104 : 16004)` @ 12501423, `sendMsgE2ee("forward", ..., I ? 16112 : 16012)` @ 12497902, file rebuild `sendMsgE2ee(s ? "photo" : "file", ...)` @ 12489262; `sendMsgE2ee` itself @ 15070225. The same comments sit on `uploadAndSendE2EEPhoto` / `uploadAndSendE2EEVideo`.
5. **PR #49 review fixes**:
   - The staged outgoing file is released only when a `send_media` / `send_files` op ends (or on `reset_media`), never between files: host effects run as separate spawned tasks, so a mid-op release could drop the next file's bytes. Swift uploads fail when nothing is staged.
   - `resolve_media` takes a host `request_token`; Swift sends `cancel_media_resolve(token)` from `withTaskCancellationHandler`, and the core drops a still-queued flight nobody else waits on (old `MediaResolver` behavior). A running flight still settles its genuine verdict. A cancel that reaches the core before its request is kept in a bounded set (`MEDIA_CANCELLED_TOKENS_CAP` = 256), and that request then completes `Unavailable` without queuing.
   - The cold-start E2EE thread load carries the core session uid and returns `Option`: `None` fails the send closed with the generic text and leaves `e2ee_threads_loaded` false; a load whose op was drained (logout) is ignored.
   - Each file's optimistic and sent rows are stamped with the host clock (`media_now_ms`, Swift `nowMs()`) at that file's read and upload-done steps, as old Swift did per file.
6. **E2EE photo/video failure reason (user-decisions item 25, 30/11)**: photo and video uploads report the typed `UploadFileError` (`Session { code, message }` / `Network` / `Other`, no raw text for `Other`). For E2EE sends the core keeps `e2ee_media_failure_text`: the session message (e.g. "Chưa có phiên mã hóa đầu cuối với người nhận."), the expired-session text or the network text. That text ends the send the way `send_files`' `last_failure` does: as the `Failed` text when nothing went out, or as a card with `Done` after a partial send. Non-E2EE causes and failures without a specific text keep "Không gửi được. Hãy thử lại.". Photo/video failure log lines carry shapes only (code, message length). `known-diffs.jsonl`: `send_media_photo_e2ee_1to1` / `send_media_video_e2ee_1to1` `final.results.3.text` now read the specific reason (item 25).
   - Other pre-existing Swift behaviors (`videoThumb` poster fallback, `sharedMedia` SQLite vs memory fallback) are preserved verbatim across all 15 scenarios in `rust/crates/olaz-core/cases/media.jsonl`.
Consequences:
- Media upload/download orchestration, single-flight caching, file validation, downloaded-file tracking, and shared-media pagination live in `olaz-core` (over `olaz-store`'s existing `shared_media_raw`) with Swift reduced to thin platform-I/O host adapters (`ImageIO`, `AVFoundation`, `FileManager`, `MediaLoader`, `CloudFiles`, `uploadAndSend*`).
- All 15 `media.jsonl` cases pass (with item 19 `known-diffs` for `send_files_e2ee_detection`, `send_media_photo_e2ee_1to1`, `send_media_video_e2ee_1to1`, and `forward_photo_into_e2ee`).

## ADR-032: Notifications, mutes, reminder watch, card actions & group invite by link in `olaz-core` (U16)
Status: accepted (2026-11-27)
Context: Notifications settings, per-conversation timed/indefinite mutes, incoming notification banner decisions (with avatar/title fallback chains and profile fetch), reminder watch waiters (15 s timer with early wake), reminder response/responders, suggested stickers on cards, contact-card state/profile, friend request prep/submit, alias save/clear, and group invite preview/join-by-link lived in Swift (`ZaloEngine+Notifications.swift`, `ZaloEngine+CardActions.swift`, `ZaloEngine.swift`, `NativeNotifier.swift`). Two behavioral bugs were approved for fixing during the port (`user-decisions` item 16): (16.1) failed `setmute` API calls mutated local mute state and persisted to SQLite instead of preserving previous state and showing an error card; (16.2) `joinGroupByLink` collapsed server error codes into a single generic failure instead of matching the official client's error code mapping (178 already, 240 pending, and per-code `lang-vi` messages).
Decision:
1. **Core ownership (`olaz-api`, `olaz-net`, `olaz-core`, `olaz-ffi`)**:
   - `olaz-net` adds `decode_response_unchecked` / `SessionClient::get_unchecked` so `join_group_by_link` can inspect both `error_code` and `data` (e.g. code `178` carrying `data.groupId`).
   - `olaz-api/src/notify.rs` owns `set_mute`, `send_friend_request` (preserving `reqsrc: 30`), `set_alias`, `fetch_group_info_by_link`, `join_group_by_link`, `fetch_reminder_detail`, `respond_reminder`, and `fetch_reminder_responders` (reusing `olaz-api/src/stickers.rs::suggest_stickers` after U13 merged).
   - `olaz-core` (`notify.rs`, `reduce/notify.rs`) owns `NotifyState` (`NotificationSettingsSnapshot` with `IndexMap<String, MuteInfo>`, defaults matching Swift, SQLite persistence via `notifEnabled`, `notifSound`, `mutedThreads`, `aliases`, `cachedProfiles`), pure `policy` helpers (`should_suppress`, `refuses_reply`, `newly_hidden`, `body`), incoming batch banner decision with `HostCall::NotifyBanner` (coalesced across FFI via `HostJob::NotifyBanners` in `SessionEffectRunner` to avoid per-banner actor hops on bursts, plus zero-clone `IncomingBurstIndex` lookup for bursts > 2 messages), reminder watch waiters with explicit 15 s timer effects (`StartReminderWatchTimer` / `CancelReminderWatchTimer` / `FireReminderWatchTimer`), and all card/invite/reminder/alias/contact actions.
   - `olaz-ffi` (`notify.rs`, `core.rs`) exposes `CoreEngine` U16 methods, pure `NotificationPolicy` UniFFI functions, `CoreChangesRecord` mirrors (`notification_settings`, `aliases`), and `CoreHost` callbacks (`notify_banners`, `request_notif_auth`, `start_call`, `send_category_sticker`, `refresh_contacts`, `arm_reminder_watch_timer`, `cancel_reminder_watch_timer`), unifying `CardActionOutcomeRecord` with U13's full enum.
2. **No timezone offset in core**:
   - `olaz-core` never takes `tz_offset_secs` / `utc_offset_secs`. `active_mutes` and `is_active` compare `start_time + duration` against `now_ms`. Local calendar formatting (`description`, `statusText`) and computing the `until8AM` duration remain in Swift using `Calendar`.
3. **User-approved bug fixes (`known-diffs.jsonl`)**:
   - **Item 16.1 (`notify/mute`)**: `mute_conversation` and `unmute_conversation` mutate `mutes` and persist `notifEnabled`/`notifSound`/`mutedThreads` only after `POST /api/social/profile/setmute` succeeds; on failure, previous state is preserved, no store write runs, and `HostCall::ShowCard("Có lỗi xảy ra")` is emitted.
   - **Item 16.2 (`notify/join_error_codes`)**: `join_group_by_link` maps `178` → `Already` (falling back to the command's `preview_group_id` when `data.groupId` is absent), `240` → `Pending`, `227`/`228`/`177`/`257`/`259`/`166`/`280`/`281`/`282`/`283`/`284`/`285`/`286`/`833` → exact official `lang-vi` strings, unknown codes → `"Vào nhóm không thành công. (<code>)"`, and transport errors without a code → `"Vào nhóm không thành công."`.
4. **Temporary cross-unit bridges**:
   - Read-only `// U7:` pin reminder refs (`sync_pin_reminder_refs`) and `// U9:` contact refresh (`HostCall::RefreshContacts`) remain bridged until U7 and U9 merge.
   - `ZaloEngineCoreHost.notifyIncomingMessages` schedules `notifyIncomingBatchMessages` asynchronously via `trackNotificationTask` on `@MainActor` so the serial `host_worker` never deadlocks waiting on `flush_host()`.
Consequences:
- All 14 ported `olaz-core` case domains pass (`notify` 11/11 with only approved 16.1 & 16.2 `known-diffs`, 214/214 cases total across 14 domains).

## ADR-033: Legacy Swift protocol removal (beta.9)
Status: accepted (2026-11-30). The inventory below was written first (base `main` 4ec4d10, beta.8) and approved with the decisions in "Decisions taken"; "What landed" records the result and where it differs from the plan. Ticket: `rust-core-plan/legacy-removal`.

Context: after U1b–U16 every domain's state and logic lives in `olaz-core`, and almost every endpoint has a typed twin in `olaz-api`. The Swift protocol layer is still in the tree: `ZaloAPIService*.swift` (13 files, 4,635 lines) and `ZaloWireParser*.swift` (3 files, 1,563 lines), plus engine code that only the pre-port path used. Rule for this work: no behavior change in the app, every recorded case replays, no new known-diffs.

### Method
- Callers: every `func` / `static let` / type declared in the 16 files, matched as `name(` or `.name` in `Sources/Olaz` and `Tests` (comments and the declaration excluded). Each call site was mapped to its enclosing function. Ambiguous names (`list`, `from`, `payload`, `label`, `value`, `settings`) were checked by hand.
- Live vs test-only: a name-based reachability pass over all Swift functions. Roots: everything outside `ZaloRuntime/` (views, shell, app, JS bridge), the `CoreHost` / `WsListener` / `QrListener` / `MediaProgress` / `MediaPublishHook` callback methods Rust calls into, and references outside any function body. It is conservative: a name shared with a live function counts as live.
- Rust twin: the same endpoint path literal in `olaz-api` / `olaz-core` / `olaz-net`, or the same function name in `olaz-wire`.
- The scripts and their raw output are not committed (scratch). They can be re-run on request.

### Main finding: the no-core fallbacks
Most remaining live-looking callers of `ZaloAPIService` are not live. They sit in the Swift branch that runs when `coreLifecycle.core == nil`: there are 75 `if let core = coreLifecycle.core { … core path …; return }` (or `guard … else`) sites in 13 engine files, and at least 63 of them are followed by the pre-port Swift implementation. These branches hold about 1,500–1,800 lines (largest: `ZaloEngine+Chat.swift` 388, `ZaloEngine.swift` 376, `+MessageActions` 219 plus `forward`, `+Cloud` 184, `+Search` 143). `core` is nil only before `start()` installs the engine and after `shutdown()`. Views reach these actions only after `phase == .ready`, which needs the core, so the app never runs them. Only unit tests that build a `ZaloEngine` without `start()` do (`AutoDeleteTests`, `MessageSelectionTests`, `TypingIndicatorTests`, `HistoryFreshnessTests`, `ConversationActionTests`, `MediaViewerTests`, `GifTests`, parts of `FeatureFixesTests`, `NativeProtocolTests`, `Stage4FeaturesTests`, `PollTests`). Recorder tests call `start()` and run the core path, so check 6 of the gate does not depend on the fallbacks. Helpers and state reachable only from a fallback die with it (for example `showDeleteUndo`, `commitPendingDelete`, `pendingDeletedMessages`, `resolveServerAndClientIds`, `findServerMsgId`, `mutateReactions`, `pinTopicParams`).

### Counts (217 functions in the 16 files; 36 types and constants listed separately)
| Class | Functions | Of which |
|---|---|---|
| Dead | 71 | 37 with no caller at all; 34 called only by tests |
| Duplicate of a named `olaz-api` / `olaz-wire` function | 79 | 31 reached only from no-core fallbacks or `EngineProbe`; 25 live, to route to Rust; 11 already thin `CoreApi` wrappers; 12 small pure helpers (ids, labels, cipher checks) |
| Live, no Rust equivalent | 67 | 39 kept in Swift (uploads, calls); 26 to port (privacy, quick messages, report, group note, GIF); 2 UI helpers (`preferredName`, `QuickMessage.matches`) |

### Inventory: `ZaloAPIService.swift` (2,638 lines)
| Symbols | Callers on `main` | Class | Rust twin | Action |
|---|---|---|---|---|
| `fetchSentFriendRequests`, `fetchReceivedFriendRequests`, `normalizePhoneForLookup`, `sendFriendRequestAPI`, `updatePinnedConversation`, `updateArchivedChat`, `updateConversationLabels`, `setHiddenConversationAPI`, `deleteConversationAPI`, `setMuteAPI`, `suggestStickersAPI`, `sendStickerAPI`, `createGroupAPI`, `fetchGroupLinkDetail`, `joinGroupByLink`, `fetchPollDetail`, `createPollAPI`, `votePollAPI`, `addPollOptionAPI`, `lockPollAPI`, `sharePollAPI`, `createReminderAPI`, `fetchReminderDetail`, `respondReminderAPI` | none | dead | `conversations::{fetch_sent_friend_requests, fetch_received_friend_requests, update_pinned_conversation, update_archived_chat, update_conversation_labels, set_hidden_conversation, delete_conversation}`, `contacts::{normalize_phone_for_lookup, send_friend_request}`, `notify::{set_mute, fetch_group_info_by_link, join_group_by_link, fetch_reminder_detail, respond_reminder}`, `stickers::{suggest_stickers, send_sticker}`, `groups::create_group`, `group_polls::{fetch_poll_detail, create_poll_api, vote_poll_api, add_poll_option_api, lock_poll_api, share_poll_api}`, `reminders::create_reminder` | delete |
| `fetchGroupCloudFirstLogin` (`/api/cm/mget`) | none | dead | none | delete |
| `receivedFriendRequestRows` | `FriendRequestListTests` | dead (test-only) | `conversations::received_friend_request_rows` | delete with its test |
| `sendTextAPI`, `setUnreadMarkAPI`, `sendSeenAPI`, `sendTypingAPI`, `sendReactionAPI`, `recallMessageAPI`, `deleteMessageForMeAPI`, `sendContactCardAPI` | fallbacks in `+Chat` (`sendText`, `markRead`, `notifyTyping`, `performReact`), `+MessageActions` (`performRecall`, `commitPendingDelete`, `forward`), `+Cloud` (`cloudDelete`); `EngineProbe` | duplicate (thin `CoreApi` wrappers) | `CoreApi` `send_text`, `set_unread_mark`, `send_seen`, `send_typing`, `send_reaction`, `recall_message`, `delete_message_for_me`, `send_contact_card` | delete with the fallbacks; `EngineProbe` calls `CoreApi` |
| `fetchBoardPins`, `pinBoardMessage`, `unpinBoardTopic` | fallbacks in `+MessageActions` (`pin`, `unpin`, `refreshBoardPins`); `EngineProbe` | duplicate | `pins::{fetch_board_pins, pin_board_message, unpin_board_topic}` | delete with the fallbacks |
| `fetchFriends`, `fetchChatFromPolling`, `fetchPinnedConversations`, `fetchArchivedChats`, `fetchConversationLabels`, `fetchMuteList` | `EngineProbe` (`runAudit`, `runSelfTestCloud`); `RustCoreBridgeTests` | duplicate (thin `CoreApi` wrappers) | `CoreApi` methods of the same names | delete; probe calls `CoreApi` |
| `fetchStickerCategories`, `fetchStickerCategoryDetail`, `searchStickersAPI` | `EngineProbe.runAudit` | duplicate (Swift implementation) | `stickers::{fetch_sticker_categories, fetch_sticker_category_detail, search_stickers}` | delete; probe reads the counts from the core |
| `decryptGlobalIds`, `encryptGlobalIds` | `+Transfer`, `+CallHook`, `+Core` (E2EE host), `ZaloEngine.loadLocalAccountState`, `+Chat` fallback, probe | duplicate (wrapper + Swift uid/gid cache) | `global_ids::{decrypt_global_ids, encrypt_global_ids}` | keep as thin wrappers for the Swift hosts (phone sync, calls, E2EE host) |
| `fetchGroupsList`, `fetchProfiles`, `fetchAliases`, `fetchPreloadConversations`, `fetchHistoryPage`, `fetchHistory`, `currentSnapshot` | `+Transfer` (phone sync), `+GroupCall`, `+CallHook`, `+Chat.reactors`, fallback `resolveServerAndClientIds`, probe | duplicate (thin wrappers) / Swift session data | `CoreApi` methods of the same names | callers use `CoreApi` directly; keep `currentSnapshot` |
| `e2eeMsgVersion`, `e2eeMsgCompatVersion`, `buildE2EEExtJSON`, `buildE2EEListParamEntry`, `buildE2EEMessageRequestPayload`, `extractE2EESendResponse`, `sendE2EEMessageAPI` | E2EE host bridge (`+Core` `hostSendE2EEText` / `Sticker` / `ContactCard`), `+Chat.resendE2EEMessage`, `+Media` E2EE video, `+Chat` fallback, `NativeProtocolTests`, `FeatureFixesTests` | duplicate, live | `e2ee::{build_e2ee_ext_json, build_e2ee_list_param_entry, build_e2ee_message_request_payload, extract_e2ee_send_response, send_e2ee_message}` (`CoreApi.sendE2eeMessage` exists but has no `msgType`) | route: Swift still encrypts (JS/Signal), Rust builds and posts; add `msg_type` and export the list-param builder |
| `buildFileMsgParamsJSON`, `appendE2EESession`, `buildE2EEFileListParamEntry`, `buildPhotoChunkUploadSpec`, `firstUploadURL`, `photoUploadURLKeys`, `e2eePhotoUploadShape`, `buildPhotoMsgParamsJSON`, `buildE2EEPhotoListParamEntry`, `makeE2EEPhotoThumbnailJPEG`, `buildAsyncFileMsgPayload`, `mimeType`, `extractUploadedMsgId`, `uploadFileChunks`, `uploadAndSendPhoto`, `uploadAndSendE2EEPhoto`, `uploadAndSendFile`, `uploadAndSendE2EEFile` | `+MediaHost` (`hostMediaUploadPhoto`, `hostMediaUploadFile`), `+Media` video, probe, tests | live, no Rust twin | none (HTTP already goes through `CoreHttp`) | keep in Swift (ADR-031: uploads are host calls); move to a media-upload file |
| `sendVoiceCallSignal`, `parseNoisedCallIdsResponse`, `resolveNoisedCallIds`, `ZaloVoiceCallProtocol` (`SignalRequestSpec`, `compact`, `isTruthyExtendData`, `buildSignalRequest`, `buildInitJSON`, `buildMakeCallJSON`, `buildRecvSignalJSON`, `buildControlJSON`) | `+CallHook`, `+GroupCall`, `NativeProtocolTests`, `FeatureFixesTests` | live, no Rust twin (`/api/voicecall/*`, `/api/znoise`) | none | keep in Swift (calls stay Swift); move next to `CallBridge` |
| `SendMessageResult`, `UploadedMediaResult`, `ZaloSessionSnapshot`, `ZaloPollQueueCursor`, `ZaloPollState`, `ZaloHistoryPage` | host-call results, persisted transport cursors, phone sync | types | `SendResultRecord`, `PollStateRecord`, `HistoryRecord` | keep the host and Codable types, move to a models file; drop `ZaloHistoryPage` once `fetchHistory` is inlined |

### Inventory: `ZaloAPIService+*.swift` (1,997 lines)
| File | Symbols | Callers on `main` | Class | Rust twin | Action |
|---|---|---|---|---|---|
| `+AutoDelete` (65) | `AutoDelete.options`, `label`, `remaining` | `ChatInspector`, `MessageBubble` | UI helpers (`label`, `remaining` duplicate) | `autodelete::{auto_delete_label, auto_delete_remaining}` | keep as UI formatters (decision C) |
| | `settings(from:)`, `updatePayload`, `fetchAutoDeleteAPI`, `updateAutoDeleteAPI` | fallback in `loadAutoDelete` / `setAutoDelete`; `AutoDeleteTests` | duplicate, fallback-only / test-only | `autodelete::{parse_auto_delete_settings, build_update_auto_delete_payload, fetch_auto_delete, update_auto_delete}` | delete |
| `+Block` (29) | `BlockedUser` | `ZaloEngine` mirror, views | type | `BlockedUserRecord` | keep |
| | `page(from:)`, `blockPayload` | `BlockTests` | dead (test-only) | `contacts::{parse_blocked_users_page, build_fid_imei_payload}` | delete |
| `+Cloud` (336) | whole file: `ZaloCloudServerSnapshot`, `parseCloudUsageSnapshot`, `sumOtherFamilyUsage`, `resolvePlanName`, `fetchCloudViewerKey`, `zCloudGet`, `fetchCloudServerSnapshot` | fallback in `performRefreshCloud`; `FeatureFixesTests` | duplicate, fallback-only | `cloud::{parse_cloud_usage_snapshot, fetch_cloud_viewer_key, zcloud_get, fetch_cloud_server_snapshot}` | delete the file with the `+Cloud` fallbacks |
| `+Features` (168) | whole file: `FeatureGETRequestSpec`, `HiddenConversationsSnapshot`, `hiddenPinMD5Hex`, `buildPinBoardItemRequest`, `buildFetchHiddenConversationsRequest`, `parseHiddenConversationsResponse`, `buildUpdateHiddenPinRequest`, `buildResetHiddenPinRequest`, `buildFetchReminderRespondersRequest`, `pinBoardItemAPI`, `fetchHiddenConversationsAPI`, `updateHiddenPinAPI`, `resetHiddenPinAPI`, `fetchReminderRespondersAPI` | `Stage4FeaturesTests`, test-only `applyServerHiddenConversations` | dead (test-only) | `conversations::{fetch_hidden_conversations, parse_hidden_conversations_response, update_hidden_pin, reset_hidden_pin}`, `group_polls::{build_pin_board_item_request, pin_board_item_api}`, `notify::fetch_reminder_responders` | delete the file and the tests |
| `+Gif` (91) | `GifItem`, `from`, `list`, `searchGifAPI`, `sendGifAPI`, `ZaloEngine.searchGifs`, `sendGif` | `GifPicker` | live, no Rust twin (`/api/message/giphy/*`, `/api/{message,group}/gif`) | none | port endpoints and parser to `olaz-api` (decision D); `GifItem` stays as the view model |
| `+GroupAdmin` (101) | `GroupPendingMember`, `GroupLink` | `GroupAdminSheets`, `+GroupAdmin` mirror | types | `GroupPendingMemberRecord`, `GroupLinkRecord` | keep, move to models |
| | `GroupPendingMember.list`, `GroupLink.from`, `membersPayload` | `GroupAdminTests` | dead (test-only) | `groups::{parse_group_pending_members, parse_group_link, build_group_members_payload}` | delete |
| | `groupCall`, `setGroupAdminAPI`, `changeGroupOwnerAPI`, `setGroupMemberBlockedAPI`, `fetchGroupPendingAPI`, `reviewGroupPendingAPI`, `fetchGroupLinkAPI`, `setGroupLinkAPI`, `updateGroupSettingsAPI` | none | dead | `groups::{set_group_admin, change_group_owner, set_group_member_blocked, fetch_group_pending, review_group_pending, fetch_group_link, set_group_link, update_group_settings}` | delete |
| `+GroupMgmt` (244) | whole file: `GroupMgmtRequestSpec`, `GroupAvatarUploadSpec`, `cleanGroupMemberIds`, `buildUploadGroupAvatarRequest`, `buildRenameGroupRequest`, `buildInviteGroupMembersRequest`, `buildKickGroupMembersRequest`, `buildLeaveGroupRequest`, `uploadGroupAvatarAPI`, `renameGroupAPI`, `inviteGroupMembersAPI`, `kickGroupMembersAPI`, `leaveGroupAPI`, `fetchGroupDetailAPI` | `GroupMgmtAndSearchTests` (none for `fetchGroupDetailAPI`) | dead (test-only) | `groups::{clean_group_member_ids, build_upload_group_avatar_request, build_rename_group_request, build_invite_group_members_request, build_kick_group_members_request, build_leave_group_request, upload_group_avatar, rename_group, invite_group_members, kick_group_members, leave_group, fetch_group_detail}` | delete the file and the tests |
| `+GroupNote` (38) | `GroupNote.payload`, `createGroupNoteAPI`, `ZaloEngine.createGroupNote` | `GroupNoteSheet` | live, no Rust twin (`reminders::build_create_reminder_request` posts the same `/api/board/topic/createv2` for a reminder; the note payload differs: `startTime -1`, no emoji, `src -1`, `pinAct` from the sheet) | none | port to `olaz-api` (decision D) |
| `+Media` (735) | `UploadedVideoResult`, `VideoUploadRequestSpec`, `VideoForwardRequestSpec`, `videoMimeType`, `buildVideoChunkUploadSpec`, `buildVideoThumbUploadSpec`, `buildMultipartSpec`, `buildVideoMsgInfoJSON`, `buildVideoForwardSpec`, `buildVideoAsyncFileMsgSpec`, `uploadChunkedMultipart`, `buildE2EEVideoParamsJSON`, `buildE2EEVideoForwardListParamEntry`, `uploadAndSendE2EEVideo`, `uploadAndSendVideo` | `+MediaHost.hostMediaUploadVideo`, `MediaSendAndTypingTests`, `E2EETests` | live, no Rust twin | none | keep in Swift (ADR-031, decision A) |
| `+Privacy` (54) | `PrivacyKey`, `value`, `fetchPrivacyAPI`, `updatePrivacyAPI`, `loadPrivacy`, `setPrivacy` | `SettingsWindow` | live, no Rust twin (`/api/setting/me`, `/api/setting/update`) | none | port to `olaz-api` (decision D); `PrivacyKey` stays for its titles |
| `+QuickMessage` (87) | `QuickMessage`, `list`, `payload`, `matches`, 4 `*QuickMessageAPI`, `loadQuickMessages`, `saveQuickMessage`, `deleteQuickMessage` | `SettingsWindow`, `ChatView`, `ChatComposer` | live, no Rust twin (`/api/quickmessage/*`) | none | port endpoints and parser (decision D); `matches` stays (composer filter) |
| `+Report` (49) | `ReportReason`, `payload`, `reportAPI`, `ZaloEngine.report` | `ReportSheet` | live, no Rust twin (`/api/social/profile/reportabuse`) | none | port (decision D); `ReportReason` stays for its labels |

### Inventory: `ZaloWireParser*.swift` (1,563 lines)
| Symbols | Callers on `main` | Class | Rust twin (`olaz-wire`) | Action |
|---|---|---|---|---|
| `normalizeThreadIdFromList`, `sortReactionEventsChronologically` | none | dead | (none needed) | delete |
| `groupEventNotice`, `groupEventNoticeActs` (`+GroupEvents`) | `GroupEventNoticeTests` | dead (test-only) | `group_events` (`groupEventNoticeFfi`) | delete the file and the test |
| `extractBatchEventsAsync`, `historyEventsAsync` (`+Rust`) | `RustCoreCutoverTests` | dead (test-only) | `parseWireBatch`, `HistoryBatch.events` | delete |
| `extractBatchEvents`, `rustExtractBatchEvents`, `rustBatchInput`, `rustParseBatch`, `RustBatchInput`, `collectUids`, `uidKeys` | `EngineProbe.runAudit`, `NativeProtocolTests`, `E2EETests`, `RustCorePerf` | duplicate (already Rust-backed adapter) | `batch` (`parseWireBatch`) | probe and tests call `parseWireBatch`; delete |
| `parsedEvents(from:)`, `wireEvents(from:)`, `ParsedWireEvent` | `ZaloWebSocket.onWireEvents`, `+Core.onParsedEventsReceived`, `ZaloEngine` remote-apply core paths | FFI adapters | `WireEvent` | keep, move to a models file |
| `reactionSpec`, `reactionIcon`, `reactionClientMsgType` | fallbacks in `+Chat.performReact`, `ZaloEngine.mutateReactions` (fallback-only), `+Pins.pinTopicParams` (fallback-only); `FeatureFixesTests` | duplicate, fallback-only | `message::{reaction_spec, reaction_icon, reaction_client_msg_type}` | delete with the fallbacks |
| `decodeStoredMessage`, `encodeChatMessage`, `serializeKind` | fallbacks (`+Chat`, `+AutoDelete`, `+MessageActions`, `ZaloEngine` remote apply), `ZaloPhoneSync.buildChatMessage`, many tests and recorder snapshots | duplicate, live in phone sync | `codec::{decode_stored_message, encode_chat_message}` (`CoreStore.saveChatMessages`, `messageChat`) | route phone sync to `ChatMessageRecord` + `CoreStore`; tests use the same; delete |
| `parseWireMessage` and its helpers `videoDurationSeconds`, `voiceDurationSeconds`, `uniqueNonEmptyStrings`, `normalizedFileName`, `normalizeTimestampMs`, `optionalTimestampMs`, `doubleValue`, `firstNonEmpty` (~750 lines) | `ZaloPhoneSync.buildChatMessage`, `ZaloWebKitMigrator` (`parseZdbMessageRow`, `migrateBootstrapIfNeeded`), 20+ tests | duplicate, live in Swift-kept hosts | `message` / `parseWireEvent` | decision B |
| `zdbMsgType`, `previewLabel` | `ZaloWebKitMigrator` | duplicate, live | `message::{zdb_msg_type, preview_label}` | follows decision B |
| `extractProfilesMap` | `+Transfer`, `+Chat.reactors`, `+GroupCall`, `+CallHook` (always after `fetchProfiles`) | duplicate, live | `batch::extract_profiles_map` | route: one `CoreApi` call that returns the parsed profile map |
| `cleanGroupId`, `groupConvId`, `isGroupId`, `stripUserPrefix`, `normalizeContactUid`, `sanitizeProfileUid` | hundreds of call sites in views, engine, store helpers | duplicate, small pure helpers | `ids::*` | decision C |
| `isSignalCiphertext`, `urlHasUndecryptedSignalCipher`, `normalizedMsgType`, `stickerCDNURL` | `ZaloE2EEManager`, `ZaloSQLiteStore` repair, `ZaloPhoneSync`, `+CardActions.sendCategorySticker` (host call) | duplicate, small pure helpers | `signal::{is_signal_ciphertext, url_has_undecrypted_signal_cipher}`, `message::{normalized_msg_type, sticker_cdn_url}` | decision C |
| `preferredName` | `+Transfer`, `+Chat.reactors`, `+GroupCall`, `+CallHook`, `PersonNameTests` | live, no twin | none | keep with the id helpers |
| `ZaloJSONBox`, `ZaloJSONArrayBox` | everywhere | types | none | keep, move to a models file |

### Other Swift that became dead after U3–U16 (not in the two file families)
| Area | Symbols | Class | Action |
|---|---|---|---|
| No-core fallbacks | at least 63 sites in `ZaloEngine.swift` and `+Chat`, `+MessageActions`, `+Selection`, `+Pins`, `+Cloud`, `+Search`, `+AutoDelete`, `+Poll`, `+Core`, `+ConversationActions`, `+Conversations`, `+Contacts` (~1,500–1,800 lines plus helpers and state reachable only from them) | dead in the app, used by tests on unstarted engines | replace each with `guard let core = coreLifecycle.core else { return <neutral value> }`; delete the helpers; move tests to a started engine or delete them where a recorded case covers the behavior |
| `ZaloEngine+HistoryFreshness.swift` (68) | whole file | test-only (U4 owns `history_freshness`) | delete with `HistoryFreshnessTests` |
| `ZaloEngine` | `applyParsedEvents`, `processControlEnvelope`, `performBootstrapSync`, `refreshMentionPreviews`, `applyAccountProfile`, `conversationPreviewText` (~90) | test-only or dead | delete; tests move to the core path |
| `+Poll` | `rewatchPolls`, `refreshPoll`, `resolvePollGroupId`, `isGroupAdminOrCreator`, `normalizePollDetail`, `mapPollPinError` (~90) | test-only | delete; twins `resolvePollGroupIdFfi`, `isGroupAdminOrCreatorFfi`, `normalizePollDetailFfi`, `mapPollPin*Ffi` |
| `+Composer`, `+GroupCreate`, `+CardActions`, `+Cloud`, `+MessageActions`, `+Transfer` | `validateOutgoingFile`, `recordUploadedMessage`, `dropComposerConfirms`, `handleCompose`, `groupCreateLimits`, `refreshGroupMetadata`, `notAddedText`, `raceTimeout`, `handleCloud`, `rewatchPins`, `handleTransfer`, `handleTransferAvailability` (~200) | dead or test-only (JS-adapter era) | delete |
| `ZaloSessionClient` | `completeLogin`, `syncProfileMe`, `tryRestoreLegacyCookieSession`, `waitForQRScan`, `waitForQRConfirm` (~190) | dead since U1b (session/QR in core) | delete |
| `ZaloWebSocket` | `extractFileDoneEvents`, `highestActionId` (test-only), `sendFrame`, `setQueueCursorObserver` (dead) (~80) | duplicate of `olaz-ws` | delete |
| `ZaloPhoneSync` | `extractMobileSyncEvents`, `decompressIfNeeded` (~250, test-only) | duplicate (mobile sync events come from the core as `MobileSyncEventRecord`) | delete with their tests |
| `ZaloCrypto` | `sha256Hex` (2), `sha256HexUpper`, `randomSalt`, `encryptPassword` (dead); `decryptWSFrame`, `gcmEncrypt16`, `gcmDecrypt16`, `percentDecode`, `hexNibble`, `encodeCloudAES` (test-only) (~100) | duplicate of `olaz-crypto` | delete |
| Kept handlers | `handleContacts`, `handlePoll`, `handlePins`, `handleNotification`, `handleConversationActions`, `handleConversationExtras` | inputs of the recorder tests | keep while the recorders use them |
| To verify by hand | `NativeNotifier` (`postSendFailure`, `syncFocusState`, `playNotificationSound`, `bringAppToFront`), `CallBridge` (`handleSendToNative`, `handleInit`) | reported dead by the name pass; may be reached through delegates or selectors | check before any deletion; outside this ticket unless dead |

### Kept in Swift, with reasons
1. Media uploads, plain and E2EE (`uploadAndSend*`, the photo/file/video spec builders, ~1,700 lines): ADR-031 keeps uploads as host calls (file bytes, ImageIO/AVFoundation, CryptoKit file encryption). The HTTP already goes through Rust `CoreHttp`. Decision A.
2. Voice-call signalling (`ZaloVoiceCallProtocol`, `sendVoiceCallSignal`, `resolveNoisedCallIds`, ~650 lines): the plan keeps calls (`CallBridge`, `ZaloCall`) in Swift.
3. Phone-sync host (`ZaloPhoneSync`, `+Transfer`) and `ZaloWebKitMigrator`: the plan keeps the JSC/WASM sync host and the one-shot legacy migrator in Swift. What they parse with is decision B.
4. Global-id caches (`decryptGlobalIds` / `encryptGlobalIds`) and `currentSnapshot`: used by the Swift-kept hosts (phone sync, calls, E2EE host).
5. Small pure helpers with heavy UI use (ids, `preferredName`, `AutoDelete.label` / `remaining`, cipher checks, `normalizedMsgType`, `stickerCDNURL`): decision C.
6. UI and host types: `AutoDelete.options`, `PrivacyKey`, `ReportReason`, `QuickMessage` (+ `matches`), `GifItem`, `GroupLink`, `GroupPendingMember`, `BlockedUser`, `SendMessageResult`, `UploadedMediaResult`, `UploadedVideoResult`, `ZaloSessionSnapshot`, `ZaloPollState`, `ParsedWireEvent`, `ZaloJSONBox`.

### Decisions asked for (answered in "Decisions taken")
- A. Uploads stay in Swift for beta.9 as ADR-031 says (recommended). Moving the plain photo/file/video builders into `olaz-api` is a later unit: it is a large, user-visible path.
- B. Phone sync and the WebKit migrator still parse with the Swift `parseWireMessage`. Recommended: route both to `olaz-wire` (`parseWireEvent`) after a parity test that runs every Swift parser fixture through both; any difference stops the step and goes to the user, because a fix that only exists in one parser is a behavior change. Alternative: keep the Swift parser for these two hosts only (~750 lines stay).
- C. The id and format helpers stay in Swift in one file, pinned to `olaz-wire` by a shared golden-vector test that both test suites read (recommended: they are called synchronously from views and loops, where an FFI call per call costs more than the function). Alternative: export them through UniFFI and route every caller.
- D. Privacy, quick messages, report, group note and GIF have no Rust twin, although the plan put them in U9, U10 and U13. Recommended for beta.9: endpoint-only port (typed `olaz-api` functions exposed on `CoreApi`, the Swift payload tests ported red-first as Rust goldens), with the small UI cache (`engine.privacy`, `engine.quickMessages`) left in Swift because it holds no logic. The alternative, full `olaz-core` state with recorded cases, costs a recorder per feature.
- E. Fallback removal semantics: with no core (before `start()` or after `shutdown()`) an action becomes a no-op returning its neutral value instead of running the old Swift path. The app cannot reach that state from the UI. Tests that relied on it move to a started engine (`FakeZaloServer`) or are deleted when a recorded case covers them.
- Not in this ticket, noted: plan decision D6 (phone sync hands its batch to the core through `ingest_sync_batch`) is not implemented; phone sync still writes SQLite itself and uses the `writeThrough*` helpers. U0b (Rust-authoritative E2EE, deleting the JS runtime and `ZaloE2EEShadow`) is also still open.

### Proposed commit order (each commit keeps `swift build` green; full `gate-core.sh all` before the PR)
| # | Step | Swift lines removed (est.) | Risk |
|---|---|---|---|
| 1 | Delete code with no caller at all (ZaloAPIService dead builders, `+GroupAdmin` API, `ZaloSessionClient` QR/login, dead engine handlers, dead crypto helpers) | ~800 | very low (the compiler proves it) |
| 2 | Delete test-only Swift twins (`+Features`, `+GroupMgmt`, `+GroupEvents`, `+HistoryFreshness`, `+Block` and `+GroupAdmin` parsers, poll helpers, `ZaloWebSocket` and `ZaloPhoneSync` parsers, crypto test-only helpers) with their Swift tests. Before each, check that the Rust twin's tests hold the same fixtures; port any missing fixture first. | ~1,200 (+ ~1,000 test lines) | low |
| 3 | Remove the no-core fallbacks, one commit per area: `+Chat`; `ZaloEngine` remote apply; `+MessageActions` / `+Selection` / `+Pins`; `+Cloud` (+ `ZaloAPIService+Cloud.swift`); `+Search`; `+AutoDelete`; the small ones. Each commit deletes the helpers, state and API wrappers that only the fallback used, and moves or deletes the tests that ran it. | ~2,000–2,300 (+ ~1,000–1,500 test lines touched) | medium (test coverage moves to the core path) |
| 4 | Route live duplicates: E2EE text send through `CoreApi.sendE2eeMessage` (add `msg_type`, export the list-param builder), `EngineProbe` to `CoreApi` / `parseWireBatch`, profile-name lookups, phone-sync stored rows through `ChatMessageRecord` + `CoreStore` | ~400 | medium (E2EE text and phone sync are user-visible) |
| 5 | Port privacy, quick messages, report, group note, GIF to `olaz-api` (decision D), red-first | ~300 out, ~500 Rust in | low–medium |
| 6 | Phone-sync / migrator parser (decision B) | ~750 | medium–high |
| 7 | Move the kept code to named files (media upload, voice-call protocol, id helpers, models), delete the emptied `ZaloAPIService*` / `ZaloWireParser*` files, update `CLAUDE.md`, `rust/MAP.md`, this ADR | small | low |

Expected end state (as planned; see "What landed"): no `ZaloAPIService*` or `ZaloWireParser*` file. Swift keeps about 2,800 protocol-adjacent lines: uploads (~1,700), voice-call signalling (~650), id/format helpers (~150), host and UI types (~250), and the global-id cache wrappers (~80). Every other endpoint and parse runs in `olaz-api` / `olaz-wire`, and every engine action goes through `olaz-core`.

### Decisions taken (coordinator, 2026-11-30)
- A. Uploads stay in Swift (ADR-031 host calls).
- B. Phone sync and the WebKit migrator parse with `olaz-wire`, after a parity test over every Swift fixture plus the PR #47 / #50 sync2, zinstant and ChatInfo cases; any difference stops the step.
- C. The id / format helpers stay in one Swift namespace, pinned to `olaz-wire` by shared golden vectors.
- D. Privacy, quick messages, report, group note and GIF move to `olaz-api` (endpoints) and `olaz-core` (validation, Vietnamese texts, error mapping); Swift keeps only a view cache. Report, group note and GIF are stateless outcomes. Privacy and quick messages take option (1): core commands return the new value or outcome and Swift assigns it. Conditions: (a) the view cache is assigned only from core command results, with no Swift defaults, merging or validation; (b) if any `olaz-core` logic ever needs to read privacy or the quick-message list, that feature moves into `CoreState` with recorded cases.
- E. Without a core an action is a no-op returning its neutral value. Tests that ran a fallback move to a started engine, or are deleted when a recorded case covers them (each deleted test is listed with its case in the commit message).
- D6 (phone sync through `ingest_sync_batch`) and U0b (Rust-authoritative E2EE, JS runtime removal) are out of this ticket and listed in `rust/MAP.md`.

### What landed
Commits on `feat/legacy-removal`, one per step except 4 and 5, which share the regenerated bindings and the `olaz-api` test file:
1. No-caller code deleted (876 Swift lines).
2. Test-only Swift twins deleted with their tests (−938 source, −566 test lines); two missing fixtures were ported first (`received_friend_request_rows_keep_big_ids_and_default_message`, `fetch_reminder_responders_is_a_group_board_get`).
3. No-core fallbacks removed (−2,845 / +416 source lines, the additions being the `guard let core` rewrites; incl. the helpers, state and API wrappers only they used, and `ZaloAPIService+Cloud.swift`). Kept on purpose: `dispatchCoreCommand`'s pre-start queue (production), the `CoreOfflineConversations` paths (Rust offline helpers, ADR-019), `pollCapabilities`' Rust pure fallback, the `ask` / `handlePins` mirror writes. Seven tests had run fallbacks: three moved to a started core (`AutoDeleteTests.pruneRemovesExpired`, two `TypingIndicatorTests`), four deleted with their covering cases named.
4. Live duplicates routed: the E2EE `listParams` entry and the send (`e2ee_list_param_entry`, `CoreApi.sendE2eeMessage`), profile rows (`CoreApi.fetchProfileRows`), `EngineProbe` (core calls; its sticker-count audit line is gone because the sticker endpoints exist only inside the core).
5. Privacy, quick messages, report, group note, GIF ported (decision D). Steps 4 and 5 together: Swift −714 / +161, Rust +1,519.
6. `parseWireMessage` parses with `olaz-wire`; the 709-line Swift parser and its helpers are deleted (−772 Swift lines). Parity before the switch: 607 tests, 2,065 parses (2,028 through `ZaloPhoneSync`), 0 differences. Decision C golden file: `rust/crates/olaz-wire/tests/golden/helpers.json`.
7. Remaining code moved to named files (no logic change): `ZaloSessionClient+Core.swift` (host types, the global-id cache wrappers, history / preload / profile / alias wrappers, the E2EE envelope), `ZaloMediaUpload.swift` + `ZaloMediaUpload+Video.swift` (uploads), `ZaloVoiceCallProtocol.swift` (call signalling), `AutoDelete.swift`, `BlockedUser.swift`, `GroupAdminModels.swift`, `ZaloEngine+{Gif,Privacy,QuickMessage,Report,GroupNote}.swift`. No `ZaloAPIService*` file is left.

Where the result differs from the plan above:
- `ZaloWireParser.swift` / `+Rust.swift` keep their names: the namespace now holds only the pinned helpers, the `StoredMessage` codec (`encodeChatMessage` / `decodeStoredMessage` / `serializeKind`, still a duplicate of `olaz-wire` `codec`, used by the phone-sync zinstant re-encode, `+Composer` and many tests) and the adapters to the Rust parser. Renaming the namespace touches hundreds of call sites for no behavior; left as a follow-up with the codec.
- `reactionSpec`, `reactionIcon`, `reactionClientMsgType` and `ZaloEngine.mutateReactions` are not fallback-only: the core path's optimistic reaction overlay and `pinTopicParams` still use them. They stay (twins in `olaz-wire` `message`).
- The `olaz-api` E2EE twin was behind Swift (`83fd6df`: `VERSION_MSG` 0/0, `iid` / `sender_iid` only when known, `retry`) and had no `msgType`; it was brought to the Swift behavior (Swift fixtures as Rust tests) before routing. No production Rust code called it before.
- Step 5 commands run off the actor (`olaz-core` `features.rs`, `CoreEngine` methods in `olaz-ffi/src/features.rs`) instead of through `reduce`: nothing in `CoreState` reads them, so there is no ordering for the reducer to own (a deliberate exception to plan decision D9, condition (b) above). Their rules are unit-tested in `olaz-core`; there are no recorded cases. `QuickMessage.matches` (the composer's "/" suggestion filter) stays in Swift as view logic.
- Not done, listed in `rust/MAP.md`: the `ZaloWebSocket` / `ZaloPhoneSync` test-only frame and mobile-sync parsers, the `ZaloCrypto` test-only helpers (kept on purpose: they are the golden source of `olaz-crypto`, ADR-005), and the `NativeNotifier` / `CallBridge` names the reachability pass reported (they are delegate / selector entry points; not touched).
- No WebKit-migrator row went through the migrator in the parity run (only its zdb row shape, through the `NativeProtocolTests` fixture).
- Engine log: the `e2ee send:` line now always says `error_code=0` (a non-zero code throws before it), and the no-msgId line no longer lists the response's data keys.
Total against `main` 4ec4d10: `Sources/Olaz` and `Tests` about −6,600 net Swift lines; `rust/crates` +2,193 (of which about 600 lines are the golden JSON).

## ADR-035: Big-file send (files over 100 MB) like Zalo PC 26.11.10
Status: accepted and implemented (2026-12-01) on `feat/big-file-send`; the live check with the user is pending. The sections up to "Open decisions" are the design as drafted; "What landed" at the end records the result and where it differs. Ticket `rust-core-plan/big-file-send`, user-decisions item 27. ADR-034 is taken by the U0b flip branch, so this is ADR-035.

Context: Olaz refuses files over `max(cloud.plan.file_limit, 100 MB)` (`olaz-core` `MediaState::effective_file_limit`, text "Tệp {name} vượt quá giới hạn {n} MB."), where `plan.file_limit` comes from `cloud_media_file_size_limit` or 1 GiB / 100 MiB by plan. The user wants files above 100 MB to behave as in the official Zalo PC.

### Reference and conventions
- Official Zalo PC 26.11.10 (zpw_ver 695), `/Applications/Zalo.app` `app.asar` sha256 `9217d0e4…1896d2`, bundle `pc-dist/compact-app-pc.cfeba43a9a8e4e40dda3.js` (sha256 `42776e94…1a664e`). Strings: `pc-dist/lazy/lang-vi.bd6430df3fbb9dc6dc93.js`.
- Offsets are given as `char@N / byte@M`. `char@` is the code-point index, the same convention as ADR-031. `byte@` is the UTF-8 byte offset; it differs after the first non-ASCII literal. Module ids are webpack ids. Nothing was run, and no request was sent to Zalo.

### Corrections to the ticket
1. The BIG upload type (`DLcZ.getUploadTypeFromFileSize`, char@4541960 / byte@4555402) applies when size > `small_file_size_limit` (100 MiB). It changes scheduling only:
   - task priority (the `BigFile` row of the `UYGI` priority table);
   - the queue sort (`paGL.__sortFunc`, smaller files first);
   - memory admission (`eQV0.canProcessNewFile` char@14854198 / byte@14888284: active part bytes ≤ max(20 MiB, `small_file_size_limit`)).

   It does not change the endpoint, the chunk size or the part size.
2. 3 MiB chunks, multi-site URLs and the separate response format belong to the multi-site path ("upload-unified-file"). That path is gated by the server remote config `multi_site_upload.enable_multi_site_api`, which defaults to false. When on, it covers files of every size, not only big ones.
3. The default path (RawFile / E2EEFile handlers) uploads every size through `/api/{message,group}/asyncfile/upload`. It uses 20 MiB part windows. The chunk is `settings.sharefile.chunk_size_file` (when ≥ 64000), else 256000 bytes.
4. The ticket's offsets are char offsets and are correct, except one. @4278549 is `zcloud_upload_file_max_size`; `small_file_size_limit` is at char@4278588 / byte@4291531.
5. Besides the cap, three Olaz behaviors would likely break a 150–290 MB send. None of them has been observed live yet:
   - Olaz waits 15 s for `file_done` (`olaz-ws` `FILE_WAIT_TIMEOUT_SECS` = 12 s applies only without a core; correction 2026-12-01: the core path honors the caller's timeout), and never re-POSTs a chunk to get the URL;
   - Swift reads the whole file into memory, and E2EE seals it with one CryptoKit call (about 2× the file size in RAM);
   - chunks are 1 MiB and sent one at a time.

### 1. Official size limit
- `maxFileSize` (MB) defaults to 300 (`NDmK` client config, char@8044416). Two server payloads override it with a non-zero number:
  - `getLoginInfo` `settings.sharefile.max_size_share_file_v3` (char@8068937 / byte@8091767; `settings` is copied at char@8066338);
  - `getServerInfo` `setttings.features.sharefile.max_size_share_file_v3` (char@7877850 / byte@7899819).

  Olaz already forwards both payloads to the core as `Input::ServerSettingsReceived`. `getLoginInfo` also runs on every launch, through `session_status_detailed`.
- The remote config `multi_site_upload` (`C8hE`, char@4278086 / byte@4291029):
  - Sources: `settings.features.multi_site_upload` from login (`emit("authen-info-config")` char@14619568) and `setttings.features.multi_site_upload` from server info (`emit("server-info-config")` char@7901111). Both feed `remote-configs-cache` (listener char@20059162).
  - Merge: the values are merged over the defaults, after a validator with fallback. The validator requires `zcloud_upload_file_max_size` ≥ 1 GiB, `max_multi_urls` in 1..50 and `timeout` in 5000..120000.
  - Defaults:

    | Key | Default |
    |---|---|
    | `enable_multi_site_api` | false |
    | `enable_my_cloud` | false |
    | `enable_features` | `[SendMsg]` |
    | `enable_file_types` | `[Photo, File, PhotoThumb, VideoThumb, Video]` |
    | `multi_site_api_config` | `{timeout 10 s, max_multi_urls 10, chunk_size 3 MiB, retry_count 2, part_size 20 MiB}` |
    | `zcloud_upload_file_max_size` | 1 GiB |
    | `small_file_size_limit` | 100 MiB |
    | `zcloud_bigfile_free_promotion_enable_popup_upload_limit` | false |
- A file uses multi-site when all of these hold (`ubQb` char@19371471 / byte@19438847):
  - the chat connection is the WebSocket;
  - `enable_multi_site_api` is on;
  - `enable_file_types` includes File (1);
  - `enable_features` includes SendMsg (1).

  The My Cloud conversation also needs `enable_my_cloud`.
- The chat-side check runs the chat-box controller's `_checkValidFile` (char@5026065 / byte@5041382), then `fX0B.checkValidFile` (char@15183833 / byte@15217933), then `EWsi.validateUploadFile` (char@4891230 / byte@4906445).
  - It passes `sizeLimit = maxFileSize MB` when the file does not use multi-site.
  - Otherwise it passes no limit, and `_getFileSizeLimit(isPaid)` (char@4892265 / byte@4907480) applies: `zcloud_upload_file_max_size` for paid accounts, otherwise `min((maxFileSize || 25) MB, zcloud_upload_file_max_size)`.
  - The file is refused when size ≤ 0 or size > limit (`isValidFilev2`, char@20689510).
- The upload manager checks again without a limit (`UYGI.uploadFile`, char@10568999 / byte@10598088). The effective cap is therefore `multiSite && paid ? Z : min(M, Z)`, with M = `maxFileSize` MiB and Z = `zcloud_upload_file_max_size`.
- Paid means `CloudConfigv2.isPaidUser()` (char@18662975): the plan is not free, grace_period or free_after_grace_period. The bundle never reads `cloud_media_file_size_limit` (0 matches).
- Refusal (`YVBB._showErrorToast`, char@12228774 / byte@12260752):
  - Toast `STR_TOAST_ERROR_FILE_SIZE_EXCEEDED` = "Không thể gửi file có kích thước vượt giới hạn $0$." (lang-vi char@338590 / byte@393866).
  - `$0$` = `round(limit / 1 MiB) + " MB"` below 1 GiB, otherwise `round(limit / 1 GiB) + " GB"`, so "300 MB" or "1 GB".
  - A free account gets an upgrade modal instead only when `zcloud_bigfile_free_promotion_enable_popup_upload_limit` is on.
- E2EE adds no cap on PC. `QtIj.getLimitSizeUpload` (char@8848116, the web 50 MB limit) has no PC caller:
  - `checkValidFileSizeUpload` (char@8848495) and `handleE2EEValidationErrors` (char@12228482) are never called;
  - the three upload-side `E2EE_LIMIT_FILE_SIZE` modal opens (picker char@6686801, paste char@6713691, drop char@11329551 / byte@11359015) get lists that are declared empty and never filled.

### 2. Default upload path (RawFile / E2EEFile)
- Handler choice: `Aoo2.buildHandler` (char@4010776 / byte@4022277).
- Request (`DLcZ.getInfoUploadFileFromData` char@4545442; payload in `W.buildSendChunksInfo` char@3972544 / byte@3984045):
  - POST `{file}/api/message/asyncfile/upload?…&params=<AES>&type=2`; a group uses `/api/group/asyncfile/upload` with type 11.
  - Multipart field `chunkContent`, filename = the file name.
  - Params `{totalChunk, fileName, clientId, totalSize, imei, chunkId, toid|grid}`. The E2EEFile handler adds `isE2EE: 1` (char@3957252). No checksum is sent.

  Olaz's current request has the same shape, plus `isE2EE: 0` on plain files.
- Parts (`Aoo2.I`, char@3954875 / byte@3966376):
  - chunks = ceil(size / chunk);
  - chunks per part = floor(20 MiB / chunk);
  - parts run one after another: part n+1 starts only when every chunk of part n has succeeded;
  - chunks are read per part (`0iyf.readChunksArray`, char@1487269 / byte@1488441).
- Chunk queue (`ie40` char@16230976 / byte@16267117 over `paGL`):
  - 12 concurrent slots, shared by all uploads; after a timeout or no-network error it drops to 2 and doubles back on successes;
  - per-chunk timeout `upload_file_timeout_start_time`, default 60 s. After a timeout the chunk is retried after 1 s with 60 s more, up to 120 s, but only when the server sets `enable_retry_timeout`; the client config has no default for it, so by default a timed-out chunk fails the upload;
  - server error `in2_112` or an abort: one retry after 10 s (`retryChunk` = 1, `2ZOf` char@1856171);
  - offline: the chunk waits for the network.
- Chunk response (`POak.sendChunk`, char@8562745 / byte@8588732):
  - accepted when HTTP 200, outer `error_code` 0, and the decrypted inner `error_code` is 0 or 1;
  - last chunk = inner 0 with `data.finished && data.fileId`;
  - inner 1 with `data.fileId` = already uploaded (DUPLICATE);
  - every chunk acknowledged but no `finished` = `ECLIENT_NO_FINISH_FLAG`: the upload restarts once (`_handleUploadError`). The chunk cache is cleared first (`forceClearCached`), so every chunk is sent again. For E2EE the restart re-enters `uploadFile`, which generates a new key.
- Resume:
  - acknowledged chunk ids are cached per (checksum, clientId), in memory only (`eQV0`);
  - an entry older than 30 min is dropped when it is read with the expiry check (`_verifyExpired`);
  - another attempt at the same file (same checksum and clientId) skips the cached chunks;
  - nothing resumes across an app restart.
- Completion (`POak.__waitAsyncFileInfo`, char@8567432 / byte@8593419):
  - waits for the WS control event `file_done` (`handleEventFromCtrl` "FILE", char@8561713);
  - after T s it re-POSTs a chunk; that response carries `fileId` + `url`. T = [30, 35, 40, 45, 50, 60][min(floor(size / 30 MiB), 5)], or the server's `upload_file_timeout_replay_last_chunk`;
  - the code calls this "resend last chunk", but `eQV0.trackLastPostData` stores a post only while its slot is empty. The chunk resent is therefore the first chunk posted in the session, kept in memory until the send ends;
  - after `upload_file_timeout_wait_ctrl_event` (default 120 s) it replays once more, then fails. The replay is on unless the server sets `upload_file_enable_resend_lastchunk` to false.
- Send:
  - `POak._sendMsgFileAsync` (char@8565461) builds `fileMsgParams {fileSize, checksum, checksumSha, fileExt, fdata, fType}`; checksum is the MD5 of the plaintext file;
  - `fBUP.sendMsgFileAsync` (char@15121041 / byte@15155141) posts `/api/{message,group}/asyncfile/msg` with `DLcZ.getFileAsyncItem` (char@4546339);
  - Olaz's `buildAsyncFileMsgPayload` already matches. It stays unchanged.

### 3. Multi-site path (only when the server turns it on)
- Upload URLs (cmd table char@8851733; `getUrlUploadMultiSite` char@17594459 / byte@17642782):
  - requested over the WebSocket, cmd `GET_MEDIA_UPLOAD_URL` = 800, subCmd 0;
  - timeout `multi_site_api_config.timeout`; `retry_count` retries with backoff on network errors;
  - request `{clientType, clientVersion, httpVer 1, destId, destType (1 user, 2 group), payload: [{fileSize, cliFileId = clientId, uploadFeature, fileName, width, height}]}`. `uploadFeature` is 11 for a 1-1 file, 12 for a group file and 13 for My Cloud (`Aoo2.ce` char@3986618);
  - response `data.urls[{cliFileId, listUrls[]}]`.
- Site selection: only `listUrls[0]` is used. URLs are cached per `cliFileId`. `StaleUpload` (-5) clears that cache, so the next try fetches new URLs. Nothing else fails over.
- Chunks (`Ee.addUrlParams` char@4002554):
  - POST `{listUrls[0]}?filesize=<total>&offset=<(chunkId-1)·chunk>`, multipart field `file`;
  - chunk = `multi_site_api_config.chunk_size` (3 MiB), part = `part_size` (20 MiB).
- Responses (`Ee`, char@3998124 / byte@4009625):
  - 0, -4 FileIsDone, -5 StaleUpload and -600 NotEnoughSize are accepted;
  - the upload is finished on -4, or on 0 with `finished`;
  - `data` holds the file id (or `clientFileId`), the `org` / `hd` URL, `secureKey` and `fileSize`;
  - the URL is cached at once, so no `file_done` wait is needed.
- The send is the same as in section 2.

### 4. E2EE 1-1 (official)
- Key (`Vy3F.uploadOptions` char@11604127; `vPsb.generateAesKey` char@19485279; `sg3c.getEncryptType` char@18534219):
  - a file is LINEAR: AES-256-GCM, a random 32-byte key and 12-byte IV, one GCM stream over the whole file;
  - BLOCK_BY_BLOCK (AES-256-CTR, 4096-byte blocks) applies only to video, and only with `e2ee.enable_video_version_2`.
- Upload:
  - ciphertext chunks have the plaintext length (no padding), and LINEAR chunks are not rounded;
  - the native reader encrypts while reading, part by part, and returns the tag with the last part (`0iyf._readChunksArrayObject`);
  - the same `asyncfile/upload` endpoint is used, with `isE2EE: 1`.
- Send:
  - `e2esession` = base64(key ‖ iv ‖ tag) (`vPsb.generateBase64AesKey` char@19482731) is added to the file URL;
  - the message goes through `/api/e2ee/pc/message/file` (16005), as for Olaz's small E2EE files today. Only the streaming differs.

### 5. Progress and cancel (official)
- Progress: acknowledged chunks × chunk size / total size, after a fake ramp to 7–10 % at the start (`sendFileByChunkV2`, char@10573202).
- Cancel: `cancelUpload(clientId)` (char@10561958) ends the session and drops its queued chunks.
- File bubble UI (traced 2026-12-01):
  - while uploading, a progress bar and the text "{sent} / {total}" (`fn`, char@2232424 / byte@2240137), formatted by `generateSizeProgress` (char@20694574 / byte@20764207): units B/KB/MB/GB by 1024 steps on the total, total rounded up to 2 decimals, sent with 2 decimals, e.g. "12.34 / 290 MB";
  - a close (X) button (`file-message__button-cancel`, char@2233756 / byte@2241469) calls `cancelUploadAndZip` (char@9137489), which cancels the upload by `cliMsgId`;
  - a cancelled upload keeps its row in the `Cancelled` state (char@2237163 / byte@2244876): "Đã hủy" (`STR_CANCELLED`) and a "Gửi lại" link (`STR_RESEND_MSG`) that resends it.
- Olaz today has no upload progress and no cancel for any file send.

### Proposed Olaz design
Principle: the core takes the decisions. Rust runs the HTTP and the chunk loop and reads file slices from disk; `CoreHttp.post_multipart_file` already does this and has no caller yet, so no media bytes cross FFI. Swift keeps file access (security scope), the Signal envelope (JS) and the Apple-API work it owns today.

A. **Settings (`olaz-core`)**
   - `apply_server_settings` (session domain) also parses `sharefile.max_size_share_file_v3`, `sharefile.chunk_size_file` and `features.multi_site_upload` from both payloads, including the `setttings` typo.
   - It applies the official defaults and validator fallbacks and stores the result as `UploadSettings`.
   - On change it writes one shape-only `engine.log` line, with numbers and booleans only, for example `upload settings: max_mb=300 chunk=<n|none> multi_site=false paid_cap_mb=1024`.
   - The parsing must run before the early return in `apply_server_settings`, which skips a LoginInfo payload without `features.attest`.
   - `session_status_detailed` calls `get_login_info` (`olaz-net` `login.rs`), so the login settings are recorded on every launch, not only after a QR login.

B. **Limit and text (`media.rs`)**
   - Pure `outgoing_file_limit(&UploadSettings, is_paid, multi_site) -> i64` (formula in section 1), `file_size_limit_label(bytes)` and the official refusal text.
   - These replace `effective_file_limit`.
   - The cloud plan is still read for `is_paid`.
   - The `cloud_file_limit` snapshot field and its seed stay, because all 15 `media.jsonl` cases carry it in `expect.final`.
   - Directory, empty and unreadable texts stay as they are.
   - Recorded cases: under the 300 MB default, the over-limit probes in `media/send_files_floor` (105 MiB) and `media/send_files_validation` (210 MiB) would turn from a refusal into an upload, which a leaf diff cannot express.
     - Those two cases get `settings.sharefile.max_size_share_file_v3` (100 and 200) in their login payload, so they still refuse.
     - Only the text leaves go to `known-diffs.jsonl`, with reason "user-decisions item 27".
     - A new case covers the 300 MB default and the "1 GB" label.

C. **Upload plan (`reduce/media.rs`)**
   - `Effect::MediaUploadFile` gains an `UploadPlan {route: Raw|MultiSite, chunk_size, part_size, max_concurrent: 12, chunk_timeout_ms: 60_000, grow_timeout: false, replay_after_ms, wait_ctrl_ms: 120_000}`.
   - The upload timer keys (`enable_retry_timeout`, `upload_file_timeout_*`) have no client default. Where the server sets them was not traced, so Olaz uses the client values above.
   - The plan is computed in the core from the settings and the file size.
   - Every threshold and timer is a plan value on an injectable clock, so tests use KB-sized files and a fake clock.

D. **Chunk loop (`olaz-api` `file_upload.rs`)**
   - `upload_file_raw(client, spec, source, plan, clock, cancel)` implements section 2:
     - parts and the concurrent chunk window;
     - retry and timeout growth;
     - the `finished` / duplicate rules;
     - one `ECLIENT_NO_FINISH_FLAG` restart that resends every chunk, with a new key for E2EE;
     - replay of the first posted chunk.
   - `source` is `Plain { path }` or `Gcm { path, key, iv }`.
   - The GCM variant encrypts as it reads, using an encrypt twin of `olaz-media` `GcmStream` (`ghash` is already a dependency), and returns the tag at the end.
   - The core's WebSocket driver already takes a caller-supplied `file_done` timeout (`wait_for_file_done_with_timeout`); no `olaz-ws` change is needed.
   - The runner spawns the loop as a U15 host-style task; Swift receives only the result `{file_id, url, e2esession?}`.

E. **E2EE**
   - The key is generated in Rust.
   - `e2esession` is returned to the Swift host, which Signal-encrypts it for each device (unchanged `ZaloE2EEManager.encryptFileMessage`) and sends 16005 (unchanged).
   - This amends ADR-031 ("Swift keeps CryptoKit") for file encryption.
   - It never falls back to plaintext: a missing session fails closed, as today.

F. **Memory**
   - `read_outgoing_file` stages a path (plus the security-scoped access held by Swift until the op ends) instead of bytes, for files on the new path.
   - This amends ADR-031 item 5, under which a multi-file big send would hold every file in RAM until the op ends.
   - The MD5 checksum is computed streaming in Rust (`md-5` is in `Cargo.lock`).

G. **Multi-site: not implemented.**
   - The server gates it, and the user's account does not send `multi_site_upload` (account check below), so the official client uses the `asyncfile` path for this account.
   - If the server ever turns it on, the work is the WS cmd 800 request through `CoreWs` and the `filesize` / `offset` chunk POST to `listUrls[0]`, with the same loop and a different request builder and completion rule. Until then the limit formula already handles the flag.

H. **Unchanged**
   - The `asyncfile/msg` send and the `sharefile_full` ≤ 10 MB fallback stay as they are.
   - Group E2EE (U17) and zCloud purchase UI are out of scope.

### Test plan (synthetic fixtures only, no real ids)
- `olaz-core` unit tests:
  - settings parsing from both sources and the `setttings` typo, with validator fallbacks;
  - a limit table: free / paid × multi-site on / off × M ∈ {25, 300, 1024, 2048} MB;
  - labels: 300 MB, 1 GB, 1024 MB → "1 GB";
  - the refusal text.
- Recorded cases:
  - `send_files_floor` / `send_files_validation` with the server limit added to their login payload and item-27 text known-diffs;
  - a new `send_files_big` case for a large probe size: it is only a number, with no bytes, so the limit and the upload-plan effect can be checked;
  - the multi-file op releases each staged path.
- `olaz-api`, `MockTransport` / local server, with chunk 4 KiB and part 16 KiB on a 50 KiB temp file:
  - part and chunk counts, the concurrency cap, part ordering, `finished`, inner `error_code` 1;
  - the no-finish restart that resends every chunk;
  - timeout growth (with `enable_retry_timeout`) and failure (without it), and the `in2_112` retry, on the fake clock;
  - first-posted-chunk replay at T and the 120 s cap;
  - cancel between chunks.
- Crypto: Rust streaming GCM over uneven chunks equals one-shot `aes-gcm`. A Swift test opens the Rust output with CryptoKit and with `GCMStream`.
- `olaz-ws`: a file waiter with a custom timeout.
- Swift (`FakeZaloServer`): an end-to-end 3-part send with `chunk_size_file = 64000` on a ~200 KB temp file. The URL comes through the replay path, so no WS is needed. An E2EE variant checks that `e2esession` carries a 16-byte tag.
- `gate-core.sh all` 7/7.

### Live check
1. **Account flags (before choosing scope G).** A build with only the settings log line from A; the user runs it once, with beta.9 and Zalo PC closed. It shows `max_size_share_file_v3`, `chunk_size_file` and `enable_multi_site_api` for the account.
2. **Ticket list.**
   - Send 150 MB and 290 MB in a 1-1 chat, in a group and in an E2EE 1-1 chat.
   - A file over the server limit is refused with the official text.
   - The phone opens every file intact.
   - `engine.log` `upload:` shape lines record parts, chunks, retries, whether a replay was used and the wait time, with no ids.

### Account check (2026-12-01, D1 diag build c41a62a, saved-session launch)
`upload settings: source=login_info max_size_share_file_v3=1024@data.settings.sharefile chunk_size_file=256000@data.settings.sharefile`, every `multi_site_upload` key absent. So: limit min(1024 MB, 1 GiB) = 1 GiB ("1 GB"), chunk 256000 bytes, multi-site off (default), `asyncfile` path only.

### Decisions taken (coordinator, 2026-12-01)
- D1: account check first (done above); the multi-site path is out of scope.
- D2: the official formula, plus the settings log line.
- D3: every file send goes through the new loop (one path), behind the same recorded cases, in small commits.
- D4: match the official progress and cancel for file uploads: progress on the sending row, a cancel that aborts the chunks in flight, and the row marked like the official ("Đã hủy" + "Gửi lại").
- D5: Rust streaming GCM; no plaintext temporary files.
- D6: toast only, official text.

### Open decisions (as asked, answered above)
- D1. Run the account-flag build first (recommended), or implement both paths without knowing the flag.
- D2. Paid accounts: the official formula ignores `cloud_media_file_size_limit`. Without multi-site a paid account gets min(M, 1 GiB). If the server omits `max_size_share_file_v3`, that is 300 MB, below Olaz's current 1 GiB. Recommended: the official formula, plus the log line.
- D3. Scope of the new loop: all file sends (recommended; one path that matches the official client, and small files also get the longer `file_done` wait), or only files > 100 MiB.
- D4. Progress and cancel stay absent, as the ticket says. A 290 MB send takes minutes. Should a minimal cancel come in this ticket?
- D5. E2EE file crypto: in Rust, streaming (recommended), or Swift streams to a temporary ciphertext file that Rust uploads.
- D6. Refusal: toast text only. No upgrade modal, since Olaz has no purchase UI.

### What landed
Commits on `feat/big-file-send`, each with its tests:
1. Diag log of the account's upload settings (D1), then the official limit and refusal text in `olaz-core` (`upload_settings.rs`, `UploadSettings` in the session state).
2. `olaz-media` `GcmEncryptStream` (streaming LINEAR AES-256-GCM).
3. `olaz-api` `upload_file_chunked` (the official `asyncfile` loop behind `UploadIo`) and `olaz-net` `post_multipart_unchecked`.
4. Every file send through it via `CoreHttp.upload_file_chunked`: plain, E2EE 1-1 and the video-to-file fallbacks.
5. Progress and cancel like the official file bubble (D4).
6. Review fixes: `send_media`'s file branch applies the limit; a lost connection waits for the network; a duplicate answer stops the upload; a first-answer shape log line; a panic is not shown as a cancel; redacted record `Debug`; "Gửi lại" seeds the E2EE chats and reports its outcome; the X only while cancellable; byte-exact progress.

Where the result differs from the plan above:
- **Upload plan location.** The core does not carry an `UploadPlan` in `Effect::MediaUploadFile`. It passes only `chunk_size` (from `UploadSettings`); the FFI builds `UploadPlan::official` for the file size. The host calls `CoreHttp.upload_file_chunked` from Swift instead of the core runner running the loop, so the recorded cases keep the same `upload_file` host seam (the chunk size is not traced).
- **No `send_files_big` recorded case.** The 300 MB default, the "1 GB" label and the paid multi-site cap are covered by reducer unit tests (`send_files_limit_is_the_official_server_limit`, `upload_settings` tests). Only the inputs of `send_files_floor` / `send_files_validation` changed, plus their two text known-diffs.
- **Progress.** No fake 7–10 % ramp at the start (`sendFileByChunkV2`); the bar shows acknowledged bytes from 0.
- **Failover on timeout.** A chunk that times out is tried on each backup `file` host by `olaz-net` failover before it fails (up to 60 s per host); the official client posts to one file domain.
- **Concurrency.** The 12-chunk window is per upload, not shared by every upload as `ie40`'s queue is. `send_files` uploads one file at a time per op, so this differs only when several sends run at once.
- **Lost connection.** The official client waits for the network without a limit while disconnected (`pushWaitNetwork`). Olaz waits for the WebSocket to authenticate again for up to 300 s, at most 5 times per chunk, then retries the same chunk (10 s after a reconnect, 20 s if the network looked up); acknowledged chunks are not resent within the attempt. Resume across attempts (the official per checksum + clientId cache, kept 30 min) is not implemented: a failed upload starts again from chunk 1. Follow-up.
- **`file_done` wait.** `olaz-ws` did not change: the core's driver already takes the caller's timeout. Swift answers the waits through `UploadWaiter`; a wait that ends early (no live socket) still lasts until its deadline, so the replays keep their official times.
- **Chunk size outside `send_files`.** The video-to-file fallbacks and the self-test probe use the official default 256000; no core value reaches them.
- **Cancelled rows** (`cancelled_uploads`) live for the session only; they are not persisted.
- **Multi-site** is not implemented (server-gated, off for the user's account).


### Oversized videos (live 01/12)
A `.mov` over 1 GB dropped on a chat showed no message and set off hundreds of `video/file/upload` requests. Main (beta.9, c636bab) does the same.

- **Root cause.** The Swift video chunk loop (`uploadChunkedMultipart`, 1 MiB chunks, U15) swallowed every non-auth chunk error and POSTed the next chunk. The server refused each one (`error_code` 200 / 114). `send_media` also had no size check for photos or videos, and the host read the whole video into memory before the core saw it.
- **Official behavior.** Every dropped or picked file goes through `_checkValidFile(e, !0)` before any upload, videos included (`_uploadDragFile` char@5023747 with the check at char@5024653; `_uploadFileFromPaths` char@5008411). Over the limit, the toast "Không thể gửi file có kích thước vượt giới hạn {300 MB|1 GB}." shows and nothing is uploaded.
- **Official video route.** A dropped non-photo goes `_uploadDrag` (char@5006178) → `_uploadDragFile` → `_sendMessage(…, MSG_FILE, …)`. The photo picker (char@4975994) accepts only `supportPhoto` = jpg, png, gif, jpeg, webp, jxl. `video/file/upload` (cmd 12058/12061, `getInfoUploadVideoFromData` char@4545827) is reached only from `uploadVideoMessage` (char@3563711) ← `sendVideoMessage` ← a forward "reupload" of an existing `MSG_VIDEO` (char@3569562). So the official client sends every local video as a file through `asyncfile`.
- **What Olaz does now.**
  - `send_media` applies the official limit to photos and videos as to files: the official text, one `file refused:` line, and no metadata, dimensions or upload effect.
  - The host measures a photo or video (size from resource values) and loads its bytes only when the dimensions or the upload need them.
  - The video and plain photo chunk loops retry `in2_112` once after 10 s (official `ie40`) and a lost connection once after 20 s (a deliberate bound: the official client waits for the network without a limit). Any other chunk error ends the upload at once, with one shape-only `upload: chunked media stopped chunk=i/n error=… retried=…` line. The existing fallbacks then send the video once as a file through the Rust `asyncfile` loop (bounded, stops on the first refusal; the official route for a local video) and the photo once as a single-shot `/api/message/photo`. A failure there ends the op through the core (`sendMedia failed:` line).
- **Deliberate deviation (user decision, 2026-12-01).** Olaz keeps sending a local video under the limit as a video message (`video/file/upload` + forward, a video bubble), unlike the official client, which sends it as a file (a file card). The limit, the abort and the file fallback above still apply. No beta.9.1: the fix ships in beta.10 from this branch.

## ADR-036: Performance pass for 0.1.0-beta.10: stored marks, skipped writes, window patches, detached search
Status: accepted and implemented (2026-12-01, PR #54). Measurements, the full list of changes and what is still open are in `docs/app-performance.md`.

Context: a review of the core and the UI found work that grew with the whole account when one thing had changed: a launch repair that read every message row (2.2 s on a 518 MB store, and it ran twice), a save of all ~700 conversation rows per incoming frame, a whole message window re-shipped for each row of an older history page, and an in-chat search that held the serial store worker and the store mutex for the length of the scan. The fixes below change what is stored, what crosses the FFI, or the order in which store work runs, so they are recorded here. No recorded case changed.

Decision:
1. **The E2EE repair scans each row once.** `Store::repair_undecrypted_e2ee_messages` and its Swift twin (`ZaloSQLiteStore.repairUndecryptedE2EEMessages`) follow one rule with one preference, `e2eeRepairRowid2` (a decimal `i64` stored as a JSON string):
   - read `MAX(rowid)` of `messages` before the scan;
   - scan only rows with `rowid` above the stored value; a stored value above `MAX(rowid)` (rowids renumbered, for example by `VACUUM`) means a full scan;
   - after the repair transaction commits, store the `MAX(rowid)` read before the scan;
   - the pass that sanitizes conversation previews runs every time.
   This is sound because the wire parser turns undecrypted ciphertext into `e2ee_locked` placeholders before a row is saved (`olaz-wire` `message.rs`); only rows written by old builds can match. When the parser learns to lock more kinds, rename the preference so every row is scanned once more: the `2` came with link, contact and location cards, which older builds saved with their ciphertext. Known limits: a row rewritten in place after its scan keeps its rowid and is not scanned again, and SQLite can reuse rowids after the highest rows are deleted. Both matter only for rows written by old builds.
2. **`Store::save_conversations` skips rows equal to its last write.** The store keeps, per id, the last item it wrote (with `updated_at_ms` set to 0) and drops an item equal to it; every other write to that row (`set_conversation_unread`, `set_conversation_pinned`, `set_conversation_preview`, `delete_conversation`, the repair's preview fix) drops the entry, and `close` drops them all. An id that appears twice in one batch is always written. The reducer still emits `StoreOp::SaveConversations` with every row; only the store decides what to write. The one visible difference: an unchanged row keeps its older `updated_at`, which is the last tie-break of `load_conversations`' `ORDER BY`. The only other writer of the table is the Swift repair twin, which replaces a ciphertext preview; if it runs between two Rust saves of the same row, the sanitized text stays.
3. **A row merged below the window's last message ships as a `Patch`.** `MessagesState::merge_message` still pushes the row and sorts the window with `cmp_msg_page`, but when the window already existed it returns `Patch { upserts: [row], removed_ids }` where it returned `Reset`. The contract with the mirror: Swift applies an upsert with an unknown id by appending it and sorting the list by (date, id), the same total order as `cmp_msg_page`, so the mirrored array stays equal to the core's window (`ZaloEngine.applyCoreChanges`, pinned by `MirrorPerfTests` and by a Rust test that replays the Swift patch). `coalesce_window_op` is unchanged: `Append` + `Patch` still becomes `Reset`. `merge_messages_page` (opening a chat with preloaded rows, search jumps) still ships one `Reset`.
4. **A `Reset` window is cloned once per publish.** `publish_with_window_ops` clones the window after its loop, for each conversation whose final pending op is `Reset`. Every op of one publish sees the same state, so the shipped window is the same.
5. **In-chat search reads on the store worker's own connection and is not awaited in the worker loop.** The worker holds a `ReadOnlyStore` opened from the attached store's path; it belongs to that store by identity and is dropped at the next store job after a swap or detach. A `SearchMessagesPage` op starts its read when the worker reaches it, so every write queued before it is committed and visible, and later store jobs run while it scans. `Drain` waits for the running reads, so `flush_store`, `settle`, `flush_all`, `DetachStore` and `MarkExpired` keep their meaning. A store without a file (in-memory) keeps the awaited path through the store mutex. The search SQL is one function over `&Connection` used by `Store` and `ReadOnlyStore`. The reducer and `StoreOp` are unchanged. Since ADR-038 this scan only runs when the shared index cannot answer.
6. **Per-connection SQLite tuning stays out of `PRAGMAS_SQL`.** `cache_size=-16384` and `temp_store=MEMORY` are run after every open from a separate constant: they are not stored in the database file, and `PRAGMAS_SQL` / `SCHEMA_SQL` stay byte-identical to the Swift DDL (ADR-006).

Consequences:
- Launch no longer pays the repair scan after the first run on a store; a store shared with an older build keeps working (the older build ignores the preference and scans as before).
- A long search no longer delays the save of an incoming message. Entry points that flush the store (about 30 in `olaz-ffi`, opening a chat among them) still wait for a scan in progress.
- A detached read takes its snapshot when the scan starts, so it can include a write queued after the search op; later pages of one search already behaved this way.

Not done:
- **Cancelling a superseded search** (done in ADR-038 by letting the newest search win). A cancelled Swift task does not reach Rust: the generated `uniffiRustCallAsync` never calls `rust_future_cancel`, and `olaz-ffi`'s `run` awaits a spawned task that outlives the dropped future. Completing the older search early with partial rows was rejected: a caller still waiting would take a truncated result for a complete one. It needs a cancellation handler on the Swift side, an abort guard around `run`, an input that removes the pending search, and an `InterruptHandle` on the reader.
- The identity snapshot rebuilt two to four times per frame and the conversation list re-sorted and cloned per frame in the actor; `DELETE_PROVISIONAL_TWINS_SQL` on every `Store::open` (0.19 s on the same store); the shared-media and Cloud queries.

## ADR-037: Search across every conversation reads its own FTS5 index file
Status: accepted and implemented (2026-12-22).

Context: the official global search (`Ctrl/Cmd+F` in the list) finds messages in every conversation, ignoring accents; Olaz only searched inside the open chat, by a scan. A scan of the whole store (404,270 messages on the user's account) for every typed letter is too slow, and the message database must keep the schema it shares with the Swift DDL (ADR-006).

Decision:
1. **The index is a second file**, `<store path>.search-v1`, opened by `olaz-store` `SearchIndex` with the store attached and only read. It is a contentless FTS5 table of folded words (đ to d, accents dropped). Deleting the file, or a corrupt one, costs one rebuild and no message.
2. **It pulls, saves do not push.** `catch_up` reads `messages` above the stored `rowid` mark (500 rows below it are read again, since SQLite reuses the rowids of deleted newest rows) before each search. `e2ee_locked` rows are remembered and indexed once decrypted. No write path changed. Swift starts the first build 5 s after the account is loaded.
3. **FTS rowid = `ts_ms << 22 | messages.rowid`**, so matches come newest first without a sort and a page stops at its limit.
4. **What the row says now decides.** Every match is read back from the store and compared word by word, so recalled, locked, deleted or changed rows never show.
5. **Matching.** Every word must start a word of the message, in any order. A word typed without accents matches any; a word typed with them needs the same letters (họp is not hộp) and the tones typed, wherever they stand (hoà = hòa).
6. **A newer call ends an older one** (`search_turn`): the older returns what it has and its caller, a cancelled Swift task, drops it.
7. Hidden conversations are left out, as the official client shows them only by their PIN.

Measured on a synthetic store of 404,270 messages (570 MB, cloud Linux machine, release): first build 7.7 s, index 32 MB, catch-up 91 ms, searches 0.6 to 40 ms. Worst case 2.7 s: a word with accents that no message has while its plain form is common; typing on ends it.

Limits: `messages.rowid` below 4,194,304 and dates before 2039; an indexed row whose text is rewritten in place (other than unlocking) is found only by the words it kept.

## ADR-038: The search inside a chat reads the same index
Status: accepted and implemented (2026-12-22). Replaces the matching rule of ADR-025 for messages in memory and in the store, and the scan of ADR-036 item 5 as the normal path.

Context: the search inside a chat scanned the conversation, needed exact accents and matched pieces of words, while the search across conversations (ADR-037) did neither. The official client serves both from one table per account, with a conversation filter. One index per chat was ruled out: it would only cost space.

Decision:
1. **One index, filtered.** `SearchIndex::search_chat` adds `+rowid IN (SELECT (ts_ms << 22) | rowid FROM store.messages WHERE conv_id = ?)` to the match; the store's own `(conv_id, ts_ms)` index answers it, so nothing new is stored. The unary `+` is required: without it FTS5 is probed once per message of the chat and a search takes minutes.
2. **One handle.** `Store::search_index` hands out the `SharedSearchIndex` that both `CoreStore` and the store worker use, so there is one connection and one writer.
3. **It never waits.** While the index is not built, is busy or is broken, and for a query without any word (an emoji), the page comes from the scan. The scan decodes each row and applies the same rule in Rust; the SQL functions `olaz_fold` and `olaz_contains` are gone.
4. **One rule** (`SearchQuery` in `search_text.rs`) for the index, the scan and the messages in memory: ADR-037 item 5. A query without a word is looked for as it is. Lost on purpose: matches in the middle of a word, and punctuation next to a word ("50%" also finds 500).
5. **The newest search wins.** The worker keeps the op id of the newest in-chat search; an older one stops with what it has. ADR-036 rejected this for callers still waiting; the only caller is the search field, whose older task is cancelled.
6. `catch_up` returns at once when `PRAGMA store.data_version` says nothing was committed since the last one.

Measured (same synthetic store, one chat of 40,000 messages, page of 200): a word nobody wrote 0.6 ms against 399 ms for the scan; common words 44 to 51 ms against 23 to 55 ms; the worst case of ADR-037 261 ms against 399 ms.

## ADR-039: Calls in Rust, next to `ZaloCall`
Status: accepted 2026-12-23. On by default in the macOS app since beta 13, after the user's own voice and video calls with a phone. The switch in Settings ▸ Chung (`olaz.rustCalls`) goes back to VNG's `ZaloCall` (`CallBridge`, `ZaloVoiceCallProtocol.swift`), for both kinds of calls.

Context: calls need VNG's signed `ZaloCall`, which exists for macOS and Windows only, so a Linux version of Olaz cannot call. zalux-r (GPL-3.0-only) has a call engine in Rust that talks to Zalo's relay itself.

Decision:
1. **A crate of its own, `olaz-call`**, over `olaz-api` for the signals. `olaz-core` does not depend on it. An app connects it with two calls: `CallEngine::new` and `CallEngine::handle_event` from `CoreHost::voip_control`.
2. **The protocol is ported from zalux-r**, file by file (headers and `NOTICE.md` name the source). The signal table is checked against `ZaloVoiceCallProtocol.swift`; signal 12056 (voice to video) and the extra answer fields are known only from zalux-r.
3. **Devices sit behind the trait `CallHost`**: microphone and loudspeaker (16 kHz mono samples), echo cancellation, camera, H.264 encoder and decoder. `olaz-call-devices` is a ready one, with the same code on Linux and macOS except for the camera: `cpal` for sound (PulseAudio's protocol, which PipeWire speaks; ALSA; CoreAudio), `sonora` (WebRTC's echo canceller and noise suppression in Rust), and OpenH264 built from Cisco's sources. Cameras implement the trait `Camera`; Linux has `V4lCamera`. An app gives it a `CallScreen` to draw on. zalux-r starts an `ffmpeg` process for video and a `pipewire` one for the echo instead, which must be installed.
4. **Opus is `opus-rs`**, a Rust port of libopus, so no C library has to be built for each target. Its packets and libopus's were decoded by each other with the same quality.
5. **One task owns a call.** The app, the realtime events and the media threads reach it through one queue. Three threads carry the media: receiving, the microphone, and the upkeep.
6. **Strangers cannot steer a call.** Media and direct addresses count only after SRTP authentication or when the peer announced them through the server. No public STUN server is asked: the relay already tells our address.
7. **The macOS app takes camera and H.264 from the system.** `olaz-ffi` (`calls.rs`, `CoreCalls`) uses only the sound of `olaz-call-devices` (its feature `video` is off there). Swift films with AVFoundation, encodes with VideoToolbox and hands the peer's frames to an `AVSampleBufferDisplayLayer`, which decodes them (`CallVideo.swift`). So no copy of OpenH264 ships in the Mac app, and the patent question below does not arise there. The call's state for the window is `RustCalls.swift`, the window `CallWindow.swift`; ring and ringback tones are made in code.
8. **The status texts are in `olaz-call`** (`CallPhase::text`), so that every app says the same.
9. **A voice call stays a voice call.** The apps lock the camera button in one, as Zalo PC does ("Camera chỉ dành cho cuộc gọi video"). A phone refuses to turn on video in a voice call with a computer without asking it, also with VNG's own `ZaloCall` (tried 2026-12-23). `olaz-call` still answers signal 12056, should a peer ask.
10. **Our video follows the line.** The peer's receiver reports set its bit rate (`pace.rs`: 1 Mbit/s at first, 150 kbit/s to 1.5 Mbit/s, by loss and round trip), and packets it reports missing are sent again. The first real calls sent a fixed 700 kbit/s, which smeared with movement; the phone itself sends about 1.5 Mbit/s. The bits must also fit the picture: a Mac sends at most 480 lines (`H264Encoder.sentSize`), whatever the camera gives. An iPhone as the camera gives 1920x1080 also when asked for less, and sent like that it still smeared (2026-12-23). Read from ZaloCall, whose picture was smooth with the same camera: packets leave at 2.5 times the bit rate instead of a frame at once (`outbox.rs`), a picture is stamped when it reaches the app, not when it was filmed, and a sender report names the clock as it stands. ZaloCall itself gives a phone at most 800 kbit/s and 360 lines.
11. **Group calls run on the same `CallEngine`**, one call at a time of either kind (2026-12-23, `group/`, `engine/group.rs`; ported from zalux-r's `group_*.rs`). `start_group`, `add_people` and the methods of 1-1 calls steer them; `CallHost::members`, `speaking` and `member_frame` report them, and `CallUpdate::peer_id` is `g` and the conversation's id. A host whose `group_calls` is false never sees one. The macOS app shows them since beta 13 (`CoreCalls.start_group`, a tile and an `AVSampleBufferDisplayLayer` for each member). Everybody sends one stream to Zalo's media server. Its packets carry no authentication tag, so a member's key and rollover counter are found by what decrypts to Opus or H.264; only packets from the server's address are read. Refusing one sends 12436 with status 3 inside `data`, as ZaloCall does; that another device then stops ringing is untried. Olaz stops ringing when a `group_end_call` names our own account: we answered or refused elsewhere. Tested between engines over a copy of the server (`testing::FakeGroup`); real calls (2026-12-23): from Linux with one other member, sound and pictures in; from the Mac with two others, where our own picture was jerky and theirs a little.

    When a group call ends (2026-12-28, after a friend's video call on Linux ended by itself; which of these it was is not known): a `group_end_call` from whoever began it, an end packet of the media server and refused pings each ended the call at once, while the others still talked. Now each is only a hint: the call ends when nobody was heard or seen for 2 s after it (12 s for pings). Whether Zalo itself closes a call whose starter leaves is not known; if it does, the others fall silent and we end 2 s later.

    What ZaloCall 26.12.10 does with group video, and Olaz since that call (`group/layers.rs`, `rtp::Layer`; which difference made the picture jerky is not proven): the server may number the packets anew, so order and loss go by the counter in header extension 12, one for each picture quality, and the key stream uses neither the packet number nor a rollover. A receiver asks for missing packets with RTCP 205/14 (not 205/1) at once and again after 100 ms, and the sender answers from its last packets. Extension 3 is the time of sending, stamped anew on a packet sent again. A receiver changes to another quality only at a key frame, and a sender makes at most one key frame a second. We send one quality; ZaloCall sends three, and asks for a smaller one when there are many tiles, as we do.
12. **Devices can be chosen during a call.** `Sound` (microphone, loudspeaker) and `CallDevices` (those and the camera) list, `choose` by an id that stays the same after a restart, and change a running call at once; the app keeps the choice. While a chosen device is away the system's stands in. The Mac chooses its camera in `CallVideo.swift`. A camera that shares one with a phone may silence that phone, so none but the first is opened on Linux without being chosen.
13. **A call goes on without a microphone**, 1-1 and in groups: `Sound::start` fails only without a loudspeaker, silence is sent, and `CallPhase::OwnMicrophone(false)` tells the app when no sample came for 3 s, also when the microphone is unplugged during the call. PulseAudio's stand-in on a machine without one, the monitor of the loudspeaker, counts as none. A Mac whose microphone Olaz may not use still refuses to call, with the way to the setting.

Not done: joining a group call that already runs from its message (12043), sharing this screen, answering "busy" to a second caller (it rings out), the camera portal that a sandboxed Linux app needs.

Costs: `olaz-ffi` and `olaz-call-devices` need Rust 1.91; the feature `video` needs a C++ compiler, and on Linux `libasound2-dev` and `libclang`. Echo cancelling and noise suppression take about 8 % of one core. H.264 is covered by patents in some countries; Cisco pays for its own binaries only, so a Linux release should not contain the compiled encoder (loading Cisco's binary at run time is the `libloading` feature of `openh264`).

Tried in real calls on macOS (2026-12-23): voice and video with one phone. Not tried: mobile data, other phones. `ZaloCall` stays as the fallback.

## ADR-040: Phone sync and phone backup in Rust, off the actor
Status: implemented (2026-12-22); Olaz macOS uses the phone sync since beta 13. ADR-039 is the calls work.

Context: "Đồng bộ tin nhắn" (transfer-sync-v2, phone to computer) and "Sao lưu tin nhắn từ máy tính" (computer to phone) were Swift, running two VNG WASM modules in JavaScriptCore. Neither can run on Linux.

Decision:
1. **`olaz-sync` holds the formats**: keys, ciphers, zstd, protobuf, the request plan and the waiting rules. No network and no store. No WASM is needed: the phone's records open with X25519 + HKDF + ChaCha20-Poly1305 (scheme read from zalux-r, GPL-3.0-only, credited in `NOTICE.md`), and the backup cipher was worked out from the official module's own hashing.
2. **`olaz-core` runs the transfers outside the actor** (`phone_sync::PhoneSyncRunner`, `pc_backup::create_backup`), as ADR-033 does for what `CoreState` does not read. The runner writes message rows straight to the store and hands the actor `Command::PhoneSync(SyncWrite)`, the only way it touches the state. This is plan decision D6 for the Rust path.
3. **The host's part**: forward `Host::mobile_sync` to `PhoneSyncRunner::on_events`, call `take_offer` from `offer_first_login_transfer`, show `watch()`, call `cancel` before signing out, and give `create_backup` a file path in the account's folder.
4. **Differences from Swift**, each a fix: a batch download is tried three times and a lost one fails the transfer instead of only being logged; waiting ends when batches stop arriving, not at a fixed 180 s; a second sync keeps the reactions already known; self-destruct times are kept; zstd is built in, where Swift needed Homebrew's library.
5. **Olaz macOS uses the phone sync** (changed 2026-12-23): `CoreEngine.start_phone_sync` / `cancel_phone_sync` and `CoreHost.phone_sync_changed` are the whole FFI. `FfiHostBridge` feeds the runner the phone's events and cancels it before the domains are reset, so Swift keeps only the card. The Swift/WASM path and `download_sync_batch` in the FFI are gone. The backup to the phone stays in Swift.

Evidence: sealed records checked both ways against the official modules (fixtures in `olaz-sync/tests`); `olaz-core/tests/phone_sync.rs` runs whole transfers against a fake phone that encrypts like the real one. With a real phone (Olaz macOS test build, 2026-12-23): 694 conversations and 405,673 messages in about 2 minutes, every batch opened, all but 3,271 delete / undo markers imported. That Mac already held nearly all of them; a first sync into an empty store and the backup to the phone have not been tried for real.

## ADR-041: Olaz for Linux is a GTK 4 app over `olaz-core`; 1-1 E2EE gets a Rust crate
Status: accepted 2026-12-23, in main with PR #100, released with 0.1.0-beta.13. The macOS app does not change.

Context: `olaz-core` builds and passes its tests on Linux. Missing there were a host, a window, and what still lives only in Swift.

Decision:
1. **GTK 4 with libadwaita, through gtk4-rs.** The deciding test was typing Vietnamese. The same Telex text went through fcitx5 and ibus into a small GTK app and a small GPUI app (the toolkit of zalux-r). GTK gave the right text with both. GPUI lost letters with ibus. With fcitx5 it received the raw keys, which may be the test setup.
2. **`linux/` is its own Cargo workspace.** `rust/` is built on macOS runners, which have no GTK. The lock file carries the same versions as `rust/Cargo.lock`.
3. **`linux/src/host.rs` implements `Host`**, `model.rs` turns `CoreChanges` into rows with the Mac's window rules, and only `ui/` knows GTK.
4. **`olaz-e2ee` does what `ZaloE2EEManager.swift` does** around `olaz-signal`, with the same preference keys and JSON, so one store works in both. Two rules differ from Swift. A store that cannot be read or parsed turns encryption off; it never makes a new identity, which would replace the account's key on the server. Building sessions and encrypting run one send at a time.
5. **It looks like the macOS Olaz.** The user chose this on 2026-12-23 over a Telegram Desktop and a GNOME look; both were removed.
6. The Mac keeps JavaScript as the authority (ADR-015). It can move to this crate after the shadow evidence is in; `e2ee_signal`, `e2ee_deliver_reports`, `e2ee_connected` and `send_e2ee_*` are the calls to replace.

Checked by the user on 2026-12-23, Ubuntu on ARM: login with a real account, 1-1 calls with a phone. Not checked yet: an encrypted chat with a real phone, a real GPU; `linux/README.md` has the full list.

## ADR-042: AI agents use the running Olaz over MCP
Status: accepted 2026-12-24, for Linux and the Mac (`rust/crates/olaz-agent`).

Context: the user wants agents to do in Zalo what a window can. Zalo allows one PC session per account, so an agent with a login of its own would sign Olaz out.

Decision:
1. **The running app is the MCP server**, on a Unix socket in its data folder that only answers the same user (its peer credentials). The app's own binary with `--mcp` is what an agent starts: it joins stdin and stdout to that socket and holds no login. No second program to install.
2. **The user picks the chats, one by one, and nothing is picked at first.** The app tells the server what is allowed (`Access`) after every change. Hidden chats are left out, and nothing is allowed until it is known which are hidden, before the login, or while the app lock is on.
3. **No question before a message goes out, a limit instead** (the user's choice, 2026-12-24): 5 messages, files and reactions in any 60 seconds for all agents together, or 10, 20, 30 or none. A recall needs sending to be allowed and does not count.
4. **One server for both apps.** `olaz-agent` holds the tools, the limit and the socket; an app gives it the core, `Access` and a `Host` (the photo as a JPEG, message numbers, where the news goes). On the Mac `olaz-ffi` `agent.rs` passes it on to `AgentAccess.swift`.
5. **An agent is not the window.** It never reads `next_changes` (one reader), never sends `OpenConversation` (it would move the user's open chat and mark it read), and reads messages from a read-only connection to the store. `React` and `Recall` do nothing on a message outside the core's window, so `ensure_message_loaded` comes first.
6. **Any file may be sent, but hidden ones and Olaz's own data.** The user did not want one picked folder (2026-12-24); the two exceptions are ours, for keys and hidden chats. Links and `..` are followed first; a hidden folder hides all below it; the app names every place it keeps files in (messages, caches, cookies, logs, preferences), and each is told by inode, since macOS has a second path to every file. Folders are refused. The server opens the file once on a thread of its own, so when macOS asks about Desktop, Documents or Downloads neither the app nor the agent hangs. The app then sends the file as its window would. An upload goes on without the agent, which hears "still uploading" after 50 s: agents give up on a call after about a minute and would send it again.
7. **The mark of `wait_for_messages` is a row and two dates** (`Arrivals` in `olaz-store`, 2026-12-24). A row number alone lost messages: SQLite gives the number of a deleted newest row away again, a late message was measured against the newest one and taken for history, and thousands of synced rows held up the news behind them. So: new is what has a later row, or a later date than all rows seen; history is what is dated before the agent began to wait. The cursor also names the store by its creation time; in another one only the dates count. It is text, holds no state in the app, and gives the same answer again when one was lost.
8. **A download is a copy in the user's Downloads folder**, as the window makes it, and allowed with "Chỉ đọc" since nothing is sent. Asked again, the same copy is named. An original photo is shown only up to 750 KB, as the Claude apps take no answer over 1 MB; a larger one, or one in a format agents cannot read, goes through `download_file`.

Rejected: an agent with its own login (above); a box in Olaz that asks before each message (the user does not want it).

Known limits: no stickers or folders; an agent that was tricked can send a private file that is not hidden, and one with a shell of its own can copy a hidden one first; new messages are found by asking the store once a second while an agent waits. What an agent reads leaves the computer for its AI service, and a message can be written to trick it; points 2, 3 and 6 bound that, they do not prevent it.
