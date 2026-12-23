# Zalo for macOS — Reverse Engineering Notes

## 1. Official Zalo PC (`ZaloSetup-universal-26.10.20.dmg`)

| Fact | Value |
|---|---|
| Bundle ID | `com.vng.zalo` |
| Version | 26.10.20 (build 26.10.20.3253) |
| Runtime | **Electron 22.3.9** (Chromium 108), universal (arm64 + x64) |
| App size | 762 MB installed; `app.asar` 180 MB |
| Native Helpers | `ZaloHelper.app/Contents/MacOS/ZaloCall` (Qt/VoIP), `ZaloCap` (screenshot) |

## 2. Architecture Study: `lebad280324/zalolite`

Static analysis of `/Applications/Zalolite.app/Contents/Helpers/ctdozlite-core` (SHA-256 `69a0ff55473c16c9650bd9514fa964587f2f97c4b0112d0a66d5ca2d40e15242`, Universal arm64/x86_64):
- Links only **15 macOS system frameworks/dylibs** (AppKit, CoreGraphics, OpenGL, CoreAudio, AudioUnit, CoreVideo, Carbon, etc.) with **zero WebKit, Chromium, Node.js, or Electron helpers**.
- Uses a pure native protocol core talking directly to Zalo's Web/PC APIs (`zpw_ver=694`, `zpw_type=30` / `23`) over HTTPS + binary `zpw_ws` WebSockets + local SQLite storage.

## 3. Zalo Wire Protocol Implemented in Olaz (`Sources/Olaz/ZaloRuntime/Protocol/`)

### 3.1 Handshake & Request Signing (`ZaloCrypto.swift`, `ZaloSessionClient.swift`)
- **IMEI:** `<lowercase-uuid>-<md5(userAgent)>` (69 chars).
- **`signkey`:** `MD5("zsecure" + tag + sortedParamValuesJoined)`.
- **ParamCipher v2:** Derives 16/32-byte key + encrypts JSON payload via AES-CBC PKCS#7 Base64, URL-safe transport via `zcid`, `zcid_ext`, `enc_ver=v2`.
- **64-bit IDs:** Server `msgId`/`cliMsgId`/`globalMsgId`/`uidFrom`/`idTo` exceed `Double` integer precision (`2^53`); `JSONLossless` quotes `>= 15`-digit integers prior to `JSONSerialization`.

### 3.2 QR Authentication Flow
1. `GET https://wpa.chat.zalo.me/api/login/reqqr` (`signkey` tag `"reqqr"`) -> `token_id`, `qr_cnt`, `chk_wait_scan`, `chk_wait_cfirm`.
2. Long-poll `chk_wait_scan` (HTTP `408` = retry) -> user profile preview.
3. Long-poll `chk_wait_cfirm` (HTTP `408` / `error_code=18012` = waiting confirmation) -> `zpw_sek` cookie.
4. `GET /api/login/getLoginInfo` (`signkey` tag `"getlogininfo"`, `zpw_ver=695`, `zpw_type=23`) -> decrypt AES response for `zpw_enk`, `dkey`, `send2me_id`, `zpw_service_map_v3`, and `zpw_ws`.

### 3.3 Realtime WebSocket (`ZaloWebSocket.swift`)
- URL must include `/` before query string (`wss://ws*-msg.chat.zalo.me/?zpw_ver=695&zpw_type=23&t=<ms>`).
- Binary frame header: `u8 version | u16 LE cmd | u8 subCmd | UTF-8 JSON envelope`.
- Key commands: `1` (`AUTHEN` -> returns `cipherKey`, `ctrl_qCmds`, `qCmds`), `2`/`4` (ping keep-alive every 15s; the server answers each `2` with a `2` carrying the same `eventId`, and the official client reconnects when the answer stays out: 5s timeout, then `PING_PONG` retries), `501` / `521` (1-1 / group push), `510` / `511` / `513..518` (pull queues, paginated via `more == 1`), `533` -> `570` (`GET_MSG`), `601..604` (control/typing/seen/VoIP).
- Payload encryption (`encrypt`): `0` = plain JSON, `1` = AES-GCM-16 (`iv(16)|aad(16)|ct||tag(16)`), `2`/`3` = AES-GCM-16 + gzip/zlib inflate (after URL percent-decode + Base64 decode).

