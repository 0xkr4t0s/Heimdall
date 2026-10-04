"""Pure parts of media_metadata: tool arguments, reading ExifTool/ffprobe JSON, and the summary
that MV-007 highlights (GPS, device, software, created/modified timestamps)."""

from __future__ import annotations

import json
import re
from collections.abc import Iterable
from datetime import datetime
from typing import Any, Literal

from pydantic import BaseModel

# The file-system and ExifTool-version groups describe our blob store, not the file.
DROPPED_GROUPS = ("System", "ExifTool")


def exiftool_argv(exiftool: str, path: str, *, embedded: bool) -> list[str]:
    """JSON with every tag (duplicates and unknown ones too), each keyed by its specific group.
    `-c %+.6f` prints coordinates as signed decimal degrees; `-ee` reads embedded streams such as a
    drone's or dashcam's GPS track, whose documents get a `DocN:` prefix (`-G3:1`)."""
    argv = [exiftool, "-j", "-G3:1", "-a", "-u", "-c", "%+.6f", "-api", "LargeFileSupport=1"]
    if embedded:
        argv.append("-ee")
    return [*argv, "--", path]


def ffprobe_argv(ffprobe: str, path: str) -> list[str]:
    return [
        ffprobe, "-v", "error", "-protocol_whitelist", "file,pipe", "-print_format", "json",
        "-show_format", "-show_streams", "-show_chapters", path,
    ]  # fmt: skip


