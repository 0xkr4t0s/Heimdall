#!/usr/bin/env bash
# Bump a pinned tool to its latest release (06 §9). yt-dlp breaks as platforms change, so update often.
#   scripts/update_tools.sh yt-dlp            # latest
#   scripts/update_tools.sh yt-dlp 2026.9.1   # a specific version
#   scripts/update_tools.sh maigret|sherlock [version]   # inv_username's tools
#   scripts/update_tools.sh transcribe        # relock the transcription CLI's environment
# Each tool has its own hash-locked environment under tools/py/<tool>/ (card R24): requirements.in
# names the pin, requirements.txt is compiled from it. Until gate G3 yt-dlp and faster-whisper are also
# in the frozen Python backend's lock, and tools/py/test_pins.py checks both agree, so yt-dlp is bumped
# in backend/ first and tools/py/yt-dlp and tools/py/transcribe are compiled against backend/uv.lock.
# Then run the canaries and open a PR that records the new version:
#   cd backend && uv run pytest -m live --force-enable-socket heimdall/adapters/media_ingest
#   (inv_username: with both tools on PATH, heimdall/adapters/inv_username; and regenerate its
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

compile_against_backend() {  # the same, with backend/uv.lock's versions as constraints (until G3)
  local constraints
  constraints="$(mktemp)"
  (cd "$root/backend" && uv export --frozen --no-hashes --no-emit-project --no-header) > "$constraints"
  compile "$1" -c "$constraints"
  rm -f "$constraints"
}

tool="${1:-yt-dlp}"
if [[ "$tool" == "maigret" || "$tool" == "sherlock" ]]; then
  package="$tool"
  [[ "$tool" == "sherlock" ]] && package="sherlock-project"
  version="${2:-$(curl -fsSL "https://pypi.org/pypi/$package/json" | python3 -c 'import json,sys; print(json.load(sys.stdin)["info"]["version"])')}"
  echo "$package==$version" > "$tools/$tool/requirements.in"
  compile "$tool"
  echo "$tool pinned to $version in tools/py/$tool/requirements.txt. Update 11-data-sources.md and run the canary."
  exit 0
fi
if [[ "$tool" == "transcribe" ]]; then
  compile_against_backend transcribe
  echo "tools/py/transcribe relocked. Run its tests: uv run --no-project --python 3.12 --with pytest --with numpy pytest tools/py"
  exit 0
fi
if [[ "$tool" != "yt-dlp" ]]; then
  echo "managed here: yt-dlp, maigret, sherlock, transcribe; other tools are pinned in deploy/images/*.Dockerfile" >&2
  exit 2
fi
cd "$root/backend"
version="${2:-}"
if [[ -z "$version" ]]; then
  version="$(curl -fsSL https://pypi.org/pypi/yt-dlp/json | python3 -c 'import json,sys; print(json.load(sys.stdin)["info"]["version"])')"
fi
old="$(sed -nE 's/.*"yt-dlp\[[^]]*\]==([^"]+)".*/\1/p' pyproject.toml)"
if [[ -z "$old" ]]; then
  echo "yt-dlp pin not found in backend/pyproject.toml" >&2
  exit 1
fi
if [[ "$old" == "$version" ]]; then
  echo "yt-dlp is already $version"
  exit 0
fi
sed -i.bak -E "s/(\"yt-dlp\[[^]]*\]==)[^\"]+\"/\1${version}\"/" pyproject.toml && rm pyproject.toml.bak
uv lock --upgrade-package yt-dlp --upgrade-package yt-dlp-ejs
uv sync
echo "yt-dlp[default,curl-cffi,deno]==$version" > "$tools/yt-dlp/requirements.in"
compile_against_backend yt-dlp
echo "yt-dlp $old -> $(uv run yt-dlp --version) (backend and tools/py/yt-dlp). Run the media canaries before opening the PR."
