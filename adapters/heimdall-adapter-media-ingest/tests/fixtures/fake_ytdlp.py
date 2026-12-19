# ruff: noqa: T201  (a CLI stand-in: printing is its job)
"""A stand-in for yt-dlp in contract tests: same CLI shape, scripted by the URL's last path segment.

    ok        → media.mp4 (the tiny fixture video) + media.info.json (the Twitter fixture), progress
    two       → two unmerged format files (ffmpeg missing)
    nofile    → exit 0 without writing anything
    toolarge  → the max-filesize notice, no file
    ratelimit → HTTP 429 error, exit 1
    bot       → the real YouTube bot-check error, exit 1
    proxyerr  → an error message that quotes the proxy URL, exit 1
    unsupported → "Unsupported URL", exit 1
    hang      → one progress line, then sleeps

It records its argv, environment and PID to <-P dir>/../ytdlp-call.json for assertions.
"""

from __future__ import annotations

import json
import os
import shutil
import sys
import time
from pathlib import Path

FIXTURES = Path(__file__).parent


def main(argv: list[str]) -> int:
    if argv == ["--version"]:
        print("2026.08.19")
        return 0
    workdir = Path(argv[argv.index("-P") + 1])
    url = argv[-1]
    (workdir.parent / "ytdlp-call.json").write_text(
        json.dumps({"argv": argv, "env": dict(os.environ), "pid": os.getpid()})
    )
    mode = url.rstrip("/").rsplit("/", 1)[-1]
    if mode == "ok":
        for done in (0, 1024, 2860):
            print(f"HDPROGRESS {done} 2860 NA", flush=True)
        shutil.copy(FIXTURES / "2026-10-03_tiny.mp4", workdir / "media.mp4")
        info = json.loads((FIXTURES / "2026-10-03_twitter_info.json").read_text())
        info["cookies"] = "auth_token=SECRET-SESSION; Domain=.x.com"
        (workdir / "media.info.json").write_text(json.dumps(info))
        return 0
    if mode == "two":
        (workdir / "media.f1.mp4").write_bytes(b"v")
        (workdir / "media.f2.m4a").write_bytes(b"a")
        (workdir / "media.info.json").write_text("{}")
        return 0
    if mode == "nofile":
        return 0
    if mode == "toolarge":
        print("[download] File is larger than max-filesize (5000000000 bytes > 4294967296 bytes). Aborting.")
        return 0
    errors = {
        "ratelimit": "ERROR: [generic] x: Unable to download webpage: HTTP Error 429: TOO MANY REQUESTS",
        "bot": "ERROR: [youtube] jNQXAC9IVRw: Sign in to confirm you\u2019re not a bot.",
        "proxyerr": f"ERROR: Unable to connect to proxy {argv[argv.index('--proxy') + 1]}: refused",
        "unsupported": f"ERROR: Unsupported URL: {url}",
    }
    if mode in errors:
        print(errors[mode], file=sys.stderr)
        return 1
    if mode == "hang":
        print("HDPROGRESS 10 1000 NA", flush=True)
        time.sleep(60)
        return 0
    print(f"ERROR: fake yt-dlp has no mode {mode!r}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