def _keep_duplicates(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for key, value in pairs:
        name, n = key, 1
        while name in out:
            n += 1
            name = f"{key} ({n})"
        out[name] = value
    return out


def parse_exiftool(text: str) -> dict[str, Any]:
    """ExifTool's tags for one file, minus SourceFile and the System/ExifTool groups. Repeated keys
    (possible in embedded documents) are kept as `Key (2)`, `Key (3)`, ..."""
    docs = json.loads(text, object_pairs_hook=_keep_duplicates)
    if not isinstance(docs, list) or not docs or not isinstance(docs[0], dict):
        raise ValueError("unexpected ExifTool output")
    tags: dict[str, Any] = docs[0]
    return {k: v for k, v in tags.items() if k != "SourceFile" and k.split(":", 1)[0] not in DROPPED_GROUPS}


def parse_ffprobe(text: str) -> dict[str, Any]:
    info = json.loads(text)
    if not isinstance(info, dict):
        raise ValueError("unexpected ffprobe output")
    info = dict(info)
    fmt = dict(info.get("format") or {})
    fmt.pop("filename", None)  # our blob path
    info["format"] = fmt
    return info


# ---- summary ----


class Field(BaseModel):
    tag: str  # e.g. "IFD0:Make", or "ffprobe:format.tags.encoder"
    value: str


class Gps(BaseModel):
    latitude: float
    longitude: float
    altitude_m: float | None = None
    tag: str


class Stamp(BaseModel):
    kind: Literal["created", "modified"]
    tag: str
    value: str  # as the file has it
    iso: str | None  # parsed; carries an offset only when the file gives one (or QuickTime's UTC)
    assumed_utc: bool = False


class Summary(BaseModel):
    gps: Gps | None
    gps_tags: list[Field]  # every coordinate-like tag, to spot conflicting positions
    device: list[Field]
    software: list[Field]
    timestamps: list[Stamp]
    media: dict[str, Any]  # type, dimensions, duration, codecs


DEVICE_TAGS = (
    "Make", "Model", "LensMake", "LensModel", "LensID", "SerialNumber", "InternalSerialNumber",
    "BodySerialNumber", "LensSerialNumber", "CameraSerialNumber", "OwnerName", "Artist", "Copyright",
    "Author", "Creator", "HostComputer", "AndroidModel", "AndroidMake", "DeviceManufacturer",
    "DeviceModelName", "UniqueCameraModel",
)  # fmt: skip
SOFTWARE_TAGS = (
    "Software", "CreatorTool", "HistorySoftwareAgent", "ProcessingSoftware", "Encoder", "EncodingTool",
    "WriterName", "ReaderName", "CompressorName", "ApplicationRecordVersion", "AndroidVersion",
    "Producer", "XMPToolkit",
)  # fmt: skip
CREATED_TAGS = (
    "DateTimeOriginal", "SubSecDateTimeOriginal", "CreateDate", "SubSecCreateDate", "DateCreated",
    "DigitalCreationDateTime", "DateTimeCreated", "CreationDate", "CreationTime", "MediaCreateDate",
    "TrackCreateDate", "GPSDateTime", "ContentCreateDate",
)  # fmt: skip
MEDIA_TAGS = {
    ("File", "FileType"), ("File", "MIMEType"), ("Composite", "ImageSize"), ("Composite", "Megapixels"),
    ("Composite", "Duration"), ("Composite", "Rotation"),
}  # fmt: skip
STREAM_KEYS = ("codec_type", "codec_name", "width", "height", "r_frame_rate", "sample_rate", "channels")
MODIFIED_TAGS = ("ModifyDate", "SubSecModifyDate", "MetadataDate", "MediaModifyDate", "TrackModifyDate")
GPS_POSITION_TAGS = ("GPSPosition", "GPSCoordinates", "Location", "LocationInformation", "GPSLatitude",
                     "GPSLongitude")  # fmt: skip

# QuickTime stores its own dates in UTC (ExifTool prints them as stored).
_QUICKTIME_GROUPS = re.compile(r"^(?:Doc\d+:)?(?:QuickTime|Track\d+)$")
_EXIF_DATE = re.compile(
    r"^(\d{4})[:-](\d{2})[:-](\d{2})[ T](\d{2}):(\d{2}):(\d{2})(\.\d+)?\s*(Z|[+-]\d{2}:?\d{2})?$"
)
_ISO6709 = re.compile(r"^([+-]\d+(?:\.\d+)?)([+-]\d+(?:\.\d+)?)([+-]\d+(?:\.\d+)?)?(?:CRS[^/]*)?/?$")


def _name(key: str) -> tuple[str, str]:
    group, _, name = key.rpartition(":")
    return group, name.split(" (", 1)[0]


def _text(value: Any) -> str:
    if isinstance(value, list):
        return ", ".join(_text(v) for v in value)  # pyright: ignore[reportUnknownVariableType]
    return str(value)


def parse_stamp(value: str, *, utc: bool = False) -> tuple[str | None, bool]:
    """ExifTool or ISO date → ISO 8601. Zero dates ("0000:00:00 00:00:00") give None."""
    m = _EXIF_DATE.match(value.strip())
    if not m:
        return None, False
    y, mo, d, h, mi, s, frac, tz = m.groups()
    try:
        datetime(int(y), int(mo), int(d), int(h), int(mi), int(s))
    except ValueError:
        return None, False
    iso = f"{y}-{mo}-{d}T{h}:{mi}:{s}{frac or ''}"
    if tz:
        return iso + ("+00:00" if tz == "Z" else tz if ":" in tz else f"{tz[:3]}:{tz[3:]}"), False
    if utc:
        return iso + "+00:00", True
    return iso, False


def parse_iso6709(value: str) -> tuple[float, float, float | None] | None:
    """ "+50.4501+030.5234+179.000/" → (lat, lon, alt)."""
    m = _ISO6709.match(value.strip())
    if not m:
        return None
    lat, lon = float(m.group(1)), float(m.group(2))
    if not (-90 <= lat <= 90 and -180 <= lon <= 180):
        return None
    return lat, lon, float(m.group(3)) if m.group(3) else None


def _float(value: Any) -> float | None:
    m = re.match(r"^\s*([+-]?\d+(?:\.\d+)?)", str(value))
    return float(m.group(1)) if m else None


def _gps(tags: dict[str, Any], ffprobe: dict[str, Any] | None) -> Gps | None:
    def first(names: Iterable[str], groups: tuple[str, ...]) -> tuple[str, Any] | None:
        for key, value in tags.items():
            group, name = _name(key)
            if name in names and group in groups:
                return key, value
        return None

    lat = first(("GPSLatitude",), ("Composite",))
    lon = first(("GPSLongitude",), ("Composite",))
    if lat and lon:
        la, lo = _float(lat[1]), _float(lon[1])
        if la is not None and lo is not None and (la, lo) != (0.0, 0.0):
            alt = first(("GPSAltitude",), ("Composite",))
            altitude = _float(alt[1]) if alt else None
            if altitude is not None and alt and "Below" in str(alt[1]):
                altitude = -altitude
            return Gps(latitude=la, longitude=lo, altitude_m=altitude, tag=lat[0])
    for key, value in tags.items():
        if _name(key)[1] in ("Location", "GPSCoordinates") and isinstance(value, str):
            parsed = parse_iso6709(value)
            if parsed:
                return Gps(latitude=parsed[0], longitude=parsed[1], altitude_m=parsed[2], tag=key)
    if ffprobe:
        for key, value in (ffprobe.get("format", {}).get("tags") or {}).items():
            if key.startswith("location") or key.endswith("location.ISO6709"):
                parsed = parse_iso6709(str(value))
                if parsed:
                    return Gps(
                        latitude=parsed[0], longitude=parsed[1], altitude_m=parsed[2],
                        tag=f"ffprobe:format.tags.{key}",
                    )  # fmt: skip
    return None


def _ffprobe_fields(ffprobe: dict[str, Any]) -> list[tuple[str, str, str]]:
    """(path, tag name, value) for every container and stream tag."""
    out = [(f"format.tags.{k}", k, str(v)) for k, v in (ffprobe.get("format", {}).get("tags") or {}).items()]
    for i, stream in enumerate(ffprobe.get("streams") or []):
        out += [(f"streams.{i}.tags.{k}", k, str(v)) for k, v in (stream.get("tags") or {}).items()]
    return out


def summarise(tags: dict[str, Any], ffprobe: dict[str, Any] | None = None) -> Summary:
    device: list[Field] = []
    software: list[Field] = []
    stamps: list[Stamp] = []
    gps_tags: list[Field] = []
    for key, value in tags.items():
        group, name = _name(key)
        text = _text(value)
        if not text.strip() or text.startswith("(Binary data"):
            continue
        if name in DEVICE_TAGS:
            device.append(Field(tag=key, value=text))
        elif name in SOFTWARE_TAGS:
            software.append(Field(tag=key, value=text))
        elif name in CREATED_TAGS or name in MODIFIED_TAGS:
            iso, assumed = parse_stamp(text, utc=bool(_QUICKTIME_GROUPS.match(group)))
            if iso is None and text.startswith("0000"):
                continue  # an unset date
            kind: Literal["created", "modified"] = "created" if name in CREATED_TAGS else "modified"
            stamps.append(Stamp(kind=kind, tag=key, value=text, iso=iso, assumed_utc=assumed))
        if name in GPS_POSITION_TAGS:
            gps_tags.append(Field(tag=key, value=text))

    media: dict[str, Any] = {}
    for key, value in tags.items():
        group, name = _name(key)
        if (group, name) in MEDIA_TAGS:
            media[name] = value
    if ffprobe:
        for tag, name, text in _ffprobe_fields(ffprobe):
            full = f"ffprobe:{tag}"
            if name in ("creation_time",):
                iso, _ = parse_stamp(text)
                stamps.append(Stamp(kind="created", tag=full, value=text, iso=iso))
            elif name in ("encoder", "com.apple.quicktime.software", "com.android.version"):
                software.append(Field(tag=full, value=text))
            elif name in ("com.apple.quicktime.make", "com.apple.quicktime.model", "com.android.manufacturer",
                          "com.android.model"):  # fmt: skip
                device.append(Field(tag=full, value=text))
            elif name.startswith("location") or name.endswith("location.ISO6709"):
                gps_tags.append(Field(tag=full, value=text))
        fmt = ffprobe.get("format", {})
        if fmt.get("duration"):
            media["duration_s"] = float(fmt["duration"])
        if fmt.get("format_name"):
            media["container"] = fmt["format_name"]
        media["streams"] = [{k: s[k] for k in STREAM_KEYS if k in s} for s in ffprobe.get("streams") or []]
    return Summary(
        gps=_gps(tags, ffprobe),
        gps_tags=gps_tags,
        device=device,
        software=software,
        timestamps=sorted(stamps, key=lambda s: (s.kind, s.iso or "~", s.tag)),
        media=media,
    )


def document(sha256: str, tags: dict[str, Any], ffprobe: dict[str, Any] | None, summary: Summary) -> bytes:
    """The derived evidence item: the summary plus both tools' output, byte-identical for the same
    input and tool versions, so a re-run stores nothing new (EVD-001)."""
    doc = {
        "evidence_sha256": sha256,
        "summary": summary.model_dump(mode="json"),
        "exiftool": tags,
        "ffprobe": ffprobe,
    }
    return json.dumps(doc, ensure_ascii=False, indent=1).encode()
