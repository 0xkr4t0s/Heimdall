"""Strip a recorded page down to a safe fixture (08 §2.5): no scripts, styles or frames, no embedded
app state, no event handlers, minus any elements you name. Then report what still looks like a
token, an ID, an IP address or a place, so you can check it before committing.

    cd backend && uv run python ../scripts/sanitize_fixture.py raw.html out.html --remove '.SerpFooter'
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

from selectolax.lexbor import LexborHTMLParser as HTMLParser

DROP_TAGS = "script, noscript, style, link, iframe, object, embed, meta[http-equiv], base, svg use"
DROP_ATTRS = re.compile(r"^(data-state|data-bem|data-log-node|data-counter|data-ved|data-p|jsdata|jsaction|on\w+)$")
# Query parameters that carry request or session IDs; their values are replaced.
SCRUB_PARAMS = ("reqid", "yandexuid", "sk", "ei", "ved", "sid", "session", "psid", "csrf_token")
SUSPICIOUS = [
    (re.compile(r"(?i)\b(?:%s)=(?!REDACTED)[^&\"'\s]+" % "|".join(SCRUB_PARAMS)), "request/session ID"),
    (re.compile(r"(?i)(yandexuid|_ym_uid|session|csrf|token|secret|sk=|uid=)[^\s\"'&]{0,40}"), "token-like"),
    (re.compile(r"\b(?:\d{1,3}\.){3}\d{1,3}\b"), "IPv4 address"),
    (re.compile(r"[\w.+-]+@[\w-]+\.[\w.]+"), "e-mail address"),
]


def sanitize(html: str, remove: list[str]) -> str:
    tree = HTMLParser(html)
    for selector in [DROP_TAGS, *remove]:
        for node in tree.css(selector):
            node.decompose()
    for node in tree.css("*"):
        for name in list(node.attributes):
            if DROP_ATTRS.match(name):
                del node.attrs[name]
    out = tree.html or ""
    out = re.sub(
        r"(?i)\b(%s)=[^&\"'\s]+" % "|".join(SCRUB_PARAMS), lambda m: f"{m.group(1)}=REDACTED", out
    )
    return out if out.lower().startswith("<!doctype") else "<!doctype html>\n" + out


def report(html: str, places: list[str]) -> list[str]:
    findings = []
    for pattern, label in SUSPICIOUS:
        for match in sorted(set(pattern.findall(html)))[:10]:
            findings.append(f"{label}: {match}")
    for place in places:
        if place.lower() in html.lower():
            findings.append(f"place: {place}")
    return findings


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("source", type=Path)
    parser.add_argument("target", type=Path)
    parser.add_argument("--remove", action="append", default=[], help="CSS selector of elements to drop")
    parser.add_argument("--place", action="append", default=[], help="a location to make sure is gone")
    args = parser.parse_args()
    clean = sanitize(args.source.read_text(), args.remove)
    args.target.write_text(clean)
    findings = report(clean, args.place)
    print(f"wrote {args.target} ({len(clean):,} bytes)")
    for finding in findings:
        print("  check:", finding)
    return 1 if any(f.startswith("place:") for f in findings) else 0


if __name__ == "__main__":
    sys.exit(main())
