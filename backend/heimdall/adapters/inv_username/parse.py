"""Pure parsing for inv_username (INV-001, INV-002): tool output → account hits, no I/O.

Maigret's `-J simple` report is a JSON object of claimed sites; Sherlock's `--csv` report has one
row per site checked. Both tools print one line per site to stdout, which only feeds progress and
the "did the route work at all" check: the hits always come from the reports kept as evidence.
"""

from __future__ import annotations

import csv
import io
import json
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Literal

from pydantic import BaseModel

Tool = Literal["maigret", "sherlock"]
TOOLS: tuple[Tool, ...] = ("maigret", "sherlock")

# Profile fields Maigret parses (socid_extractor key names) → what they mean for the account.
NAME_KEYS = ("fullname", "name", "full_name", "display_name")
BIO_KEYS = ("bio", "description", "about")
LOCATION_KEYS = ("location", "city")
AVATAR_KEYS = ("image", "avatar", "image_url", "avatar_url", "photo")
CREATED_KEYS = ("created_at", "registered_at")
_NOT_FIELDS = frozenset({"_extractor", "username"})

_ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")
_SITE_LINE = re.compile(r"^\[(?P<mark>\+\+|\+|-|\?)\] (?P<site>[^:\[\]]+?)(?: \[[^\]]*\])?: (?P<text>.*)$")
_TOTAL = re.compile(r"Starting a search on top (\d+) sites")
_BAD = re.compile(r"[\s\x00-\x1f\x7f#{}/\\]")

PLATFORM_ALIASES: dict[str, str] = json.loads(
    (Path(__file__).with_name("platforms.json")).read_text(encoding="utf-8")
)


class AccountHit(BaseModel):
    """One account on one platform, merged across the tools that found it (INV-001)."""

    platform: str  # Maigret's site name where Maigret knows the site (platforms.json)
    username: str  # the identifier searched, as given
    id_type: str = "username"  # Maigret identifier type ("username", "vk_id", ...)
    profile_url: str  # Maigret's, when both tools found it
    profile_urls: dict[Tool, str] = {}  # each tool's profile URL (their URL patterns can differ)
    found_by: list[Tool]
    searched: str  # the identifier whose search found it
    depth: int  # 0 = the operator's username, 1+ = found by recursion (INV-002)
    tags: list[str] = []
    fields: dict[str, str] = {}  # every profile field Maigret parsed, as it reported them
    name: str | None = None
    bio: str | None = None
    location: str | None = None
    avatar_url: str | None = None
    created_at: str | None = None
    links: list[str] = []
    discovered: dict[str, str] = {}  # identifiers on the profile → Maigret id type
    entity_id: str | None = None
    evidence: dict[str, str] = {}  # tool → sha256 of its report


@dataclass
class SiteLines:
    """What a tool's stdout says about one search: sites checked, failed and found."""

    total: int | None = None
    checked: int = 0
    errors: int = 0
    found: int = 0
    error_samples: list[str] = field(default_factory=list[str])

    @property
    def error_ratio(self) -> float:
        return self.errors / self.checked if self.checked else 0.0


def check_username(value: str) -> str:
    """The username as the tools get it: trimmed, a leading `@` dropped, and refused when it holds
    characters that the tools treat specially (`#`, `{}`, path separators), whitespace or control
    characters."""
    name = value.strip().removeprefix("@").strip()
    if not name or len(name) > 100 or _BAD.search(name):
        raise ValueError("a username has 1 to 100 characters, without spaces, #, {, }, / or \\")
    return name


def clean_line(raw: str) -> str:
    """A stdout line without colour codes or the carriage-return redraws."""
    return _ANSI.sub("", raw.split("\r")[-1]).strip()


def site_line(line: str, lines: SiteLines) -> None:
    """Count one stdout line of Maigret (`--print-not-found --print-errors`) or Sherlock
    (`--print-all`): `[+] Site: url` found, `[-] Site: Not found!` not, `[?] Site: <error>` (Maigret)
    or `[-] Site: <error>` (Sherlock) failed."""
    if (m := _TOTAL.search(line)) is not None:
        lines.total = int(m.group(1))
        return
    m = _SITE_LINE.match(line)
    if m is None:
        return
    mark, text = m.group("mark"), m.group("text").strip()
    lines.checked += 1
    if mark in ("+", "++") or text.startswith(("http://", "https://")):
        lines.found += 1
    elif mark == "?" or not _not_found(text):
        lines.errors += 1
        if len(lines.error_samples) < 5:
            lines.error_samples.append(f"{m.group('site')}: {text}"[:200])


