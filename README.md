# Olaz

**An unofficial, reverse-engineered native [Zalo](https://zalo.me) client for macOS and Linux.**

Olaz is a SwiftUI app on macOS and a GTK 4 app on Linux, over one protocol core in Rust. No Electron, no web view.

> [!IMPORTANT]
> **Unofficial project, not affiliated with or endorsed by VNG Corporation.** "Zalo" is a trademark of VNG.
> This is an interoperability and reverse-engineering research project. Using an unofficial client may
> conflict with Zalo's terms of service, so use it at your own risk with your own account.

**Documentation:** [user guide (Vietnamese)](docs/user-guide.md) · [architecture](docs/architecture.md) · [release notes (Vietnamese)](CHANGELOG.md) · [everything else](docs/README.md)

## Tiếng Việt

Olaz là ứng dụng Zalo không chính thức cho macOS và Linux. Dự án nghiên cứu khả năng tương tác, không liên kết với VNG; bạn dùng với tài khoản của mình và tự chịu rủi ro.

- Cần macOS 26 trở lên (Apple Silicon hoặc Intel), Ubuntu 24.04 trở lên, hoặc Arch Linux.
- Có chat, nhóm và cộng đồng, mã hóa đầu cuối 1-1, gọi thoại và video, sticker, bình chọn, nhắc hẹn, trò chuyện ẩn, zCloud, đồng bộ tin nhắn từ điện thoại.
- Zalo chỉ cho một phiên PC trên mỗi tài khoản: đăng nhập Olaz sẽ đăng xuất Zalo PC.
- Tải ở [Releases](https://github.com/linhsayshii/olazpc-rust/releases), cài đặt và cách dùng ở [Hướng dẫn sử dụng](docs/user-guide.md), điểm mới ở [Có gì mới](CHANGELOG.md).

## Install

Download from [GitHub Releases](https://github.com/linhsayshii/olazpc-rust/releases); each release lists SHA-256 sums.

| System | Install |
|---|---|
| macOS 26 or later, Apple Silicon or Intel | Open the `.dmg`, drag **Olaz** to **Applications**, then see below |
| Ubuntu 24.04 or later, x86-64 or ARM; Arch Linux, x86-64 | Add the repository below, or install the `.deb` or `.pkg.tar.zst` by hand |

Mac releases are signed with Olaz's own certificate but not notarized by Apple, so macOS blocks the first launch. After each download, run the line below, or open Olaz once and click **Open Anyway** in **System Settings → Privacy & Security**:

```bash
xattr -dr com.apple.quarantine /Applications/Olaz.app
```

On Linux, add the repository once and Olaz updates with the rest of the system:

```bash
# Ubuntu 24.04 or later, Debian with GTK 4.14
sudo wget -O /etc/apt/sources.list.d/olaz.sources https://linhsayshii.github.io/olazpc-rust/olaz.sources
sudo apt update && sudo apt install olaz

# Arch Linux
curl -fsS https://linhsayshii.github.io/olazpc-rust/olaz.asc | sudo pacman-key --add -
sudo pacman-key --lsign-key 27EF556EFDB15367F2A8337456EF5F8555CD74D0
printf '\n[olaz]\nServer = https://linhsayshii.github.io/olazpc-rust/arch\n' | sudo tee -a /etc/pacman.conf
sudo pacman -Syu olaz
```

You sign in with a QR code from the Zalo app on your phone. Zalo allows one PC session per account, so this signs out Zalo PC. There is no version for iOS or Windows.

## Features

**Chat**
- Text with formatting, quotes, `@mentions`, reactions, stickers, GIFs, typing and read receipts, important / urgent messages, self-deleting messages
- Offline history in SQLite, older messages loaded while scrolling up
- Message search across every conversation and inside one chat, with or without accents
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
- Voice and video calls, 1-1 and group (up to 10 other people), with a choice of microphone, loudspeaker and camera during the call

**Organising**
- Labels, pinned chats, "Khác", unread, strangers, hidden chats (PIN), shared media browser, Cloud của tôi and zCloud
- Native notifications with inline reply, mute per conversation

**Privacy and data**
- AI agents that speak MCP (Claude, Codex, Antigravity, Hermes Agent…) can read and send in the chats you pick, off at first. Olaz does not ask before each message, and what an agent reads goes to its AI service: read the [guide](docs/agent-mcp.md) (Vietnamese) first
- App lock (`⌘L`): a 4-digit code covers the window and is asked for at every launch. It hides the app; it does not encrypt the local database
- QR login with the session sealed on disk, Zalo's privacy settings, blocked list
- History sync from the phone, text backup for the phone to restore, export and import

**Connection**
- Reconnects by itself when the connection dies silently, when the Mac wakes and when the network returns
- A message is not sent again when the server may already have it, so a slow network does not post it twice

## Known limits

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

**macOS**: Xcode 26 (the full app, not only CommandLineTools) and Rust 1.91 or newer via [rustup](https://rustup.rs).

```bash
./scripts/build-rust.sh        # first, and after every Rust change
swift build && swift test
( cd rust && cargo test )
./scripts/make-app.sh debug    # bundles build/Olaz.app
open build/Olaz.app            # not the bare binary: it lacks the JIT entitlement and the resources
```

**Linux**: GTK 4.14, libadwaita 1.5 and Rust 1.92 or newer.

```bash
# Ubuntu 24.04 or newer, Debian
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev libasound2-dev libclang-dev
cd linux && ./make-deb.sh && sudo apt install ./build/olaz_*.deb

# Arch Linux
cd linux/arch && makepkg -si
```

Fedora, and a demo without an account: [linux/README.md](linux/README.md).

GitHub Actions tests every push (`ci.yml` for the Mac and the core, `linux.yml` for Linux and its packages, `linux-repo.yml` for the APT and Pacman repositories). Releases: [docs/RELEASING.md](docs/RELEASING.md).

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
