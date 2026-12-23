# Olaz for Linux

A GTK 4 app over the same Rust core as the macOS app (`rust/crates/olaz-core`). First working version: it has not been
tried with a real account yet.

## Build and run

Needs GTK 4.14 and libadwaita 1.5 or newer and Rust 1.92 or newer. Built and tried on Ubuntu 24.04 only.

```bash
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev   # Ubuntu, Debian
sudo dnf install gcc pkgconf gtk4-devel libadwaita-devel                    # Fedora

cd linux
cargo run --release -- --demo                   # made-up chats, no account, no network
cargo run --release                             # the real app: sign in with a QR code
cargo test
```

`./make-deb.sh` builds `build/olaz_<arch>.deb` for the Ubuntu or Debian it runs on; CI builds it for x86-64 and ARM
(`sudo apt install ./olaz_amd64.deb`).

Zalo allows one PC session per account: signing in here signs out Olaz on the Mac and Zalo PC.

Data is in `~/.local/share/olaz`: `session.json` (only you can read it, not encrypted yet) and
`accounts/<id>/history.sqlite3`, the same format as on the Mac.

## What works

QR login and saved session, conversation list with its folders and search by name, live messages, older messages on
scrolling up, 1-1 end-to-end encryption, typing notices, read receipts, notifications.

Sending text, photos, files and folders (button, drag and drop, paste), in encrypted chats too. A click saves a received
file to Downloads, the next click shows it in the file manager; a photo opens large and can be saved; videos and voice
messages open in the desktop's player.

A right click on a message (long press on a touch screen) opens its menu: six reactions, reply, copy, recall, delete for
me. Ctrl+F searches the open chat; a click on a quote goes to the message it answers. The smile button opens the
stickers, with search. Stickers and photos in WebP need the system's WebP loader (`webp-pixbuf-loader`), which most
desktops install.

The panel beside the chat (Ctrl+Alt+I) has mute, pin, self-deleting messages, block, the members of a group with what
the owner and deputies may do, rename, add members, leave or disband, and every photo, file and link ever shared.

## What does not yet

| Missing | Where it will come from |
|---|---|
| Videos sent as videos (they go as files), upload progress and cancel | `src/upload.rs` |
| Polls, notes, group links and settings, creating a group, contacts, profile, settings, search over all chats | the core has them; the window does not show the controls |
| Moving stickers, sticker suggestions while typing, undo after deleting, formatted text | `src/ui/` |
| Phone sync | being moved into the core |
| Calls | `olaz-call` and `olaz-call-devices` (PR 99); the window has to draw the call screen |
| Session key in the Secret Service, Flatpak | not started |

Buttons for missing parts say so when pressed.

## Layout

- `src/host.rs`: files, store and account; implements `olaz_core::runner::Host`. No GTK.
- `src/engine.rs`: starts the core on its own threads.
- `src/upload.rs`, `src/download.rs`: photos and files on their way out and in.
- `src/model.rs`: the core's changes as list rows. No GTK.
- `src/ui/`: the window. It follows the macOS app: colours in `style.rs`, sizes in `style.css`.
- `src/demo.rs`: the data of `--demo`.

Typing Vietnamese with fcitx5 and ibus is easy to break: after a change to the composer, type a word and press Enter at
once with both.
