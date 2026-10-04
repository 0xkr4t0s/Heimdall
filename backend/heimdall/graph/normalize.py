"""Normalisation rules for strong identifiers (03 §3). Each rule is pure and table-tested.

M1 needs only URLs (reverse-search hits are grouped by canonical URL, MV-004); the other rules in
03 §3 (email, domain, phone, ...) arrive with M2.1.
"""

from __future__ import annotations

from urllib.parse import parse_qsl, urlencode, urlsplit, urlunsplit

# Query parameters that only track the click, never identify the page (03 §3).
TRACKING_PARAMS = frozenset({"fbclid", "gclid", "igshid", "si"})
DEFAULT_PORTS = {"http": 80, "https": 443}


def _is_tracking(name: str) -> bool:
    return name.lower().startswith("utm_") or name.lower() in TRACKING_PARAMS


def canonical_url(url: str) -> str:
    """Lower-case scheme and host; drop default ports, the fragment and tracking params; sort the
    query; strip a trailing slash except on the root. Hosts are IDNA-encoded so Unicode and
    punycode spellings of the same domain agree. Anything that isn't an http(s) URL is returned
    trimmed but otherwise unchanged."""
    raw = url.strip()
    parts = urlsplit(raw)
    scheme = parts.scheme.lower()
    if scheme not in DEFAULT_PORTS or not parts.hostname:
        return raw
    host = parts.hostname.rstrip(".")
    try:
        host = host.encode("idna").decode("ascii")
    except UnicodeError:
        host = host.lower()
    host = host.lower()
    if ":" in host:  # IPv6 literal
        host = f"[{host}]"
    netloc = host
    try:
        port = parts.port
    except ValueError:
        port = None
    if port is not None and port != DEFAULT_PORTS[scheme]:
        netloc = f"{host}:{port}"
    if parts.username:
        netloc = f"{parts.username}{':' + parts.password if parts.password else ''}@{netloc}"
    query = urlencode(
        sorted((k, v) for k, v in parse_qsl(parts.query, keep_blank_values=True) if not _is_tracking(k))
    )
    path = parts.path or "/"
    if path != "/" and path.endswith("/"):
        path = path.rstrip("/") or "/"
    return urlunsplit((scheme, netloc, path, query, ""))
