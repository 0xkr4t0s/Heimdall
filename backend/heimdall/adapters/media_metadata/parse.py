"""Pure parts of media_metadata (04 §3 rule 2): tool arguments, and ExifTool/ffprobe JSON → the
highlights MV-007 asks for (GPS, device, software, created/modified timestamps)."""

from __future__ import annotations

import re
from collections.abc import Iterable, Mapping
from datetime import UTC, date, datetime, timedelta, timezone
from typing import Any, Literal

from pydantic import BaseModel

Role = Literal["created", "modified", "gps"]
Zone = Literal["explicit", "assumed_utc", "unknown"]


class Gps(BaseModel):
    latitude: float
    longitude: float
    altitude_m: float | None = None
    source: str  # the tag it came from, e.g. "Composite:GPSLatitude" or "ffprobe:location"


class Device(BaseModel):
    make: str | None = None
    model: str | None = None
    lens: str | None = None
    serial: str | None = None


class Timestamp(BaseModel):
    tag: str  # "ExifIFD:DateTimeOriginal", "ffprobe:format.creation_time", ...
    role: Role
    raw: str
    iso: str | None  # ISO 8601; carries an offset only when the file (or its format's spec) gives one
    zone: Zone  # where the offset came from; "unknown" means local time of an unknown zone


class Highlights(BaseModel):
    gps: Gps | None = None
    device: Device | None = None
    software: list[str] = []
    created: Timestamp | None = None
    modified: Timestamp | None = None
    timestamps: list[Timestamp] = []
    warnings: list[str] = []


# ---- tool arguments ----


def exiftool_argv(exiftool: str, path: str) -> list[str]:
    """Every tag, numeric values (`-n`: signed decimal GPS), family-1 groups (`IFD0:Make`), duplicates
    kept (`-a`). The System group describes the stored blob (its path, permissions, file dates on this
    host), not the media, so it is left out."""
    return [exiftool, "-j", "-G1", "-a", "-n", "--System:all", "-api", "LargeFileSupport=1", path]


def ffprobe_argv(ffprobe: str, path: str) -> list[str]:
    return [
        ffprobe, "-v", "error", "-protocol_whitelist", "file,pipe",  # no fetching (06 §8)
        "-print_format", "json", "-show_format", "-show_streams", path,
    ]  # fmt: skip


def clean_exiftool(doc: Any) -> dict[str, Any]:
    """ExifTool's `-j` output for one file, without `SourceFile` (a path on this host)."""
    if not isinstance(doc, list) or len(doc) != 1 or not isinstance(doc[0], dict):  # pyright: ignore[reportUnknownArgumentType]
        raise ValueError("expected ExifTool JSON for one file")
    tags: dict[str, Any] = dict(doc[0])  # pyright: ignore[reportUnknownArgumentType]
    tags.pop("SourceFile", None)
    return tags


def clean_ffprobe(doc: Any) -> dict[str, Any]:
    """ffprobe's JSON without `format.filename` (a path on this host)."""
    if not isinstance(doc, dict):
        raise ValueError("expected an ffprobe JSON object")
    out: dict[str, Any] = dict(doc)  # pyright: ignore[reportUnknownArgumentType]
    fmt = out.get("format")
    if isinstance(fmt, dict):
        out["format"] = {k: v for k, v in fmt.items() if k != "filename"}  # pyright: ignore[reportUnknownVariableType]
    return out


# ---- highlights ----

# Tag names (without group) per role, best first: the first one present becomes created/modified.
CREATED = (
    "SubSecDateTimeOriginal", "DateTimeOriginal", "CreationDate", "DateCreated", "DateTimeCreated",
    "DigitalCreationDateTime", "SubSecCreateDate", "CreateDate", "CreationTime", "MediaCreateDate",
    "TrackCreateDate", "creation_time",
)  # fmt: skip
MODIFIED = ("SubSecModifyDate", "ModifyDate", "MetadataDate", "MediaModifyDate", "TrackModifyDate")
GPS_TIME = ("GPSDateTime",)
# EXIF keeps the zone in a separate tag (EXIF 2.31).
EXIF_OFFSETS = {"DateTimeOriginal": "OffsetTimeOriginal", "CreateDate": "OffsetTimeDigitized",
                "ModifyDate": "OffsetTime"}  # fmt: skip
# QuickTime's header dates are UTC by the format's spec, though ExifTool prints them without a zone.
QUICKTIME_UTC = {"CreateDate", "ModifyDate", "TrackCreateDate", "TrackModifyDate", "MediaCreateDate",
                 "MediaModifyDate"}  # fmt: skip

MAKE = ("Make", "com.apple.quicktime.make", "com.android.manufacturer")
MODEL = ("Model", "UniqueCameraModel", "com.apple.quicktime.model", "com.android.model")
LENS = ("LensModel", "LensID", "Lens", "LensInfo")
SERIAL = ("SerialNumber", "BodySerialNumber", "InternalSerialNumber", "CameraSerialNumber")
SOFTWARE = ("Software", "CreatorTool", "ProcessingSoftware", "HistorySoftwareAgent", "Encoder",
            "EncodedBy", "com.apple.quicktime.software", "com.android.version", "encoder")  # fmt: skip
