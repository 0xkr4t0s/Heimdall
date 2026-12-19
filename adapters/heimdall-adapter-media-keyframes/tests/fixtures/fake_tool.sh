#!/bin/sh
# Fake ffmpeg and ffprobe for the media_keyframes parity runs: replays what its directory holds.
D=$(dirname "$0")
if [ "$1" = "-version" ]; then cat "$D/version.out"; exit "$(cat "$D/version.code")"; fi
if [ "$(basename "$0")" = "ffprobe" ]; then
  cat "$D/probe.out"; cat "$D/probe.err" >&2; exit "$(cat "$D/probe.code")"
fi
vf=""; last=""
for a in "$@"; do last=$a; case $a in select=*) vf=$a;; esac; done
log=${vf##*:file=}
out=${last%/*}
if [ -f "$D/ffmpeg.log" ]; then cp "$D/ffmpeg.log" "$log"; fi
n=0
while IFS= read -r f; do
  n=$((n+1)); cp "$D/frames/$f" "$(printf '%s/frame_%06d.jpg' "$out" "$n")"
done < "$D/ffmpeg.frames"
cat "$D/ffmpeg.out"; cat "$D/ffmpeg.err" >&2; exit "$(cat "$D/ffmpeg.code")"
