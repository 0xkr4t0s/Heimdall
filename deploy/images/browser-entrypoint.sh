#!/bin/sh
# Starts a virtual display for headed Chromium (04 §5.1) and a VNC server on it, then runs the command.
set -eu
mkdir -p "$HOME"
# /tmp is a fresh tmpfs and Xvfb runs as non-root, so it can't create its socket directory itself.
mkdir -p /tmp/.X11-unix && chmod 1777 /tmp/.X11-unix
display_number="${DISPLAY#:}"
Xvfb "$DISPLAY" -screen 0 "${HEIMDALL_XVFB_SCREEN:-1920x1080x24}" -nolisten tcp &
i=0
while [ ! -S "/tmp/.X11-unix/X${display_number}" ]; do
  i=$((i + 1))
  [ "$i" -le 50 ] || { echo "Xvfb did not start" >&2; exit 1; }
  sleep 0.1
done
# The live view (UI-003, ADR-0013): VNC on the internal Docker network only. It isn't published on
# the host; the API relays it to a signed-in operator with a one-time token.
x11vnc -display "$DISPLAY" -rfbport "${HEIMDALL_BROWSER__VNC_PORT:-5900}" -forever -shared -nopw \
  -noxdamage -quiet -o /tmp/x11vnc.log &
exec "$@"
