# Olaz

**An unofficial, reverse-engineered native macOS client for [Zalo](https://zalo.me).**

Olaz is a SwiftUI app on top of a protocol engine whose core subsystems live in Rust. There is no `WKWebView`, no Electron and no Node.js sidecar. Calls run inside Olaz too; VNG's signed `ZaloCall` is started as a helper process only when Olaz's own calls are switched off in Settings. A version for Linux over the same Rust core is in [`linux/`](linux/README.md).

- **UI and app logic**: Swift 6 / SwiftUI (`Sources/Olaz/App`, `Shell`, `Views`, `ZaloRuntime`).
- **Protocol core**: a Rust workspace (`rust/`, crates `olaz-agent`, `olaz-api`, `olaz-call`, `olaz-call-devices`, `olaz-client`, `olaz-core`, `olaz-crypto`, `olaz-e2ee`, `olaz-ffi`, `olaz-json`, `olaz-media`, `olaz-net`, `olaz-signal`, `olaz-store`, `olaz-sync`, `olaz-wire`, `olaz-ws`) exported to Swift through UniFFI (`Sources/OlazCore`, `rust/build/OlazCoreFFI.xcframework`). It owns the app's state and decisions (`olaz-core`), signing and `ParamCipher`, the `zpw_ws` WebSocket, HTTP with service-map failover, the SQLite store, wire batch parsing, media download and cache, the history sync from the phone (`olaz-sync`), and voice and video calls (`olaz-call`, `olaz-call-devices`), plus `olaz-signal` for 1-1 E2EE. The Swift protocol layer retains only features not yet ported (E2EE JS runtime/shadow comparison, the backup to the phone, the host of `ZaloCall`, runtime installer; see `rust/MAP.md`).
- **JavaScriptCore**: still used in-process for two Zalo JS modules in `Sources/Olaz/JSModules/`: the Signal E2EE library (`zalo-e2ee.js`, being replaced by the Rust `olaz-signal`) and the backup to the phone (`zalo-zproto-backup.js`, which runs Zalo's backup WASM). The phone-to-Mac history sync is Rust (`olaz-sync`).

> [!IMPORTANT]
> **Unofficial project, not affiliated with or endorsed by VNG Corporation.** "Zalo" is a trademark of VNG.
> This is an interoperability and reverse-engineering research project. Using an unofficial client may
> conflict with Zalo's terms of service, so use it at your own risk with your own account.

## Tiếng Việt

Olaz là ứng dụng Zalo không chính thức, viết native cho macOS (giao diện SwiftUI, lõi giao thức bằng Rust qua UniFFI, một số module JS chạy trong JavaScriptCore). Bản cho Linux dùng chung lõi Rust, chưa phát hành. Dự án nghiên cứu khả năng tương tác, không liên kết với VNG; dùng với tài khoản của bạn và tự chịu rủi ro.

- Yêu cầu macOS 26 (Tahoe) trở lên. Bản phát hành là universal (Apple Silicon và Intel).
- Cài đặt: tải file DMG mới nhất ở [Releases](https://github.com/linhsayshii/olazpc-rust/releases/latest), kéo Olaz vào Applications. Bản phát hành được ký bằng chứng chỉ cố định của Olaz (giữ quyền micro, camera qua các lần cập nhật) nhưng chưa notarize, nên lần mở đầu sẽ bị Gatekeeper chặn. Chạy `xattr -dr com.apple.quarantine /Applications/Olaz.app`, hoặc mở app một lần rồi vào System Settings → Privacy & Security → Open Anyway. Mỗi file DMG/ZIP tải mới cần làm lại bước này.
- Zalo chỉ cho một phiên PC trên mỗi tài khoản: hãy tắt Zalo PC chính thức khi dùng Olaz.
- Tính năng chính: chat, nhóm và cộng đồng, mã hóa đầu cuối 1-1, gọi thoại và video, sticker, GIF, bình chọn, nhắc hẹn, thẻ phân loại, trò chuyện ẩn, zCloud, đồng bộ tin nhắn từ điện thoại.
- Mới từ sau bản 0.1.0-beta.12.1 (có trên `main` cho beta 13, chưa phát hành). Gọi điện, đồng bộ từ điện thoại và nhắc hẹn 1-1 đã thử trên tài khoản thật, phần lớn các mục khác thì chưa:
  - Gọi thoại và video, cả 1-1 và nhóm, chạy ngay trong Olaz, không cần trình gọi của Zalo. Chọn được micro, loa và camera trong lúc gọi. Nếu cuộc gọi gặp lỗi, tắt "Gọi điện bằng Olaz" ở Cài đặt ▸ Chung để quay về trình gọi của Zalo.
  - Chuông cuộc gọi đến và tiếng báo khi cuộc gọi kết thúc.
  - Đồng bộ tin nhắn từ điện thoại không cần cài thêm gì (trước đây cần zstd của Homebrew). Nếu mất một phần dữ liệu, Olaz báo lỗi thay vì lặng lẽ bỏ qua.
  - Bản Linux (GTK 4) với các tính năng của bản Mac. Chưa có bản tải về, bạn tự build theo [linux/README.md](linux/README.md) (Ubuntu, Debian, Arch, Fedora).
  - Tìm tin nhắn trên mọi cuộc trò chuyện, gõ không dấu cũng được. Tìm trong một đoạn chat cũng vậy. Cả hai dùng chung một chỉ mục cho cả tài khoản, không lập riêng cho từng đoạn chat nên không tốn thêm dung lượng.
  - Agent AI (Claude, Codex, Antigravity, Hermes Agent…) đọc và nhắn tin được trong những cuộc trò chuyện bạn chọn, tắt sẵn. Cách dùng và rủi ro: [docs/agent-mcp.md](docs/agent-mcp.md).
  - Bấm link nhóm thì hiện bảng tham gia nhóm ngay trong Olaz, không mở trình duyệt.
  - Gửi thư mục không cần tự nén.
  - Xem trước ảnh đang chờ gửi.
  - Thẻ xem trước link trước khi gửi.
  - Xóa bạn.
  - Khóa màn hình bằng mã 4 số (`⌘L`), hỏi mã mỗi lần mở app. Mã chỉ che ứng dụng, không mã hóa dữ liệu trên máy. "Đăng xuất" không còn phím tắt `⇧⌘L`.
  - Thẻ ngân hàng kèm mã QR giống Zalo PC.
  - Tự nối lại sau khi máy ngủ, đổi mạng hoặc mất kết nối ngầm.
  - Sửa lỗi:
    - Xóa tin và xóa hội thoại (kể cả ở Cloud của tôi) không đồng bộ sang điện thoại.
    - Tin đã thu hồi hiện lại nội dung.
    - Trả lời ảnh hoặc file mà người nhận không thấy ảnh thu nhỏ.
    - Ảnh, file, sticker, GIF không mang thời gian tự xóa.
    - GIF trong chat mã hóa gửi không mã hóa.
    - "Báo xấu" và đánh dấu chưa đọc gọi sai cách.
    - Gửi trùng tin hoặc GIF khi mạng chậm.
    - Tin mã hóa đang đọc được bị khóa lại sau khi mở app.
    - Cuộn lên không tải tin cũ.
    - Bản sao lưu tin nhắn cho điện thoại chỉ có 500 tin mới nhất của mỗi cuộc trò chuyện. Bản sao lưu đã tạo trước đó bị thiếu tin, bạn cần tạo lại.
    - Rời nhóm xong hiện lại một dòng không tên, nhóm mất tên sau khi bạn bị xóa khỏi nhóm, link mời mới của nhóm không hiện trong đoạn chat.
    - Không tạo được nhắc hẹn trong chat 1-1. Khi máy chủ từ chối, Olaz nay hiện lý do.
    - Ảnh kẹt ở "Không tải được ảnh" dù bấm "Thử lại".
    - Nhắn trước cho người chưa kết bạn thì đoạn chat mang tên và ảnh của chính mình.
    - Ảnh đồng bộ từ điện thoại Android hiện đường dẫn `content://…`, thẻ cuộc gọi nhóm hiện thành chữ "sendGroupCallMessage".
  - Bỏ menu "Nhà phát triển".
- Giấy phép GPL-3.0. Mã gốc và phần nghiên cứu giao thức do Quan Nguyen ([zalo-swift-re](https://github.com/qnguyen3/zalo-swift-re)); xem mục Credits.

## Supported platforms

| Item | Support |
|---|---|
| Operating system | macOS 26 Tahoe or later only (`LSMinimumSystemVersion` 26.0, `Package.swift` `.macOS("26.0")`). Older macOS is not supported. |
| Architectures | Release builds are universal: Apple Silicon (arm64) and Intel (x86_64). |
| Apple Silicon Macs | M1 or later: MacBook Air, MacBook Pro, Mac mini, iMac, Mac Studio, Mac Pro (2023). |
| Intel Macs | Only those that can run macOS 26: MacBook Pro 16-inch (2019), MacBook Pro 13-inch (2020, four Thunderbolt 3 ports), iMac (2020), Mac Pro (2019). Best-effort, less tested than Apple Silicon. |
| Linux | A GTK 4 app over the same Rust core, in [`linux/`](linux/README.md). Not released, so there is nothing to download: build it from source (see [Linux](#linux)). |
| Not supported | iOS, iPadOS, Windows. |
| Zalo protocol reference | Official Zalo PC for macOS 26.11.x (`zpw_ver=695`). |
| Sessions | Zalo allows one PC session per account. Quit the official Zalo PC while using Olaz. |
| Calls | Need microphone/camera permissions. Only the fallback, VNG's `ZaloCall`, needs the official Zalo runtime, which Olaz downloads in the background. |
| Account | A Zalo account and the Zalo mobile app for QR login. |

## Install

1. Download the latest DMG from [GitHub Releases](https://github.com/linhsayshii/olazpc-rust/releases/latest).
2. Open it and drag **Olaz** to **Applications**.
3. Releases are signed with Olaz's own fixed certificate ("Olaz Release Signing"), so microphone and camera permissions carry over between updates, but they are not notarized by Apple. macOS blocks the first launch (right-click → Open no longer bypasses Gatekeeper since macOS 15). Either run:

   ```bash
   xattr -dr com.apple.quarantine /Applications/Olaz.app
   ```

   or open Olaz once, then go to **System Settings → Privacy & Security** and click **Open Anyway**. Repeat after each new download.

Releases list SHA-256 sums for every artifact.

## Features

**Chat**
- Text with formatting, quotes, `@mentions`, reactions, stickers, GIFs, typing and read receipts, important / urgent messages, self-deleting messages
- Offline history in SQLite, older messages loaded while scrolling up
- Message search across every conversation (the field above the chat list) and inside one chat: accents are optional, words can be in any order, a click opens the chat at that message. Both read one index file (see [Message search](#message-search))
- Copy, forward, recall, delete with undo, pin, star, multi-select, swipe to reply
- 1-1 end-to-end encryption (Signal, Zalo's variant)
- One message to up to 10 friends ("Gửi tin đồng thời"), quick messages (`/`)

**Sending**
- Photos, videos and files up to the server's limit (1 GB), by picker, drag and drop or `⌘V`
- Whole folders, zipped by Olaz while sending
- Preview of the photos waiting in the message box before they are sent
- Link card (title, description, thumbnail) shown before a link is sent
- Contact cards, reminders, polls, saved bank accounts; an account number in a sent message is followed by the bank card with its QR code

**People and groups**
- Group invite links open in the app
- Friends, friend requests and suggestions, phone number search, nicknames, remove friend ("Xóa bạn"), block, report
- Groups and communities: create, members, permissions, join approval, invite links, notes, pinned board
- Voice and video calls, 1-1 and group (up to 10 other people), on Olaz's own Rust engine. The microphone, loudspeaker and camera can be changed during a call. "Gọi điện bằng Olaz" in Settings ▸ Chung, on by default, switches back to VNG's `ZaloCall`

**Organising**
- Labels, pinned chats, "Khác", unread, strangers, hidden chats (PIN), shared media browser, Cloud của tôi and zCloud
- Native notifications with inline reply, mute per conversation

**Privacy and data**
- AI agents (Claude, Codex, Antigravity, Hermes Agent and others that speak MCP) can read and send in the chats you pick, off at first (Settings ▸ Agent). Olaz does not ask before each message; it keeps to a limit per minute. What an agent reads goes to its AI service, end-to-end encrypted messages too, and a message can be written to trick it. Guide (Vietnamese): [docs/agent-mcp.md](docs/agent-mcp.md)
- App lock (`⌘L`): a 4-digit code covers the window and is asked for at every launch. It hides the app; it does not encrypt the local database
- QR login with the session sealed on disk, Zalo's privacy settings, blocked list
- History sync from the phone, text backup for the phone to restore, export and import

**Connection**
- Reconnects by itself when the connection dies silently, when the Mac wakes and when the network returns
- A message is not sent again when the server may already have it, so a slow network does not post it twice

### New since 0.1.0-beta.12.1

On `main` for 0.1.0-beta.13, not in a published release yet. Calls, the phone sync and 1-1 reminders have been tried on real accounts. Most of the rest follows the official client's code and is covered by tests, but has not been tried on one:

- Voice and video calls, 1-1 and group, run in Olaz itself instead of VNG's `ZaloCall`, with a choice of microphone, loudspeaker and camera during the call
- A ring for incoming calls and a beep when a call ends
- A version for Linux, in source only
- Search messages across every conversation; the search inside a chat now also works without accents
- AI agents can read and send in the chats you pick, over MCP, off at first ([guide](docs/agent-mcp.md))
- A group invite link opens the group sheet with "Tham gia" in Olaz, not the browser
- Send a folder without zipping it first
- Preview a waiting photo before sending
- Link card before sending
- Remove a friend
- App lock (`⌘L`); "Đăng xuất" no longer has the `⇧⌘L` shortcut
- Bank card drawn like Zalo PC, with the bank's QR code
- Reconnect after sleep, a network change or a silent disconnect
- History sync from the phone needs nothing installed any more (it needed Homebrew's zstd), and a lost part ends the sync with an error instead of going unnoticed
- Fixed:
  - "Xóa ở phía bạn" and "Xóa hội thoại" (Cloud của tôi included) not reaching the phone
  - An old copy of a recalled message bringing its content back
  - A reply to a photo or file without its thumbnail
  - The self-delete time missing on everything but text and links
  - A GIF sent unencrypted in an end-to-end encrypted chat
  - "Báo xấu" and the unread mark sent the old way
  - A message or GIF posted twice on a slow network
  - Readable E2EE messages and link cards replaced by locked ones after a relaunch
  - Older messages not loading while scrolling up
  - The message backup for the phone keeping only the newest 500 messages of each chat; make a new backup to replace an older one
  - A nameless group row coming back after leaving a group, a group losing its name after you were removed from it, and a new invite link not shown in the chat
  - Reminders that could not be created in a 1-1 chat; a refusal now says why
  - Photos stuck on "Không tải được ảnh" after a cut download, also with "Thử lại"
  - A chat named after yourself when you write first to someone who is not a friend
  - Photos synced from an Android phone showing their `content://…` path, and the card of a group call shown as "sendGroupCallMessage"
- Removed: the "Nhà phát triển" menu

The first launch checks every stored message once to repair E2EE rows written by older builds (about 2 seconds on a 500 MB store).

### Known limits

- Group chats have no end-to-end encryption in Olaz.
- A voice call cannot be turned into a video call (Zalo PC cannot either), so the camera button is locked in one.
- In Olaz's own calls you cannot join a group call that is already running or share the screen, and a second caller is not told that you are busy.
- After you are removed from a group, or leave it on another device, Olaz keeps the old messages. Zalo PC deletes them.
- A received folder is saved as its `.zip`, and a forwarded folder goes out as a plain `.zip` file. A folder of 4 GB or more is refused.
- As in Zalo PC, a link typed in an end-to-end encrypted chat is sent to Zalo's server to read the page for its card.
- The app lock has no Touch ID and does not lock when idle.
- A delete that fails (no network) is not sent again, so the message can stay on the phone.
- Search matches the start of words, not the middle, and leaves hidden chats out of the search across conversations.

## Build from source

Requirements: Xcode 26 (the full app, not only CommandLineTools: SwiftUI macros need Xcode's plugins), and Rust via [rustup](https://rustup.rs) (1.91 or newer). `scripts/build-rust.sh` adds the `aarch64-apple-darwin` and `x86_64-apple-darwin` targets itself.

```bash
./scripts/build-rust.sh        # fresh checkout: builds rust/build/OlazCoreFFI.xcframework + regenerates Sources/OlazCore
swift build                    # debug build
swift test                     # Swift tests (Swift Testing)
( cd rust && cargo test )      # Rust tests
./scripts/make-app.sh debug    # bundles build/Olaz.app
open build/Olaz.app            # QR login, scan with Zalo on your phone
```

Run the bundled app, not the bare binary: the JIT entitlement is required for JavaScriptCore and the resource bundle is copied into the `.app`. Re-run `build-rust.sh` after pulling Rust changes. `./scripts/release.sh` produces a Developer ID signed and notarized build (needs a keychain profile).

### Linux

The Linux app has its own Cargo workspace and needs GTK 4.14, libadwaita 1.5 and Rust 1.92 or newer. No package is published; these commands build and install one:

```bash
# Ubuntu 24.04 or newer, Debian
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev libasound2-dev libclang-dev
cd linux && ./make-deb.sh && sudo apt install ./build/olaz_*.deb

# Arch Linux
cd linux/arch && makepkg -si
```

Fedora, running without a package, the demo without an account, and what has not been tried yet: [linux/README.md](linux/README.md). Signing in there signs out Olaz on the Mac.

### Developer harness

```bash
.build/debug/Olaz --engine-probe login 5    # live QR ticket + PNG
.build/debug/Olaz --engine-probe status 5   # validate saved Keychain session
```

Engine diagnostics: `~/Library/Application Support/Olaz/logs/engine.log` (event shapes only, never tokens or message bodies).

## CI/CD

- `.github/workflows/ci.yml` runs on every push and pull request on a `macos-26` runner: Rust build and `cargo test`, `swift build`, `swift test`. A change to `linux/` alone does not start it.
- `.github/workflows/linux.yml` runs when `linux/` or `rust/` change: tests and a `.deb` on Ubuntu 24.04 (x86-64 and ARM), and an Arch package that is installed and opened on a fresh Arch.
- `.github/workflows/release.yml` runs when a tag `v*` is pushed, or manually. It builds a universal `Olaz.app`, makes a DMG and a ZIP, and publishes a GitHub Release with SHA-256 sums.

  ```bash
  git tag v1.2.0 && git push origin v1.2.0
  ```

  Signing depends on the secrets: Developer ID + notarization, the fixed self-signed "Olaz Release Signing" certificate (current), or ad-hoc.

Secrets, setup and troubleshooting: [docs/RELEASING.md](docs/RELEASING.md).

## Architecture overview

```
SwiftUI (Liquid Glass)                  Sources/Olaz/App, Shell, Views
        |  @Observable ZaloEngine       Sources/Olaz/ZaloRuntime/ZaloEngine*.swift
        v
Protocol layer (Swift)                  Sources/Olaz/ZaloRuntime/Protocol/
        |  UniFFI                       Sources/OlazCore (generated) + rust/build/OlazCoreFFI.xcframework
        v
Rust core                               rust/crates/olaz-*  (core, crypto, wire, ws, net, store, api, media, signal, sync, call)
JavaScriptCore                          Sources/Olaz/JSBridge + JSModules (1-1 E2EE, backup to the phone)
```

Rust port status and units: [rust/MAP.md](rust/MAP.md); decisions: [rust/DECISIONS.md](rust/DECISIONS.md); wire protocol: [REVERSE-ENGINEERING-NOTES.md](REVERSE-ENGINEERING-NOTES.md).

### Message search

One FTS5 index serves the whole account, in its own file (`history.sqlite3.search-v1`) next to the message store:

- It holds only the words of each message, without accents (đ as d), not a copy of the text. About 32 MB for 404,270 messages (a 527 MB store).
- It only reads the store, and catches up with new messages before each search. It is first built in the background after launch (11 s for that store on the maintainer's Mac); deleting the file only costs a rebuild.
- The search inside a chat asks the same index and keeps the messages of that chat, which the store already knows, so there is no index per chat. While the index is being built it scans the chat instead.
- Every match is checked against the stored message, so recalled or deleted messages never show.

Search times, measured on a synthetic store of the same size: 0.6 to 40 ms per search across conversations, 2.7 s in the worst case found; about 50 ms or less in a chat of 40,000 messages, 261 ms in the worst case. Details: ADR-037 and ADR-038 in [rust/DECISIONS.md](rust/DECISIONS.md).

## Credits / Origin

This repository is an independent continuation, no longer a GitHub fork, at <https://github.com/linhsayshii/olazpc-rust>.

- **Original project**: the Olaz app (name and original Swift codebase) and the original Zalo reverse-engineering work (wire protocol, QR login, `zpw_ws` framing, `ParamCipher`, signing, service-map failover; see [REVERSE-ENGINEERING-NOTES.md](REVERSE-ENGINEERING-NOTES.md)) come from [zalo-swift-re](https://github.com/qnguyen3/zalo-swift-re) by **Quan Nguyen** (GPL-3.0). The first commit of this history is his (`76eb26d`, 2026-11-07).
- **This repository**: the Rust core and later features are by linhsayshii and contributors.
- **Design inspiration**: [lebad280324/zalolite](https://github.com/lebad280324/zalolite), a lightweight native client design.
- **Calls and phone sync**: the call protocol and the encryption of the phone sync follow [zalux-r](https://github.com/todo-laterx/zalux-r) (GPL-3.0-only).
- **Signal protocol**: `rust/vendor/libsignal-protocol` is a vendored, patched copy of Signal's `libsignal` (tag v0.73.0, AGPL-3.0-only; the patch is described in its `ZALO-PATCH.md`).
- **VNG / Zalo**: no VNG files are redistributed, apart from two call sounds (see [NOTICE.md](NOTICE.md)). The official runtime (`app.asar`, `ZaloHelper.app`) is downloaded from VNG at first launch and its signature is verified. "Zalo" is a VNG trademark; Olaz is not affiliated with VNG.

See [NOTICE.md](NOTICE.md) for details.

## License

Olaz is free software under the [GNU General Public License v3.0](LICENSE).

Copyright © 2026 Quan Nguyen.
Copyright © 2026 linhsayshii and contributors.

The vendored `rust/vendor/libsignal-protocol` stays under AGPL-3.0-only. GPL-3.0 section 13 permits combining GPL-3.0 and AGPL-3.0 works.
