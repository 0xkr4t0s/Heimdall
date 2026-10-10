"""Pure helpers for capture_page (04 §3 rule 2): the bundle's JSON files, the WARC, and the archive
services' answers. No I/O except `write_warc`, which writes to a path it is given."""

from __future__ import annotations

import json
import re
from collections.abc import Mapping
from dataclasses import dataclass, field
from datetime import UTC, datetime
from io import BytesIO
from pathlib import Path
from typing import Any
from urllib.parse import urlsplit

from warcio.statusandheaders import StatusAndHeaders
from warcio.warcwriter import WARCWriter

Headers = list[tuple[str, str]]

# Playwright hands over decoded bodies, so the headers that describe the wire encoding no longer
# apply to the stored payload; the WARC gets a Content-Length for what it actually holds.
_WIRE_HEADERS = frozenset({"content-encoding", "transfer-encoding", "content-length"})
# Session material of the research profile never goes into evidence (05 §2.7).
_SESSION_HEADERS = frozenset({"cookie", "authorization", "proxy-authorization"})


@dataclass
class Exchange:
    """One request/response pair seen by the browser while the page loaded."""

    url: str
    method: str
    request_headers: Headers
    status: int
    status_text: str
    response_headers: Headers
    body: bytes | None  # None: not available (redirects) or left out (size cap)
    seen_at: datetime
    post_data: bytes | None = None


@dataclass
class WarcStats:
    records: int = 0
    responses: int = 0
    bodies_left_out: int = 0  # over the size cap; listed so a reader knows the WARC is partial
    hosts: set[str] = field(default_factory=set[str])


def _iso(dt: datetime) -> str:
    return dt.astimezone(UTC).strftime("%Y-%m-%dT%H:%M:%SZ")


def warc_response_headers(ex: Exchange) -> StatusAndHeaders:
    headers = [(k, v) for k, v in ex.response_headers if k.lower() not in _WIRE_HEADERS]
    headers.append(("Content-Length", str(len(ex.body or b""))))
    status = f"{ex.status} {ex.status_text}".strip()
    return StatusAndHeaders(status, headers, protocol="HTTP/1.1")


def warc_request_headers(ex: Exchange) -> StatusAndHeaders:
    parts = urlsplit(ex.url)
    target = (parts.path or "/") + (f"?{parts.query}" if parts.query else "")
    headers = [
        (k, v) for k, v in ex.request_headers if not k.startswith(":") and k.lower() not in _SESSION_HEADERS
    ]
    if not any(k.lower() == "host" for k, _ in headers):
        headers.insert(0, ("Host", parts.netloc))
    return StatusAndHeaders(f"{ex.method} {target} HTTP/1.1", headers, is_http_request=True)


def write_warc(path: Path, exchanges: list[Exchange], *, info: dict[str, Any]) -> WarcStats:
    """A gzipped WARC 1.1 file: a warcinfo record, then a response and a request record per exchange
    (05 §2.5). Only http(s) exchanges are written."""
    stats = WarcStats()
    with path.open("wb") as fh:
        writer = WARCWriter(fh, gzip=True, warc_version="1.1")
        writer.write_record(writer.create_warcinfo_record(path.name, info))
        stats.records += 1
        for ex in exchanges:
            if urlsplit(ex.url).scheme not in ("http", "https"):
                continue
            if ex.body is None and not (300 <= ex.status < 400):
                stats.bodies_left_out += 1
            date = {"WARC-Date": _iso(ex.seen_at)}
            response = writer.create_warc_record(
                ex.url,
                "response",
                payload=BytesIO(ex.body or b""),
                http_headers=warc_response_headers(ex),
                warc_headers_dict=dict(date),
            )
            request = writer.create_warc_record(
                ex.url,
                "request",
                payload=BytesIO(ex.post_data or b""),
                http_headers=warc_request_headers(ex),
                warc_headers_dict={
                    **date,
                    "WARC-Concurrent-To": str(response.rec_headers.get_header("WARC-Record-ID")),
                },
            )
            writer.write_record(response)
            writer.write_record(request)
            stats.records += 2
            stats.responses += 1
            stats.hosts.add(urlsplit(ex.url).hostname or "")
    return stats


