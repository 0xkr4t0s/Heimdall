#!/bin/sh
# Starts a virtual display for headed Chromium (04 §5.1), then runs the command on it.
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
exec "$@"
