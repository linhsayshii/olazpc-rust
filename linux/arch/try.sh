#!/bin/bash
# Installs the package on a fresh Arch (a container) and photographs the demo in a tiling Wayland compositor.
set -euo pipefail
cd "$(dirname "$0")"
pacman -Syu --noconfirm
pacman -U --noconfirm olaz-*.pkg.tar.zst
if ldd /usr/bin/olaz | grep "not found"; then exit 1; fi
# The programs and files of the optional packages are where the app looks for them.
pacman -S --noconfirm --needed pipewire-audio sound-theme-freedesktop ffmpeg gst-plugins-good gst-libav sway grim
pacman -Qo pw-play ffmpeg /usr/share/sounds/freedesktop/stereo/{message-new-instant,phone-outgoing-calling}.oga
pacman -Qo /usr/lib/gtk-4.0/4.0.0/media/* || echo "no media backend of GTK"
export HOME=/tmp/home XDG_RUNTIME_DIR=/tmp/run WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1
mkdir -p "$HOME" -m 700 "$XDG_RUNTIME_DIR"
cat > /tmp/sway <<'SWAY'
output HEADLESS-1 resolution 1920x1080
default_border none
exec olaz --demo > /tmp/olaz.log 2>&1
exec sh -c 'sleep 20; grim arch-1.png; olaz --demo-login > /tmp/login.log 2>&1 & sleep 32; grim arch-2.png; swaymsg exit'
SWAY
timeout 90 dbus-run-session sway --unsupported-gpu -c /tmp/sway 2>/tmp/sway.log || tail -30 /tmp/sway.log
cat /tmp/olaz.log /tmp/login.log
test -s arch-1.png
