#!/usr/bin/env bash
# Bump yt-dlp to its latest release (06 §9). yt-dlp breaks as platforms change, so update often.
#   scripts/update_tools.sh yt-dlp            # latest
#   scripts/update_tools.sh yt-dlp 2026.9.1   # a specific version
# Then run the canaries and open a PR that records the new version:
#   cd backend && uv run pytest -m live --force-enable-socket heimdall/adapters/media_ingest
set -euo pipefail
cd "$(dirname "$0")/../backend"

tool="${1:-yt-dlp}"
if [[ "$tool" != "yt-dlp" ]]; then
  echo "only yt-dlp is managed here; other tools are pinned in deploy/images/*.Dockerfile" >&2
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
