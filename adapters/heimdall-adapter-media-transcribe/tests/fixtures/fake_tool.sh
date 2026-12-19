#!/bin/sh
# Fake ffprobe, ffmpeg and heimdall-transcribe for the media_transcribe parity runs: replays what
# its directory holds and logs each call.
D=$(dirname "$0")
T=$(basename "$0")
echo "$T $*" >> "$D/calls.log"
case $T in
ffprobe) cat "$D/probe.out"; cat "$D/probe.err" >&2; exit "$(cat "$D/probe.code")";;
ffmpeg)
  for a in "$@"; do last=$a; done
  if [ -f "$D/ffmpeg.wav" ]; then cp "$D/ffmpeg.wav" "$last"; fi
  cat "$D/ffmpeg.out"; cat "$D/ffmpeg.err" >&2; exit "$(cat "$D/ffmpeg.code")";;
esac
if [ "$1" = "--version" ]; then cat "$D/version.out"; exit "$(cat "$D/version.code")"; fi
{
  echo "cwd=$(pwd)"; echo "HOME=$HOME"; echo "LANG=$LANG"; echo "LC_ALL=$LC_ALL"
  echo "PYTHONUNBUFFERED=$PYTHONUNBUFFERED"; echo "NO_COLOR=$NO_COLOR"
  echo "HF_HUB_OFFLINE=$HF_HUB_OFFLINE"; echo "HF_HUB_DISABLE_TELEMETRY=$HF_HUB_DISABLE_TELEMETRY"
  echo "OMP_NUM_THREADS=$OMP_NUM_THREADS"
} > "$D/engine.env"
cat "$D/engine.out"; cat "$D/engine.err" >&2; exit "$(cat "$D/engine.code")"
