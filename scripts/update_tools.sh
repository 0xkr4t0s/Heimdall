#!/usr/bin/env bash
# Bump a pinned tool to its latest release (06 §9). yt-dlp breaks as platforms change, so update often.
#   scripts/update_tools.sh yt-dlp            # latest
#   scripts/update_tools.sh yt-dlp 2026.9.1   # a specific version
#   scripts/update_tools.sh maigret|sherlock [version]   # inv_username's tools (deploy/images/tools/)
# Then run the canaries and open a PR that records the new version:
#   cd backend && uv run pytest -m live --force-enable-socket heimdall/adapters/media_ingest
#   (inv_username: with both tools on PATH, heimdall/adapters/inv_username; and regenerate its
#   platforms.json with scripts/username_platforms.py)
set -euo pipefail
cd "$(dirname "$0")/../backend"

tool="${1:-yt-dlp}"
if [[ "$tool" == "maigret" || "$tool" == "sherlock" ]]; then
  package="$tool"
  [[ "$tool" == "sherlock" ]] && package="sherlock-project"
  version="${2:-$(curl -fsSL "https://pypi.org/pypi/$package/json" | python3 -c 'import json,sys; print(json.load(sys.stdin)["info"]["version"])')}"
  cd ../deploy/images/tools
  echo "$package==$version" > "$tool.in"
  uv pip compile "$tool.in" --universal --python-version 3.12 --generate-hashes -q -o "$tool.txt"
  echo "$tool pinned to $version in deploy/images/tools/$tool.txt. Update 11-data-sources.md and run the canary."
  exit 0
fi
if [[ "$tool" != "yt-dlp" ]]; then
  echo "managed here: yt-dlp, maigret, sherlock; other tools are pinned in deploy/images/*.Dockerfile" >&2
  exit 2
fi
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
echo "yt-dlp $old -> $(uv run yt-dlp --version). Run the media canaries before opening the PR."
