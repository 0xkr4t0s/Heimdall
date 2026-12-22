#!/usr/bin/env bash
# Bump a pinned tool to its latest release (06 §9). yt-dlp breaks as platforms change, so update often.
#   scripts/update_tools.sh yt-dlp            # latest
#   scripts/update_tools.sh yt-dlp 2026.9.1   # a specific version
#   scripts/update_tools.sh maigret|sherlock [version]   # inv_username's tools
#   scripts/update_tools.sh holehe [version]   # inv_email's tool, with its httpx (requirements.in)
#   scripts/update_tools.sh transcribe        # relock the transcription CLI's environment
# Each tool has its own hash-locked environment under tools/py/<tool>/ (card R24): requirements.in
# names the pin, requirements.txt is compiled from it.
# Then rebuild the images, run the tool's canary and open a PR that records the new version:
#   scripts/run_canaries.py media_ingest
#   (inv_username: `scripts/run_canaries.py inv_username`, with both tools on PATH; and regenerate its
#   platforms.json with scripts/username_platforms.py)
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
tools="$root/tools/py"

compile() {  # compile tools/py/$1/requirements.txt from its .in, with extra uv arguments after it
  local tool="$1"
  shift
  (cd "$tools" && UV_CUSTOM_COMPILE_COMMAND="scripts/update_tools.sh $tool" \
    uv pip compile "$tool/requirements.in" --universal --python-version 3.12 --generate-hashes -q \
    -o "$tool/requirements.txt" "$@")
}

tool="${1:-yt-dlp}"
case "$tool" in
  yt-dlp) package="yt-dlp" pin="yt-dlp[default,curl-cffi,deno]" ;;
  maigret) package="maigret" pin="maigret" ;;
  sherlock) package="sherlock-project" pin="sherlock-project" ;;
  holehe) package="holehe" pin="holehe" ;;
  transcribe)
    compile transcribe --upgrade
    echo "tools/py/transcribe relocked. Run its tests: uv run --no-project --python 3.12 --with pytest --with numpy pytest tools/py"
    exit 0
    ;;
  *)
    echo "managed here: yt-dlp, maigret, sherlock, holehe, transcribe; other tools are pinned in deploy/images/*.Dockerfile" >&2
    exit 2
    ;;
esac

version="${2:-$(curl -fsSL "https://pypi.org/pypi/$package/json" | python3 -c 'import json,sys; print(json.load(sys.stdin)["info"]["version"])')}"
if [[ "$(head -n 1 "$tools/$tool/requirements.in")" == "$pin==$version" ]]; then
  echo "$tool is already $version"
  exit 0
fi
rest="$(tail -n +2 "$tools/$tool/requirements.in")"  # pins of libraries the tool is used with
printf '%s\n' "$pin==$version" ${rest:+"$rest"} > "$tools/$tool/requirements.in"
compile "$tool"
echo "$tool pinned to $version in tools/py/$tool/requirements.txt. Update docs/11-data-sources.md, rebuild and run the canary."