### 3.4 Multi-Host Failover (`ZaloDomains.swift`)
- Routes per logical service (`chat`, `group`, `friend`, `profile`, `file`, `sticker`, `reaction`, `conversation`, `group_board`, `group_poll`, `group_cloud_message`, `alias`) across `SERVICE_MAP_V3` candidates; promotes the winning host. A GET fails over on HTTP `404`/`5xx` or network errors; a POST only on `404` or when no connection was made, because the first host may already have posted the message (never on `ZaloSessionError`).
- The official client repeats a send only for `ERR_NO_NETWORK` and `ERR_CONNECTION_TIMED_OUT` (request not sent), never for `ERR_CONNECTION_TIMED_OUT_SENT` or an HTTP error (`_shouldRetry`); after an HTTP error the next request uses another host (`switchNextDomain`).

### 3.5 Native Call Helper (`CallBridge.swift`, `ZaloEngine+CallHook.swift`)
- Used only when "Gọi điện bằng Olaz" is off; Olaz's own calls are in 3.14.
- VNG's signed `ZaloCall` (`ZaloHelper.app`) communicates over encrypted UNIX domain sockets (`AES-128-CBC` `$`-framed chunks).
- With the switch off, Olaz starts `ZaloCall` once the session is ready, like the official `launch_native_in_startup` (default 1), keeps it running between calls, and kills it on quit or account change: it does not exit when its sockets close.

### 3.6 Folder messages (`olaz-media/src/folder_zip.rs`, `reduce/media.rs`)
- The client zips the folder itself: no compression, the folder at the top, hidden files included, named `<folder>.zip`.
- The message is the normal `asyncfile/msg` with `fType` 2 (a file is 1), `fileCount`, and `fdata` = `{type, cntImg, total, ver: 2, suffix: "[ZaloPC_Folder]"}` as a JSON string; `type` 2 is a photo album (over 50 photos, or over 80 %), else 1. E2EE chats carry the same fields inside the encrypted file params.
- The size limit applies to the total raw size of the files. Shown as "[Thư mục] <name>" in the chat list, quotes and notifications.
- macOS `zip` and `ditto` do not set the UTF-8 name flag, so Olaz writes the zip itself.

### 3.7 Link card (`olaz-api/src/links.rs`, `olaz-core/src/links.rs`)
- Read: `GET file /api/message/parselink {link, version: 1, imei}`. A card needs a thumbnail, or both a title and a description. E2EE chats use the same call, so Zalo's server sees the link.
- Rules (`_checkInputLink`): exactly one link in the draft, at most 500 characters, not while quoting. While typing, the link counts once a space follows it; a pasted one counts at once. A message waits at most 2 s for its card, then goes as plain text.
- Send: `POST group /api/group/sendlink`, `POST chat /api/message/link`, or endpoint `link` for 1-1 E2EE (ciphers in the order msg, href, src, title, desc, thumb, prmE2EE).

### 3.8 Remove friend
- `POST friend /api/friend/remove {fid, imei}`. The conversation stays and the person becomes a stranger.

### 3.9 Group invite links
- `zalo.me/g/…` and `zaloapp.com/g/…` open the group sheet (`GROUP_PREVIEW`): `GET /api/group/link/ginfo` (members from `admins` + `currentMems`, `type == 2` is a community; codes 227 / 228 = missing / expired link), then `/api/group/link/join` with `clientLang`. `/api/group/link/detail` is only for the link of one's own group.

### 3.10 Delete for me, delete conversation
- `ownerId` is my own uid for my messages, never the wire's `"0"`. In a 1-1 chat `destId` is my uid when the other person sent the message.
- E2EE messages use `/api/e2ee/pc/message/delete` and `/api/e2ee/pc/group/deleteMsg`; deleting an E2EE 1-1 chat uses `/api/e2ee/pc/message/deleteconver`.
- Deleting a conversation names its newest message the server knows in `conver` (`ownerId`, `cliMsgId`, `globalMsgId`); without one there is no call.
- The official client queues a failed delete and sends it again; Olaz does not.