STRIPPED = "No camera, GPS or capture-date tags: the file may be stripped (platforms do this on upload)"
LOCATION = ("location", "com.apple.quicktime.location.ISO6709")  # ISO 6709 strings in ffprobe tags
CAPTURE_HINTS = ("Make", "Model", "DateTimeOriginal", "GPSLatitude", "CreationDate")

_DATE = re.compile(
    r"^(\d{4})[:-](\d{2})[:-](\d{2})"
    r"(?:[ T](\d{2}):(\d{2})(?::(\d{2})(\.\d+)?)?)?"
    r"\s*(Z|[+-]\d{2}:?\d{2})?$"
)
_ISO6709 = re.compile(r"^([+-]\d+(?:\.\d+)?)([+-]\d+(?:\.\d+)?)([+-]\d+(?:\.\d+)?)?(?:CRS[^/]*)?/?$")


def parse_datetime(raw: str, offset: str | None = None) -> tuple[str, bool] | None:
    """An ExifTool or ISO date ("2026:10:03 14:05:06.25+02:00", "2026-10-03T12:05:06.000000Z") →
    (ISO 8601, has an offset). `offset` ("+02:00") applies when the value has none. All-zero and
    impossible dates (cameras with an unset clock) give None."""
    match = _DATE.match(raw.strip())
    if not match:
        return None
    y, mo, d, h, mi, s, frac, zone = match.groups()
    try:
        if h is None:
            return date(int(y), int(mo), int(d)).isoformat(), False
        micro = round(float(frac) * 1_000_000) if frac else 0
        value = datetime(int(y), int(mo), int(d), int(h), int(mi), int(s or 0), min(micro, 999_999))
    except ValueError:
        return None
    zone = zone or offset
    if zone:
        tz = _zone(zone)
        if tz is None:
            return None
        value = value.replace(tzinfo=tz)
    return value.isoformat(), value.tzinfo is not None


def _zone(text: str) -> timezone | None:
    if text == "Z":
        return UTC
    match = re.fullmatch(r"([+-])(\d{2}):?(\d{2})", text.strip())
    if not match:
        return None
    sign = 1 if match.group(1) == "+" else -1
    minutes = int(match.group(2)) * 60 + int(match.group(3))
    return timezone(sign * timedelta(minutes=minutes)) if minutes < 24 * 60 else None


def parse_iso6709(text: str) -> tuple[float, float, float | None] | None:
    """ "+48.8584+002.2945+035.000/" → (48.8584, 2.2945, 35.0). Degrees, or DDMM(SS) forms."""
    match = _ISO6709.match(text.strip())
    if not match:
        return None
    lat = _iso6709_part(match.group(1), 2)
    lon = _iso6709_part(match.group(2), 3)
    if lat is None or lon is None or abs(lat) > 90 or abs(lon) > 180:
        return None
    alt = float(match.group(3)) if match.group(3) else None
    return lat, lon, alt


def _iso6709_part(text: str, degree_digits: int) -> float | None:
    sign = -1 if text[0] == "-" else 1
    whole, _, frac = text[1:].partition(".")
    frac_value = float(f"0.{frac}") if frac else 0.0
    if len(whole) == degree_digits:
        return sign * (int(whole) + frac_value)
    if len(whole) == degree_digits + 2:  # DDMM.mm
        return sign * (int(whole[:degree_digits]) + (int(whole[degree_digits:]) + frac_value) / 60)
    if len(whole) == degree_digits + 4:  # DDMMSS.ss
        deg, mins, secs = whole[:degree_digits], whole[degree_digits:-2], whole[-2:]
        return sign * (int(deg) + int(mins) / 60 + (int(secs) + frac_value) / 3600)
    return None


def _name(key: str) -> str:
    return key.rsplit(":", 1)[-1]


def _group(key: str) -> str:
    return key.rsplit(":", 1)[0] if ":" in key else ""


def _ffprobe_tags(probe: Mapping[str, Any] | None) -> dict[str, Any]:
    """ffprobe's container and stream tags as "ffprobe:format.<tag>" / "ffprobe:stream<n>.<tag>"."""
    if not probe:
        return {}
    out: dict[str, Any] = {}
    fmt = probe.get("format")
    if isinstance(fmt, dict):
        for k, v in (fmt.get("tags") or {}).items():  # pyright: ignore[reportUnknownMemberType, reportUnknownVariableType]
            out[f"ffprobe:format.{k}"] = v
    for stream in probe.get("streams") or []:
        if isinstance(stream, dict):
            for k, v in (stream.get("tags") or {}).items():  # pyright: ignore[reportUnknownMemberType, reportUnknownVariableType]
                out[f"ffprobe:stream{stream.get('index', '')}.{k}"] = v
    return out