def tls_summary(details: Mapping[str, Any] | None) -> dict[str, Any] | None:
    """Playwright's `security_details()` → issuer, subject, protocol and validity as RFC 3339."""
    if not details:
        return None

    def when(epoch: Any) -> str | None:
        return _iso(datetime.fromtimestamp(float(epoch), UTC)) if epoch is not None else None

    return {
        "protocol": details.get("protocol"),
        "issuer": details.get("issuer"),
        "subject_name": details.get("subjectName"),
        "valid_from": when(details.get("validFrom")),
        "valid_to": when(details.get("validTo")),
    }


def to_json(doc: dict[str, Any]) -> bytes:
    """Stable, readable JSON for bundle files (sorted keys, so equal content hashes equally)."""
    return (json.dumps(doc, sort_keys=True, indent=2, ensure_ascii=False) + "\n").encode()


# ---- Internet Archive, Save Page Now ----

_WAYBACK = re.compile(r"/web/(\d{14})[a-z_]*/(.+)$")
_SPN_JOB = re.compile(r"""watchJob\(\s*["'](spn2-[0-9a-f]+)["']""")


@dataclass(frozen=True)
class Snapshot:
    url: str
    archived_at: str | None  # RFC 3339, as the service reports it


def wayback_time(ts: str) -> str | None:
    try:
        return _iso(datetime.strptime(ts, "%Y%m%d%H%M%S").replace(tzinfo=UTC))
    except ValueError:
        return None


def wayback_snapshot(url_or_path: str, base_url: str) -> Snapshot | None:
    """`/web/<14 digits>/<url>` (absolute or relative) → the snapshot and its time."""
    m = _WAYBACK.search(urlsplit(url_or_path).path + _query(url_or_path))
    if m is None:
        return None
    return Snapshot(
        url=f"{base_url.rstrip('/')}/web/{m.group(1)}/{m.group(2)}", archived_at=wayback_time(m.group(1))
    )


def _query(url: str) -> str:
    query = urlsplit(url).query
    return f"?{query}" if query else ""


def parse_spn_submit(
    final_url: str, headers: dict[str, str], body: str, base_url: str
) -> Snapshot | str | None:
    """Save Page Now's answer to `GET /save/<url>`: a snapshot (a redirect to it, or its
    Content-Location), a job id to poll (the SPN2 status page), or None if neither is there."""
    found = wayback_snapshot(final_url, base_url)
    if found is None and (location := headers.get("content-location")):
        found = wayback_snapshot(location, base_url)
    if found is not None:
        return found
    m = _SPN_JOB.search(body)
    return m.group(1) if m else None


def parse_spn_status(doc: dict[str, Any], base_url: str) -> Snapshot | str | None:
    """`GET /save/status/<job_id>`: a Snapshot once done, "pending" while running, None on error."""
    status = doc.get("status")
    if status == "pending":
        return "pending"
    if status == "success" and doc.get("timestamp") and doc.get("original_url"):
        ts = str(doc["timestamp"])
        return Snapshot(
            url=f"{base_url.rstrip('/')}/web/{ts}/{doc['original_url']}", archived_at=wayback_time(ts)
        )
    return None


# ---- archive.today ----

_ARCHIVE_TODAY_ID = re.compile(r"^/[A-Za-z0-9]{4,12}$")
# The service answers on several mirror domains and may redirect between them.
_ARCHIVE_TODAY_HOSTS = re.compile(r"^archive\.(?:today|ph|is|li|md|vn|fo)$")


def archive_today_snapshot(url: str, base_url: str) -> bool:
    """True for a finished snapshot page (`https://archive.ph/AbCd1`), not the submit or work-in-
    progress pages (`/submit/`, `/wip/AbCd1`)."""
    parts = urlsplit(url)
    host = parts.hostname or ""
    same_service = host == urlsplit(base_url).hostname or bool(_ARCHIVE_TODAY_HOSTS.match(host))
    return same_service and bool(_ARCHIVE_TODAY_ID.match(parts.path))
