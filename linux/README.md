# Olaz for Linux

A GTK 4 app over the same Rust core as the macOS app (`rust/crates/olaz-core`). It has the features of the macOS app;
"Not tried yet" lists what has only run against made-up data and tests.

## Build and run

Needs GTK 4.14 and libadwaita 1.5 or newer and Rust 1.92 or newer. CI builds and tests it on Ubuntu 24.04 (x86-64 and
ARM) and builds a package on Arch Linux. The [main README](../README.md#install) has the APT and Pacman repositories to
install from; `repo/build.sh` makes them out of a release's packages. What follows builds Olaz yourself.

```bash
# Ubuntu, Debian
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev libasound2-dev libclang-dev
# Fedora
sudo dnf install gcc gcc-c++ pkgconf gtk4-devel libadwaita-devel alsa-lib-devel clang-devel

cd linux
cargo run --release -- --demo                   # made-up chats, no account, no network
cargo run --release                             # the real app: sign in with a QR code
cargo test
```

`./make-deb.sh` builds `build/olaz_<arch>.deb` for the Ubuntu or Debian it runs on; CI builds it for x86-64 and ARM
(`sudo apt install ./olaz_amd64.deb`).

`cd arch && makepkg -si` does the same on Arch Linux; CI builds `olaz-*.pkg.tar.zst` for x86-64, installs it on a fresh
Arch and photographs the demo in sway (`sudo pacman -U olaz-*.pkg.tar.zst`). On Hyprland and other desktops without
GNOME or KDE, choosing files needs `xdg-desktop-portal-gtk` and notifications need a daemon such as `mako`.

Blur behind the window is the compositor's; Olaz turns off GTK's own say in it. "Nền trong suốt" (Cài đặt ▸ Giao diện)
makes the grounds see-through and leaves text and pictures sharp. On Hyprland, a rule that makes every window see-through
fades those too, so exempt Olaz after it:

```lua
hl.window_rule({ match = { class = "app.olaz.linux" }, opacity = "1.0 override 1.0 override 1.0 override" })
```

Closing the window leaves Olaz running for new messages; Ctrl+Q ends it. Desktops with a system tray (KDE, Ubuntu's
GNOME, Waybar on Hyprland and sway) show Olaz there, with a red dot while a chat is unread. GNOME elsewhere needs the
extension "AppIndicator and KStatusNotifierItem Support". The icon comes from the installed package: started with
`cargo run`, the tray shows a placeholder.

Zalo allows one PC session per account: signing in here signs out Olaz on the Mac and Zalo PC.

Data is in `~/.local/share/olaz`: the saved login (sealed with a key in the desktop's keyring when one runs, otherwise a
file only you can read), `settings.json` and `accounts/<id>/history.sqlite3`, the same format as on the Mac.

The log goes to stderr. For a call that went wrong, start Olaz in a terminal and send the file afterwards; it holds the
names of call events and counters, no messages, names or addresses. `pkill` comes first because closing the window leaves
Olaz running, and a second `olaz` only shows that window again and logs nothing:

```sh
pkill -x olaz; sleep 2; olaz 2>&1 | grep --line-buffered -E 'olaz_call|panicked' | tee -a ~/olaz-call.log
```

## What works

- **Chats:** QR login, the folders of the list, labels, pinned and hidden chats (PIN), drafts, search over all chats and
  inside one, quick switcher (Ctrl+T), "Nhắc bạn", strangers, read receipts, typing notices, 1-1 end-to-end encryption.
- **Messages:** text with formats, mentions, link cards, emoji, stickers (moving ones too) and GIF, photos, videos, voice
  messages, files, folders, contact and bank cards, calls, reminders, polls, notes. Reactions, reply, forward, copy,
  recall, delete with undo, mark, pin, choosing several.
- **Sending:** buttons, drag and drop, paste, quick messages, sticker suggestions; progress and cancel for uploads.
- **Groups and communities:** create, members, roles, approval, links, invitations, settings, polls, notes, reminders,
  sending to many at once.
- **People:** friends, requests, suggestions, finding by phone number, profile cards, my profile and QR.
- **The rest:** zCloud, phone sync, backup to the phone, export and import, storage, settings, notifications, app lock
  (Ctrl+L), icon in the system tray, first start and tour. F1 lists the keys.
- **Calls:** 1-1 voice and video, group calls, through `olaz-call` and `olaz-call-devices`, with the system's default
  microphone, loudspeaker and first camera, or the ones chosen with the arrows beside the call's buttons. In a voice
  call the camera button is locked, as in Zalo PC. The ring of an incoming call and the beep at its end are the Mac
  app's (`../NOTICE.md`). When a call fails, start `olaz` in a terminal: it prints why, without names or contents.

Programs and libraries it uses when they are there (the `.deb` recommends them): a WebP loader, GStreamer for GTK
(videos and voice messages play in the window, otherwise in the desktop's player), `ffmpeg` (the picture of a sent
video), `pw-play` and the freedesktop sound theme (sounds).

## AI agents

Cài đặt ▸ Agent lets agents that speak MCP (Claude, Codex, Antigravity, Hermes Agent…) use the account while Olaz runs.
It is off at first. How to connect each, what they can do, the limit and the risks (in Vietnamese):
[docs/agent-mcp.md](../docs/agent-mcp.md).

Claude Code, Codex 0.180 and Hermes Agent 0.19 were tried against the running Linux app; Antigravity's command (1.5.26)
only as far as the file it writes. The tools were tried on a real account in the Mac app only, `send_file` not yet.

## Not tried yet

Tried by a person: login, 1-1 calls with a phone (sound both ways, the phone's picture), a group call with one other
member, and the first phone sync. Not yet, for want of a real
account or a second person: sending videos, encrypted photos and GIFs, forwarding, bank and contact cards, hidden chats,
labels, zCloud deletion, backup, settings against the server, several people in a group call, our own
camera, Wayland with a graphics card, other distributions.

## Different from the Mac

- "Trả lời" on a notification opens the chat; there is no text field in it. No swiping on rows.
- WebM and Matroska videos go as files. Videos in zCloud show an icon, not a picture.
- An export over 4 GB is refused.
- Still to do: OpenH264 from Cisco's own binary, whose patent licence covers it (ADR-039), and a Flatpak.

## Layout

- `src/host.rs`: files, store and account; implements `olaz_core::runner::Host`. No GTK.
- `src/engine.rs`: starts the core on its own threads.
- `src/agent.rs`: what the MCP server for AI agents (`rust/crates/olaz-agent`) needs of this app.
- `src/watchdog.rs`: logs where the main thread stands when the window does not answer for four seconds.
- `src/call.rs`: from the threads of a call to the window, and what the call window shows.
- `src/upload.rs`, `src/download.rs`, `src/picture.rs`, `src/video.rs`: photos, videos and files on their way out and in.
- `src/secret.rs`: the saved login. `src/prefs.rs`: the settings of this computer. `src/data.rs`: storage, export, import.
- `src/model.rs`: the core's changes as list rows. No GTK.
- `src/ui/`: the window. It follows the macOS app: colours in `style.rs`, sizes in `style.css`.
  `lists/`, `cards/`, `compose/`, `groups/`, `people/` and `app/` each start with what they hold. All of them extend
  `Ui`, and share one style sheet: a class name used by two of them collides.
- `src/demo/`: the data of `--demo`, and what its buttons do.

## Scrolling

GTK keeps about 200 rows alive around the ones on the screen, so a row must be cheap to change, not only to draw.
`--bench-scroll` measures it: "rows" is what a frame spends before drawing (16 ms is all of it), "work" adds the drawing.
Run it before and after a change to the rows of the chat or of the list of chats:

- Those rows are built once and written again (`ui/kept.rs`); a photo or a card is still built each time.
- Boxes in a row come from `kept::row`, `kept::column` or `kept::builder`, and a row has no widget name of its own.
  Otherwise GTK works out the styles of all 200 rows again whenever one moves.
- The text of a message is a `Paragraph` (`ui/paragraph.rs`): laid out once for its size, not three or four times.
- A path is drawn on the processor; the bubble is a clipped colour.
- `ui/wheel.rs` spreads the step of a mouse wheel over the next frames; GTK itself jumps. A virtual machine sends the
  trackpad of its host as a wheel too. A new window needs its own `wheel::smooth`; popovers still jump.

## Memory

`--bench-memory` goes through chats full of photos and GIFs of the sizes phones send, the viewer among them, and prints
after every step how much is in use (what the columns mean: `ui/bench_memory.rs`). It needs no account and takes about
two minutes. `systemd-run --user --scope olaz --bench-memory` also counts the memory of the graphics card's driver.
Run it before and after a change to how pictures are loaded or kept:

- A photo has four bytes for every pixel, whatever the size of its file: 12 MB for one that a phone sent. So
  `Images::load` wants the room the picture gets, and keeps it in that size only. `WHOLE` is for the viewer and the
  clipboard.
- What is kept for the next time has a limit in bytes (`KEEP` and the others in `ui/images.rs`), never a number of
  pictures, and photos that are on no page go after a few minutes. When the window is closed nearly all of it goes.
- Only a row on the screen holds the frames of its GIF: GTK keeps the other 200 alive too.
- Freed is not yet given back: `main.rs` tells the allocator to return large blocks at once, and the small ones go back
  every 30 seconds (`images::trim`).

Typing Vietnamese with fcitx5 and ibus is easy to break: after a change to the composer, type a word and press Enter at
once with both.