def _first(tags: Mapping[str, Any], names: Iterable[str]) -> tuple[str, Any] | None:
    for name in names:
        for key, value in tags.items():
            if (_name(key) == name or key.endswith(f".{name}")) and value not in (None, "", 0):
                return key, value
    return None


def _text(value: Any) -> str | None:
    if isinstance(value, list):
        value = ", ".join(str(v) for v in value)  # pyright: ignore[reportUnknownVariableType, reportUnknownArgumentType]
    text = str(value).strip() if value is not None else ""
    return text or None


def highlights(exif: Mapping[str, Any], probe: Mapping[str, Any] | None = None) -> Highlights:
    tags = {**exif, **_ffprobe_tags(probe)}
    warnings = [f"ExifTool: {_text(v)}" for k, v in exif.items() if _name(k) in ("Warning", "Error")]
    return Highlights(
        gps=_gps(tags, warnings),
        device=_device(tags),
        software=_software(tags),
        **_timestamps(tags),
        warnings=warnings + _stripped(tags),
    )


def _gps(tags: Mapping[str, Any], warnings: list[str]) -> Gps | None:
    found: Gps | None = None
    lat, lon = tags.get("Composite:GPSLatitude"), tags.get("Composite:GPSLongitude")
    if isinstance(lat, int | float) and isinstance(lon, int | float):
        alt = tags.get("Composite:GPSAltitude")
        found = Gps(
            latitude=float(lat),
            longitude=float(lon),
            altitude_m=float(alt) if isinstance(alt, int | float) else None,
            source="Composite:GPSLatitude",
        )
    else:
        for key, value in tags.items():
            located = key.startswith("ffprobe:") and key.split(".", 1)[-1] in LOCATION
            if located and (parsed := parse_iso6709(str(value))):
                found = Gps(latitude=parsed[0], longitude=parsed[1], altitude_m=parsed[2], source=key)
                break
    if found is not None and found.latitude == 0 and found.longitude == 0:
        warnings.append("GPS is 0, 0: usually a device without a fix, so it is ignored")
        return None
    if found is not None and (abs(found.latitude) > 90 or abs(found.longitude) > 180):
        warnings.append(f"GPS out of range ({found.latitude}, {found.longitude}), ignored")
        return None
    return found


def _device(tags: Mapping[str, Any]) -> Device | None:
    def pick(names: tuple[str, ...]) -> str | None:
        hit = _first(tags, names)
        return _text(hit[1]) if hit else None

    device = Device(make=pick(MAKE), model=pick(MODEL), lens=pick(LENS), serial=pick(SERIAL))
    return device if any(device.model_dump().values()) else None


def _software(tags: Mapping[str, Any]) -> list[str]:
    seen: list[str] = []
    for key, value in tags.items():
        name = key.split(".", 1)[-1] if key.startswith("ffprobe:") else _name(key)
        if name in SOFTWARE:
            values: list[Any] = value if isinstance(value, list) else [value]  # pyright: ignore[reportUnknownVariableType]
            for v in values:
                text = _text(v)
                if text and text not in seen:
                    seen.append(text)
    return seen


def _timestamps(tags: Mapping[str, Any]) -> dict[str, Any]:
    stamps: list[Timestamp] = []
    for key, value in tags.items():
        name = key.split(".", 1)[-1] if key.startswith("ffprobe:") else _name(key)
        role: Role | None = (
            "created"
            if name in CREATED
            else "modified"
            if name in MODIFIED
            else "gps"
            if name in GPS_TIME
            else None
        )
        if role is None or not isinstance(value, str):
            continue
        group = _group(key)
        offset_tag = EXIF_OFFSETS.get(name)
        offset = tags.get(f"ExifIFD:{offset_tag}") if offset_tag and group in ("IFD0", "ExifIFD") else None
        parsed = parse_datetime(value, offset if isinstance(offset, str) else None)
        if parsed is None:
            continue  # "0000:00:00 00:00:00" and the like: no date was set
        iso, has_zone = parsed
        zone: Zone = "explicit" if has_zone else "unknown"
        if not has_zone and name in QUICKTIME_UTC and (group == "QuickTime" or group.startswith("Track")):
            iso, zone = iso + "+00:00", "assumed_utc"
        stamps.append(Timestamp(tag=key, role=role, raw=value, iso=iso, zone=zone))
    return {
        "timestamps": stamps,
        "created": _best(stamps, "created", CREATED),
        "modified": _best(stamps, "modified", MODIFIED),
    }


def _best(stamps: list[Timestamp], role: Role, order: tuple[str, ...]) -> Timestamp | None:
    def rank(t: Timestamp) -> int:
        name = t.tag.split(".", 1)[-1] if t.tag.startswith("ffprobe:") else _name(t.tag)
        return order.index(name)

    candidates = [t for t in stamps if t.role == role]
    return min(candidates, key=rank) if candidates else None


def _stripped(tags: Mapping[str, Any]) -> list[str]:
    if any(_name(k) in CAPTURE_HINTS for k in tags) or any(k.startswith("ffprobe:format.com.") for k in tags):
        return []
    return [STRIPPED]
