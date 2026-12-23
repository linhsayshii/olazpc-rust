#!/bin/bash
# Installs the package on a fresh Arch (a container) and photographs the demo in a tiling Wayland compositor.
set -euo pipefail
cd "$(dirname "$0")"
pacman -Syu --noconfirm
pacman -U --noconfirm olaz-*.pkg.tar.zst
if ldd /usr/bin/olaz | grep "not found"; then exit 1; fi
# The programs and files of the optional packages are where the app looks for them.
pacman -S --noconfirm --needed pipewire-audio sound-theme-freedesktop ffmpeg gst-plugins-{base,good} gst-libav sway grim
setcap -r /usr/bin/sway # a container may not start a program with this right
pacman -Qo pw-play ffmpeg /usr/share/sounds/freedesktop/stereo/{message-new-instant,phone-outgoing-calling}.oga
pacman -Qo /usr/lib/gstreamer-1.0/libgstplayback.so
# GTK plays with GStreamer: as a module of its own, or built in.
ls /usr/lib/gtk-4.0/4.0.0/media/*gst* || ldd /usr/lib/libgtk-4.so.1 | grep libgstplay
export HOME=/tmp/home XDG_RUNTIME_DIR=/tmp/run WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1
mkdir -p "$HOME" -m 700 "$XDG_RUNTIME_DIR"
# Colours a wallpaper theme left from the dark mode: the light window in arch-1.png must keep dark text.
mkdir -p "$HOME/.config/gtk-4.0"
for name in window view headerbar sidebar card dialog popover; do
  echo "@define-color ${name}_fg_color #e6e1e9; @define-color ${name}_bg_color #141318;"
  echo ":root { --$name-fg-color: #e6e1e9; --$name-bg-color: #141318; }"
done > "$HOME/.config/gtk-4.0/gtk.css"
cat > /tmp/sway <<'SWAY'
output HEADLESS-1 resolution 1920x1080
default_border none
exec olaz --demo --light > /tmp/olaz.log 2>&1
exec sh -c 'sleep 20; grim arch-1.png; olaz --demo-login > /tmp/login.log 2>&1 & sleep 32; grim arch-2.png; swaymsg exit'
SWAY
timeout 90 dbus-run-session sway --unsupported-gpu -c /tmp/sway 2>/tmp/sway.log || tail -30 /tmp/sway.log
cat /tmp/olaz.log /tmp/login.log
if grep 'Theme parser' /tmp/olaz.log; then exit 1; fi
test -s arch-1.png && test -s arch-2.png
# The names in the sidebar, "Khác" to "Trò chuyện ẩn", are dark on light.
darkest=$(ffmpeg -v error -i arch-1.png -vf crop=60:160:40:82,signalstats,metadata=print:file=- -f null - | sed -n 's/.*YMIN=//p')
echo "sidebar: darkest luma $darkest"
test "$darkest" -lt 70
