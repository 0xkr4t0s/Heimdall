"""Normalisation rules for strong identifiers (03 §3). Each rule is pure and table-tested.

A rule returns the normalised value or raises `NormalizationError` (a `ValueError`) when the input
can't be that kind of identifier. `canonical_url` is the exception: M1 groups every reverse-search hit
by it (MV-004), so it passes anything that isn't an http(s) URL through trimmed instead of raising.
"""

from __future__ import annotations

import ipaddress
import re
import unicodedata
from functools import cache
from urllib.parse import parse_qsl, urlencode, urlsplit, urlunsplit

import phonenumbers
from publicsuffixlist import PublicSuffixList


class NormalizationError(ValueError):
    """The value isn't a valid identifier of the requested kind."""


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


# ---------- email ----------

GMAIL_DOMAINS = frozenset({"gmail.com", "googlemail.com"})


def email(value: str) -> str:
    """Trim, Unicode NFC, lower-case. `+tags` and Gmail dots are kept: they're part of the ID."""
    normed = unicodedata.normalize("NFC", value.strip()).lower()
    local, sep, host = normed.rpartition("@")
    if not sep or not local or not host or "@" in local or any(c.isspace() for c in normed):
        raise NormalizationError(f"not an email address: {value!r}")
    try:
        host = domain(host)
    except NormalizationError as exc:
        raise NormalizationError(f"not an email address: {value!r}") from exc
    return f"{local}@{host}"


def email_canonical(value: str) -> str:
    """The matching variant (`emailCanonical`): drop a `+tag`, and for Gmail drop the dots in the
    local part and fold googlemail.com into gmail.com. Never used for the entity ID."""
    local, _, host = email(value).rpartition("@")
    local = local.split("+", 1)[0] or local
    if host in GMAIL_DOMAINS:
        local, host = local.replace(".", ""), "gmail.com"
    return f"{local}@{host}"


# ---------- domain ----------

_LABEL = re.compile(r"^(?!-)[a-z0-9_-]{1,63}(?<!-)$")


@cache
def _psl() -> PublicSuffixList:
    return PublicSuffixList()  # bundled list; no network


@cache
def _icann_psl() -> PublicSuffixList:
    return PublicSuffixList(only_icann=True)


def domain(value: str) -> str:
    """Lower-case, strip a trailing dot, IDNA-encode (the same encoding `canonical_url` uses, so a
    domain and the host of a URL on it agree)."""
    raw = value.strip().rstrip(".")
    try:
        host = raw.encode("idna").decode("ascii").lower()
    except UnicodeError as exc:
        raise NormalizationError(f"not a domain: {value!r}") from exc
    labels = host.split(".")
    if len(host) > 253 or not all(_LABEL.match(label) for label in labels):
        raise NormalizationError(f"not a domain: {value!r}")
    return host


def registrable_domain(value: str) -> str | None:
    """The domain one label below its public suffix (`registrableDomain`), e.g. `example.co.uk` for
    `www.example.co.uk`. Private suffixes count, so `user.github.io` is its own registrable domain.
    `None` for a bare public suffix."""
    return _psl().privatesuffix(domain(value))


def icann_registered_domain(value: str) -> str | None:
    """The domain one label below its ICANN public suffix: what a registry has a record of, e.g.
    `herokuapp.com` for `myapp.herokuapp.com` and `github.io` itself (private suffixes are
    ignored, unlike `registrable_domain`). `None` for a bare ICANN suffix."""
    return _icann_psl().privatesuffix(domain(value))


# ---------- phone ----------


def phone(value: str, region: str | None = None) -> str:
    """E.164 via libphonenumber. Without a leading `+` the number needs `region` (ISO 3166 alpha-2)."""
    try:
        number = phonenumbers.parse(value, region.upper() if region else None)
    except phonenumbers.NumberParseException as exc:
        raise NormalizationError(f"not a phone number: {value!r}") from exc
    if not phonenumbers.is_possible_number(number):
        raise NormalizationError(f"not a phone number: {value!r}")
    return phonenumbers.format_number(number, phonenumbers.PhoneNumberFormat.E164)


# ---------- username ----------


def username(value: str) -> str:
    """As found, only trimmed (and a leading `@` dropped, which is a mention, not the name)."""
    name = value.strip().removeprefix("@").strip()
    if not name or any(c.isspace() for c in name):
        raise NormalizationError(f"not a username: {value!r}")
    return name


def username_canonical(value: str) -> str:
    """`usernameCanonical`: the username lower-cased. The strong ID is (platform, this)."""
    return username(value).lower()


def platform(value: str) -> str:
    """A service or platform name as the first part of a username's strong ID."""
    name = value.strip().lower()
    if not name:
        raise NormalizationError("empty platform")
    return name


# ---------- IP ----------


