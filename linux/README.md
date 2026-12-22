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
cargo run --release -- --demo --look telegram   # other looks: olaz (default), telegram, gnome
cargo run --release                             # the real app: sign in with a QR code
cargo test
```

Zalo allows one PC session per account: signing in here signs out Olaz on the Mac and Zalo PC.

Data is in `~/.local/share/olaz`: `session.json` (only you can read it, not encrypted yet) and
`accounts/<id>/history.sqlite3`, the same format as on the Mac.

## What works

QR login and saved session, conversation list with its folders and search by name, live messages, older messages on
scrolling up, sending text, 1-1 end-to-end encryption, typing notices, read receipts, notifications.

## What does not yet

| Missing | Where it will come from |
|---|---|
| Sending photos, files, videos | the upload host, still in Swift (`ZaloMediaUpload*.swift`) |
| Stickers, reactions, quotes, polls, profile, groups | the core has them; the window does not show the controls |
| Phone sync | being moved into the core |
| Calls | `olaz-call`, being moved into the core; needs a microphone, speaker and camera host |
| Session key in the Secret Service, packages (Flatpak) | not started |

Buttons for missing parts say so when pressed.

## Layout

- `src/host.rs`: files, store and account; implements `olaz_core::runner::Host`. No GTK.
- `src/engine.rs`: starts the core on its own threads.
- `src/model.rs`: the core's changes as list rows. No GTK.
- `src/ui/`: the window. One CSS file per look over `base.css`.
- `src/demo.rs`: the data of `--demo`.

Typing Vietnamese with fcitx5 and ibus is easy to break: after a change to the composer, type a word and press Enter at
once with both.