### 3.11 Other calls matched to the official client (PR #95, read from 26.12.10)
- GIF: `POST` with the params in the URL; in a 1-1 E2EE chat, encrypted to `/api/e2ee/pc/message/gif`. Auto-delete setting: also `POST` with the params in the URL.
- Unread mark: rows `{id, cliMsgId, fromUid, ts}` to add (`"-1"` for the two ids when no message is named), `{id, ts}` to remove.
- Reply: `qmsgCliId` is the quoted message's client id, the owner of my own message is my uid, and `qmsgType` / `qmsgAttach` / `qmsgTTL` describe a quoted photo, file or voice message.
- `ttl` (self-delete time) goes with every kind of message, not only text.
- "Báo xấu": a person goes to `/api/report/abuse-v2`, a group to `/api/social/profile/reportabuse`.

### 3.12 Group events about me (`_processGroupCtrlEvents_old`)
- Official: a `leave`, `remove_member` or `block_member` naming me deletes the chat and writes no line. Olaz keeps the chat, its history and its name, unless the group was left in Olaz itself.
- `new_link` (`{groupId, info: {group_link}}`) writes "Link mời tham gia nhóm: <link>". The shape comes from the official code; it has not been seen live.

### 3.13 App lock (`AppLock.swift`)
- Local only, no server call. Official: `⌘L`, a 4-character code, PBKDF2-SHA256 with 210,000 rounds, locked at every start, no idle lock; six wrong tries block for 3 minutes, then 6, 9…
- Olaz: 4 digits, kept in the preferences as salted PBKDF2; the block survives a restart (the official one does not). "Đăng xuất" on the lock screen is the way out of a forgotten code.

### 3.14 Calls (`olaz-call`, `olaz-api/src/calls.rs`)
Ported from zalux-r and compared with ZaloCall 26.12.10. Design, group video and what is not done: ADR-039 in `rust/DECISIONS.md`.
- Signals go to `voice_call /api/voicecall/*` (`requestcall` 401, `request` 416, `ringring` 407, `answer` 402, `answerack` 408, `cancel` 405, `endcall` 409, `conf` 12006; groups under `group/`, 12433 to 12447) and come back as `voip` events on the WebSocket.
- Only `request` (`group_request` for a group) is an incoming call. `ring_ring` means that the other phone rings, and it goes to every device of the caller.
- Media goes over UDP through Zalo's relay, or straight between the two sides when a direct path answers. 1-1 calls use SRTP (AES-128 counter mode, HMAC-SHA1), Opus and H.264. Group media goes through Zalo's server and has no authentication tag.
- `conf`: `isOnMic` 1 means muted; camera and microphone are reported one at a time, -1 is unchanged.
- A group call answered or refused on another device arrives as `group_end_call` with our own id in `fromId`. Refusing one sends 12436 with status 3 inside `data`.
- Voice to video: Zalo PC only declares 12056 `requestaudio2video` and locks the camera button ("Camera chỉ dành cho cuộc gọi video"). A phone that tries it with a computer is told that the version does not support it, with ZaloCall too.

### 3.15 History sync from the phone (`olaz-sync`, `olaz-core/src/phone_sync.rs`)
- `transfer-sync-v2` over `zpw_ws` cmd 590 / 591. A request names at most 30 conversations (`oneone/<global id>`, `group/<global id>`); the phone uploads encrypted batches that the computer downloads.
- The phone seals one metadata record to our identity and one-time keys (Curve25519, HKDF, ChaCha20-Poly1305) and signs it; opening it gives the session that opens the message records. The content is protobuf, compressed with zstd. No VNG file is needed (ADR-040).
- Android leaves `content://…` as the text of a photo it sent, and a group call comes as a `chat.recommended` card with the action `recommened.groupcall`. Olaz drops the path and, like Zalo PC, the card.