def ip(value: str) -> str:
    """`ipaddress` compressed form; an IPv4-mapped IPv6 address becomes the IPv4 address."""
    try:
        address = ipaddress.ip_address(value.strip())
    except ValueError as exc:
        raise NormalizationError(f"not an IP address: {value!r}") from exc
    if isinstance(address, ipaddress.IPv6Address) and address.ipv4_mapped is not None:
        address = address.ipv4_mapped
    return address.compressed


# ---------- vessel ----------


def imo(value: str) -> str:
    """Seven digits with a valid check digit (an optional `IMO` prefix is dropped)."""
    raw = re.sub(r"^imo[\s:.#-]*", "", value.strip(), flags=re.IGNORECASE)
    if not re.fullmatch(r"\d{7}", raw):
        raise NormalizationError(f"not an IMO number: {value!r}")
    digits = [int(c) for c in raw]
    if sum(d * (7 - i) for i, d in enumerate(digits[:6])) % 10 != digits[6]:
        raise NormalizationError(f"IMO check digit fails: {value!r}")
    return raw


def mmsi(value: str) -> str:
    """Nine digits."""
    raw = value.strip()
    if not re.fullmatch(r"\d{9}", raw):
        raise NormalizationError(f"not an MMSI: {value!r}")
    return raw


def vessel(imo_number: str | None = None, mmsi_number: str | None = None) -> str:
    """The vessel's strong ID: `imo:<7 digits>` when known, otherwise `mmsi:<9 digits>`."""
    if imo_number:
        return f"imo:{imo(imo_number)}"
    if mmsi_number:
        return f"mmsi:{mmsi(mmsi_number)}"
    raise NormalizationError("a vessel needs an IMO number or an MMSI")


# ---------- aircraft ----------


def icao24(value: str) -> str:
    """ICAO 24-bit address as six lower-case hex digits."""
    raw = value.strip().lower()
    if not re.fullmatch(r"[0-9a-f]{6}", raw):
        raise NormalizationError(f"not an ICAO 24-bit address: {value!r}")
    return raw


# ---------- company ----------


def lei(value: str) -> str:
    """ISO 17442: 20 alphanumerics, upper-case, ISO 7064 mod 97-10 check digits."""
    raw = re.sub(r"[\s-]", "", value).upper()
    if not re.fullmatch(r"[0-9A-Z]{18}[0-9]{2}", raw):
        raise NormalizationError(f"not an LEI: {value!r}")
    if int("".join(str(int(c, 36)) for c in raw)) % 97 != 1:
        raise NormalizationError(f"LEI check digits fail: {value!r}")
    return raw


def jurisdiction(value: str) -> str:
    """ISO 3166 alpha-2, optionally with a subdivision (`us-de`), lower-case as FtM stores it."""
    raw = value.strip().lower().replace("_", "-")
    if not re.fullmatch(r"[a-z]{2}(-[a-z0-9]{1,3})?", raw):
        raise NormalizationError(f"not a jurisdiction code: {value!r}")
    return raw


def registration_number(value: str) -> str:
    """Upper-case with spaces, dots, dashes and slashes removed. Leading zeros are significant
    (Companies House `00445790`)."""
    raw = re.sub(r"[\s./-]", "", value).upper()
    if not raw.isalnum():
        raise NormalizationError(f"not a registration number: {value!r}")
    return raw


def company(
    jurisdiction_code: str | None = None, number: str | None = None, lei_code: str | None = None
) -> str:
    """The company's strong ID: `lei:<LEI>` when known, otherwise `<jurisdiction>:<number>`."""
    if lei_code:
        return f"lei:{lei(lei_code)}"
    if jurisdiction_code and number:
        return f"{jurisdiction(jurisdiction_code)}:{registration_number(number)}"
    raise NormalizationError("a company needs an LEI or a jurisdiction and registration number")


# ---------- other Hd* strong identifiers ----------


def sha256_hex(value: str) -> str:
    """A SHA-256 fingerprint as 64 lower-case hex digits (colons and spaces dropped)."""
    raw = re.sub(r"[\s:]", "", value).lower()
    if not re.fullmatch(r"[0-9a-f]{64}", raw):
        raise NormalizationError(f"not a SHA-256 hex digest: {value!r}")
    return raw


def onion(value: str) -> str:
    """A v3 onion address: 56 base32 characters plus `.onion`, lower-case, without scheme or path."""
    raw = value.strip().lower()
    if "://" in raw:
        raw = urlsplit(raw).hostname or ""
    raw = raw.rstrip(".")
    labels = raw.split(".")
    if len(labels) < 2 or labels[-1] != "onion" or not re.fullmatch(r"[a-z2-7]{55}d", labels[-2]):
        raise NormalizationError(f"not a v3 onion address: {value!r}")
    return f"{labels[-2]}.onion"
