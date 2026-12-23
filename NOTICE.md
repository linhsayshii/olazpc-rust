# NOTICE

Olaz is an unofficial, reverse-engineered native macOS client for Zalo, licensed under the GNU General Public License v3.0 (see [LICENSE](LICENSE)).

## Copyright

- Copyright © 2026 Quan Nguyen
- Copyright © 2026 linhsayshii and contributors

## Origin

This repository (<https://github.com/linhsayshii/olazpc-rust>) is an independent continuation of **zalo-swift-re** by Quan Nguyen (<https://github.com/qnguyen3/zalo-swift-re>, GPL-3.0). It is no longer a GitHub fork and keeps GPL-3.0.

From the original project:

- the Olaz app, its name and the original Swift codebase, which hosted the official Zalo PC renderer (`app.asar`) in a `WKWebView` and emulated Electron's preload bridge and main process;
- the original analysis of the official Zalo PC package and its preload bridge (`reanalysis/bridge-spec.md`, `reanalysis/bridge-table.json`).

The history starts with Quan Nguyen's first commit `76eb26d` (2026-11-07). The native Zalo protocol engine is by linhsayshii, first added in `74ec78f` (2026-11-22): `zpw_ws` framing, `ParamCipher`, request signing (`signkey`), native QR login and service-map failover (see [REVERSE-ENGINEERING-NOTES.md](REVERSE-ENGINEERING-NOTES.md)). Later work, including the Rust core (`rust/`, UniFFI bindings in `Sources/OlazCore`) and many features, is also by linhsayshii.

## Third-party components

| Component | Location | License | Notes |
|---|---|---|---|
| Signal `libsignal-protocol` v0.73.0 (patched for Zalo's KDF strings and version byte) | `rust/vendor/libsignal-protocol` | AGPL-3.0-only | Patch documented in `rust/vendor/libsignal-protocol/ZALO-PATCH.md`. This component stays under AGPL-3.0. GPL-3.0 section 13 allows combining GPL-3.0 and AGPL-3.0 works. Its upstream dependencies `libsignal-core` and `signal-crypto` are fetched unpatched from the upstream tag. |
| [zalux-r](https://github.com/todo-laterx/zalux-r) v1.4.1 | `rust/crates/olaz-sync` (phone sync) | GPL-3.0-only | The key exchange and record format of the phone history sync follow its `zproto.rs`. |
| [zalux-r](https://github.com/todo-laterx/zalux-r) v1.4.1, commit `dbfdd4ea`, by the Zalux Contributors | `rust/crates/olaz-call` | GPL-3.0-only | Source of the call protocol. Ported and changed, not copied whole; the header of each ported file names the file it comes from. |
| Ring of an incoming call and beep at its end | `Sources/Olaz/Resources/Olaz/call-incoming.wav`, `call-ended.wav` | not granted | Cut from a recording of the Zalo ringtone, the ring retuned to A = 433 Hz (from about 428), included at the maintainer's decision. Rights stay with their owner; the GPL does not cover these two files. |
| Rust crates (see `rust/Cargo.lock`) | fetched by Cargo | their own licenses | Not vendored. Among them [opus-rs](https://github.com/restsend/opus-rs) (BSD-3-Clause), the voice codec of `olaz-call`; and in `olaz-call-devices` [sonora](https://github.com/dignifiedquire/sonora) (BSD-3-Clause, from WebRTC) and, not in the macOS app, [OpenH264](https://github.com/cisco/openh264) (BSD-2-Clause, Cisco's sources through the `openh264` crate). |

## Design inspiration

[lebad280324/zalolite](https://github.com/lebad280324/zalolite): lightweight native Zalo client design. No code is claimed from it here.

## VNG / Zalo

"Zalo" is a trademark of VNG Corporation. Olaz is not affiliated with, authorized or endorsed by VNG. Apart from the two call sounds listed above, no VNG files are redistributed in this repository or in releases: the official Zalo runtime (`app.asar`, `ZaloHelper.app` including `ZaloCall`) is downloaded from VNG at first launch, and its signature is verified. Using an unofficial client may conflict with Zalo's terms of service; use it at your own risk.
