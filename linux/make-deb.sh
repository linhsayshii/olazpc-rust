#!/bin/bash
# Builds build/olaz_<version>_<arch>.deb for this machine's Ubuntu or Debian: ./make-deb.sh
set -euo pipefail
cd "$(dirname "$0")"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(dpkg --print-architecture)
cargo build --release --locked
root=$(mktemp -d)
chmod 755 "$root"
trap 'rm -rf "$root"' EXIT
./install.sh "$root"
install -Dm644 ../LICENSE "$root/usr/share/doc/olaz/copyright"
# The libraries the program really links, with the versions of the machine it was built on.
mkdir "$root/debian" && touch "$root/debian/control"
depends=$(cd "$root" && dpkg-shlibdeps -O usr/bin/olaz | sed 's/^shlibs:Depends=//')
rm -r "$root/debian"
mkdir "$root/DEBIAN"
# Version: the commit's time on one clock, or a newer build can get a lower version. +07, as most earlier packages used.
cat > "$root/DEBIAN/control" <<CONTROL
Package: olaz
Version: $version+$(TZ=UTC-7 git log -1 --format=%cd --date=format-local:%Y%m%d%H%M)
Architecture: $arch
Maintainer: Olaz <noreply@github.com>
Depends: $depends
Recommends: webp-pixbuf-loader, pipewire-bin, ffmpeg, sound-theme-freedesktop, libgtk-4-media-gstreamer, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, gstreamer1.0-libav
Section: net
Priority: optional
Homepage: https://github.com/linhsayshii/olazpc-rust
Description: Unofficial Zalo client
 A native GTK 4 client for Zalo. Not made by or connected to VNG.
CONTROL
mkdir -p build
dpkg-deb --root-owner-group --build "$root" "build/olaz_$arch.deb"