def _not_found(text: str) -> bool:
    return text.lower().rstrip("!").strip() in {"not found", "illegal username format for this site"}


def maigret_hits(report: dict[str, Any], *, searched: str, id_type: str, depth: int) -> list[AccountHit]:
    """Claimed sites from a Maigret `-J simple` report. "Similar" matches (a site search that found
    a name like it) are dropped: they aren't this username's accounts."""
    hits: list[AccountHit] = []
    for site, data in report.items():
        if not isinstance(data, dict) or data.get("is_similar"):
            continue
        status: dict[str, Any] = data.get("status") or {}
        if status.get("status") != "Claimed":
            continue
        url = str(data.get("url_user") or status.get("url") or "")
        if not url.startswith(("http://", "https://")):
            continue
        ids = {str(k): _text(v) for k, v in (status.get("ids") or {}).items()}
        fields = {k: v for k, v in ids.items() if k not in _NOT_FIELDS and v}
        links = [str(u) for u in data.get("ids_links") or [] if _is_url(u)]
        if _is_url(fields.get("website")):
            links.append(fields["website"])
        discovered = {
            str(k): str(v)
            for k, v in (data.get("ids_usernames") or {}).items()
            if isinstance(k, str) and isinstance(v, str)
        }
        hits.append(
            AccountHit(
                platform=str(site),
                username=str(data.get("username") or searched),
                id_type=id_type,
                profile_url=url,
                profile_urls={"maigret": url},
                found_by=["maigret"],
                searched=searched,
                depth=depth,
                tags=[str(t) for t in status.get("tags") or []],
                fields=fields,
                name=_pick(fields, NAME_KEYS),
                bio=_pick(fields, BIO_KEYS),
                location=_pick(fields, LOCATION_KEYS),
                avatar_url=next((fields[k] for k in AVATAR_KEYS if _is_url(fields.get(k))), None),
                created_at=_pick(fields, CREATED_KEYS),
                links=list(dict.fromkeys(links)),
                discovered=discovered,
            )
        )
    return hits


def sherlock_hits(text: str, *, searched: str, depth: int) -> tuple[list[AccountHit], SiteLines]:
    """Claimed rows from a Sherlock `--csv --print-all` report, plus its counts per status."""
    hits: list[AccountHit] = []
    counts = SiteLines()
    for row in csv.DictReader(io.StringIO(text)):
        exists = (row.get("exists") or "").strip()
        counts.checked += 1
        if exists in ("Unknown", "WAF"):
            counts.errors += 1
            continue
        url = (row.get("url_user") or "").strip()
        if exists != "Claimed" or not url.startswith(("http://", "https://")):
            continue
        counts.found += 1
        name = (row.get("name") or "").strip()
        hits.append(
            AccountHit(
                platform=PLATFORM_ALIASES.get(name, name),
                username=(row.get("username") or searched).strip(),
                profile_url=url,
                profile_urls={"sherlock": url},
                found_by=["sherlock"],
                searched=searched,
                depth=depth,
            )
        )
    return hits, counts


def hit_key(hit: AccountHit) -> tuple[str, str]:
    """Hits are the same account when platform and username match, ignoring case (03 §3)."""
    return (hit.platform.strip().lower(), hit.username.strip().lower())


def merge(hits: list[AccountHit]) -> list[AccountHit]:
    """One hit per platform and username. Maigret's parsed fields win (04 §6); the tools and profile
    URLs add up. Order: as first found."""
    merged: dict[tuple[str, str], AccountHit] = {}
    for hit in hits:
        key = hit_key(hit)
        have = merged.get(key)
        if have is None:
            merged[key] = hit.model_copy(deep=True)
            continue
        if "maigret" in hit.found_by and "maigret" not in have.found_by:
            hit = hit.model_copy(deep=True)
            have, hit = hit, have
            merged[key] = have
        have.found_by = [t for t in TOOLS if t in {*have.found_by, *hit.found_by}]
        have.profile_urls = {**hit.profile_urls, **have.profile_urls}
        have.tags = list(dict.fromkeys([*have.tags, *hit.tags]))
    return list(merged.values())


def maigret_input_line(value: str, id_type: str) -> str:
    """A line of Maigret's `--input-file`: always typed, so a value with a colon stays whole."""
    return f"{id_type}:{value}"


def _pick(fields: dict[str, str], keys: tuple[str, ...]) -> str | None:
    return next((fields[k] for k in keys if fields.get(k)), None)


def _text(value: Any) -> str:
    return value if isinstance(value, str) else json.dumps(value, ensure_ascii=False)


def _is_url(value: Any) -> bool:
    return isinstance(value, str) and value.startswith(("http://", "https://")) and " " not in value
