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
4. `GET /api/login/getLoginInfo` (`signkey` tag `"getlogininfo"`, `zpw_ver=694`, `zpw_type=30`) -> decrypt AES response for `zpw_enk`, `dkey`, `send2me_id`, `zpw_service_map_v3`, and `zpw_ws`.

### 3.3 Realtime WebSocket (`ZaloWebSocket.swift`)
- URL must include `/` before query string (`wss://ws*-msg.chat.zalo.me/?zpw_ver=694&zpw_type=30&t=<ms>`).
- Binary frame header: `u8 version | u16 LE cmd | u8 subCmd | UTF-8 JSON envelope`.
- Key commands: `1` (`AUTHEN` -> returns `cipherKey`, `ctrl_qCmds`, `qCmds`), `2`/`4` (ping keep-alive every 15s; the server answers each `2` with a `2` carrying the same `eventId`, and the official client reconnects when the answer stays out: 5s timeout, then `PING_PONG` retries), `501` / `521` (1-1 / group push), `510` / `511` / `513..518` (pull queues, paginated via `more == 1`), `533` -> `570` (`GET_MSG`), `601..604` (control/typing/seen/VoIP).
- Payload encryption (`encrypt`): `0` = plain JSON, `1` = AES-GCM-16 (`iv(16)|aad(16)|ct||tag(16)`), `2`/`3` = AES-GCM-16 + gzip/zlib inflate (after URL percent-decode + Base64 decode).

### 3.4 Multi-Host Failover (`ZaloDomains.swift`)
- Routes per logical service (`chat`, `group`, `friend`, `profile`, `file`, `sticker`, `reaction`, `conversation`, `group_board`, `group_poll`, `group_cloud_message`, `alias`) across `SERVICE_MAP_V3` candidates; promotes winning host and fails over only on HTTP `404`/`5xx` or network errors (never on `ZaloSessionError`).

### 3.5 On-Demand Native Call Helper (`CallBridge.swift`, `ZaloEngine+CallHook.swift`)
- VNG's signed `ZaloCall` (`ZaloHelper.app`) communicates over encrypted UNIX domain sockets (`AES-128-CBC` `$`-framed chunks).
- Olaz launches `ZaloCall` **only** when placing or receiving a call and calls `reset()` to terminate it as soon as `callState` returns to `"free"`.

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