### 3.16 Reminders (`olaz-api/src/reminders.rs`)
- 1-1: `POST group_board /api/board/oneone/create {objectData, imei}`. `objectData` is a JSON string with `toUid`, `creatorUid` (my uid), `type` 0, `color`, `emoji`, `startTime`, `duration` -1, `params` `{title}` as an object, `needPin`, `repeat`, `src` 100. Creating one failed while `creatorUid` and `src` were missing.
- Group: `/api/board/topic/createv2` with `params` as a string, then `pinv2` to pin.
- Refusals: 166 no permission, -20017 not friends, -20018 blocked.

## 4. Sao lưu tin nhắn từ máy tính (PC → mobile backup)

Read from Zalo PC 26.11.10 (`pc-dist/lazy/main-startup.*.js` backup-msg controller, `pc-dist/shared-worker.*.js` `BackupWorker`,
`compact-app-pc.*.js` socket API). Olaz: `ZaloPCBackup.swift` (file format), `ZaloEngine+PCBackup.swift` (flow),
`JSModules/zalo-zproto-backup.js` (the official wasm-bindgen glue, module `dGpS`), Cài đặt ▸ Dữ liệu ▸ "Sao lưu tin nhắn".

- Strings: `STR_BACKUP_MSG_*` ("Sao lưu tin nhắn văn bản Zalo PC để khôi phục trên điện thoại", "Tạo bản sao lưu mới sẽ thay thế
  bản sao lưu hiện tại."). Remote config `backup_msg` defaults: `chunk_size` 3145728, `max_file_size` 0, `backup_ttl_ms` 3 days,
  `encryption_enabled` true, `crypto_version` 1, `db_format_version` 1, `backup_progress_weight` 90.
- WebSocket `BACKUP_MSG` (`requestAsyncV2`, body = `data` + `reqId`): 631 create → `data {reqId, err, bkid, server_nonce}`;
  630 init with `data {pc_device_name (os.hostname), min_msg_ts 0, size, original_size, msg_count, thread_count, crypto_version,
  db_format_version, checksum, bkid, client_salt}` → `{bkid}`; 632 metadata → `data.metadata {bkid, size, created_time,
  expired_time, pc_device_name}`, `error_code` 1001 = no backup; 633 signal restore on the phone; 634 configs
  (`data.configs.retention_time`). A session (631) is good for 29 minutes. `client_salt` = 32 random bytes, base64.
- File: only the Message store. Scopes = every conversation (partition = PC uid, groups `g…`), dropped when Zalo gives no global id
  (`GET_BACKUP_NOISED_IDS`: friends `getGlobalIdsFromUserIds` = `/api/gid/encrypt`, groups `globalId` of the group info).
  Blocks of ≤ 5000 messages (msgId ascending), each: `transform2CrossData` (uids → global noised ids; a message whose sender,
  quote owner or contact card can't be mapped is dropped) → `proto.Sync2.Message.SyncChunk {platform 3 (PC), partitions
  [{id "oneone/<gid>" | "group/<gid>", messages}]}` → zstd → `ZprotoBackupCryptoSession(server_nonce bytes, client_salt bytes,
  key).encryptMessage` → appended to one file as `u32 LE length + block`. `key` = `concat(qg/u.c, qg/u.a, ta)` XOR `qg/u.d`
  (64 bytes, in `ZaloPCBackup.sessionKey`). `checksum` = lowercase hex SHA-256 of the file.
- Message fields (`un`): msgType map `xi` (text 0, photo 3, voice 6, sticker 10, contact/link 12, location 18, video 19,
  file 22, gif 23, …), status map `Li` (PC 1 → 3), attach = the PC `message` object (`action, params, title, href, thumb,
  description, type, childNumber, catId, id`), content = text for text messages only.
- Upload: `POST <backuppcmobile domain, default https://bkpc2mb.zaloapp.com>/api/backuppc2mb/upload?zpw_ver&zpw_type`
  (cmd 13538), multipart `param` = encodeAES(`{bkid, batch_data: JSON {last, chunk_id (1-based), total_chunk, size}}`) and
  `file_data` (`backup_chunk`, `application/octet-stream`). 60 s timeout; retry on server errors 112 / 220 and timeouts.
- Olaz differences: zstd frames of stored (uncompressed) blocks; no resume, spam lock or cooldown; messages Olaz keeps only as
  display text (info lines, cards, polls, calls) and end-to-end encrypted ones are left out.
