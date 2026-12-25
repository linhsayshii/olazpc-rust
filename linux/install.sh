#!/bin/bash
# Copies the built app into a package's folder: ./install.sh <folder>
set -euo pipefail
cd "$(dirname "$0")"
install -Dm755 target/release/olaz "$1/usr/bin/olaz"
install -Dm644 olaz.desktop "$1/usr/share/applications/app.olaz.linux.desktop"
install -Dm644 ../Sources/Olaz/Resources/Olaz/AppIcon-c.png "$1/usr/share/icons/hicolor/512x512/apps/app.olaz.linux.png"
install -Dm644 unread-icon.png "$1/usr/share/icons/hicolor/256x256/apps/app.olaz.linux-unread.png"
install -Dm644 ../NOTICE.md "$1/usr/share/doc/olaz/NOTICE.md"
