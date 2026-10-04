"""media_metadata tests (08 §3 Media, MV-007): a JPEG with GPS, device and software tags, and a
phone-style MP4 with creation_time and an ISO 6709 location, read by real ExifTool and ffprobe (CI
installs them), plus the pure parts on their recorded output.

The fixtures (`*_exiftool.json` and `*_ffprobe.json` are the tools' output for them):
    # 320x240 JPEG from Pillow, then
    exiftool -Make=Canon -Model="Canon EOS R6" -LensModel="RF24-105mm F4 L IS USM" \\
      -SerialNumber=012345678901 -Software="Adobe Photoshop 25.0 (Macintosh)" \\
      -DateTimeOriginal="2026:09:28 14:03:11" -OffsetTimeOriginal="+03:00" \\
      -CreateDate="2026:09:28 14:03:11" -ModifyDate="2026:09:30 09:12:45" \\
      -GPSLatitude=50.4501 -GPSLatitudeRef=N -GPSLongitude=30.5234 -GPSLongitudeRef=E \\
      -GPSAltitude=179 -GPSAltitudeRef=0 -XMP:CreatorTool="Adobe Photoshop 25.0 (Macintosh)" \\
      2026-10-05_canon_gps.jpg
    ffmpeg -f lavfi -i testsrc2=size=160x120:rate=10:duration=2 -c:v libx264 -crf 30 -pix_fmt yuv420p \\
      -metadata creation_time=2026-09-28T11:03:11.000000Z -metadata location="+50.4501+030.5234+179.000/" \\
      -metadata com.apple.quicktime.make=Apple -metadata "com.apple.quicktime.model=iPhone 15 Pro" \\
      -metadata com.apple.quicktime.software=18.6 -movflags use_metadata_tags 2026-10-05_phone_clip.mp4
"""

from __future__ import annotations

import hashlib
import json
from pathlib import Path

import pytest

from heimdall.adapters.media_metadata import ADAPTER
from heimdall.adapters.media_metadata.adapter import MetadataInput, MetadataSummary
from heimdall.adapters.media_metadata.parse import (
    exiftool_argv,
    parse_exiftool,
    parse_ffprobe,
    parse_iso6709,
    parse_stamp,
    summarise,
)
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import InvalidInput

FIXTURES = Path(__file__).parent / "fixtures"
PHOTO = FIXTURES / "2026-10-05_canon_gps.jpg"
CLIP = FIXTURES / "2026-10-05_phone_clip.mp4"


def sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def fixture(name: str) -> str:
    return (FIXTURES / name).read_text()


# ---- pure parts ----


def test_exiftool_reads_every_tag_as_json_and_never_treats_the_path_as_an_option() -> None:
    argv = exiftool_argv("exiftool", "/evidence/sha256/ab/abcd", embedded=True)
    assert argv[:2] == ["exiftool", "-j"] and {"-a", "-u", "-ee", "-G3:1"} <= set(argv)
    assert argv[-2:] == ["--", "/evidence/sha256/ab/abcd"]
    assert "-ee" not in exiftool_argv("exiftool", "f", embedded=False)


def test_our_file_system_details_are_dropped() -> None:
    tags = parse_exiftool(fixture("2026-10-05_canon_gps_exiftool.json"))
    assert "SourceFile" not in tags
    assert not [k for k in tags if k.startswith(("System:", "ExifTool:"))]
    assert tags["IFD0:Make"] == "Canon" and tags["File:MIMEType"] == "image/jpeg"
    probe = parse_ffprobe(fixture("2026-10-05_phone_clip_ffprobe.json"))
    assert "filename" not in probe["format"] and probe["format"]["duration"] == "2.000000"


def test_repeated_keys_are_kept() -> None:
    tags = parse_exiftool('[{"SourceFile": "x", "Doc1:GPSLatitude": 1, "Doc1:GPSLatitude": 2}]')
    assert tags == {"Doc1:GPSLatitude": 1, "Doc1:GPSLatitude (2)": 2}


def test_mv007_photo_gps_device_software_and_timestamps() -> None:
    s = summarise(parse_exiftool(fixture("2026-10-05_canon_gps_exiftool.json")))
    assert s.gps is not None
    assert (s.gps.latitude, s.gps.longitude, s.gps.altitude_m) == (50.4501, 30.5234, 179.0)
    assert s.gps.tag == "Composite:GPSLatitude"
    device = {f.tag: f.value for f in s.device}
    assert device["IFD0:Make"] == "Canon" and device["IFD0:Model"] == "Canon EOS R6"
    assert device["ExifIFD:SerialNumber"] == "012345678901" and "ExifIFD:LensModel" in device
    assert {f.tag for f in s.software} >= {"IFD0:Software", "XMP-xmp:CreatorTool"}
    stamps = {t.tag: t for t in s.timestamps}
    assert stamps["Composite:SubSecDateTimeOriginal"].iso == "2026-09-28T14:03:11+03:00"
    assert stamps["ExifIFD:DateTimeOriginal"].iso == "2026-09-28T14:03:11"  # no offset in the tag itself
    assert stamps["IFD0:ModifyDate"].kind == "modified"
    assert not stamps["IFD0:ModifyDate"].assumed_utc
    assert s.media["MIMEType"] == "image/jpeg" and s.media["ImageSize"] == "320x240"


def test_mv007_video_creation_time_location_and_device() -> None:
    tags = parse_exiftool(fixture("2026-10-05_phone_clip_exiftool.json"))
    probe = parse_ffprobe(fixture("2026-10-05_phone_clip_ffprobe.json"))
    s = summarise(tags, probe)
    assert s.gps is not None and round(s.gps.latitude, 3) == 50.450 and round(s.gps.longitude, 3) == 30.523
    stamps = {t.tag: t for t in s.timestamps}
    qt = stamps["QuickTime:CreateDate"]
    assert qt.iso == "2026-09-28T11:03:11+00:00" and qt.assumed_utc  # QuickTime dates are UTC
    assert stamps["ffprobe:format.tags.creation_time"].iso == "2026-09-28T11:03:11.000000+00:00"
    assert stamps["Keys:CreationTime"].iso == "2026-09-28T11:03:11.000000+00:00"
    device = {f.tag: f.value for f in s.device}
    assert (
        device["Keys:Make"] == "Apple"
        and device["ffprobe:format.tags.com.apple.quicktime.model"] == "iPhone 15 Pro"
    )
    assert {f.tag for f in s.software} >= {"Keys:Software", "ffprobe:format.tags.encoder"}
    assert any(f.tag == "Keys:Location" for f in s.gps_tags)
    assert s.media["duration_s"] == 2.0 and s.media["streams"][0]["codec_name"] == "h264"


def test_timestamps_and_iso6709() -> None:
    assert parse_stamp("2026:09:28 14:03:11+0300") == ("2026-09-28T14:03:11+03:00", False)
    assert parse_stamp("2026-09-28T11:03:11Z") == ("2026-09-28T11:03:11+00:00", False)
    assert parse_stamp("2026:09:28 11:03:11", utc=True) == ("2026-09-28T11:03:11+00:00", True)
    assert parse_stamp("0000:00:00 00:00:00") == (None, False)
    assert parse_stamp("yesterday") == (None, False)
    assert parse_iso6709("+50.4501+030.5234+179.000/") == (50.4501, 30.5234, 179.0)
    assert parse_iso6709("-33.8688+151.2093/") == (-33.8688, 151.2093, None)
    assert parse_iso6709("+95.0+030.0/") is None


def test_zero_dates_and_binary_values_are_not_highlighted() -> None:
    s = summarise({"QuickTime:CreateDate": "0000:00:00 00:00:00", "IFD0:Make": "(Binary data 4 bytes)"})
    assert s.timestamps == [] and s.device == [] and s.gps is None


# ---- the adapter with real ExifTool and ffprobe ----


def context(tmp_path: Path, path: Path, mime: str) -> FakeContext:
    ctx = FakeContext(ADAPTER, scratch=tmp_path / "scratch")
    ctx.add_evidence(path, mime=mime)
    return ctx


async def test_mv007_photo_metadata_is_captured_as_derived_evidence(tmp_path: Path) -> None:
    ctx = context(tmp_path, PHOTO, "image/jpeg")
    summary = await ADAPTER.run(ctx, MetadataInput(evidence_sha256=sha(PHOTO)))
    assert summary.results == 1 and summary.evidence == 1
    assert summary.tool_version and summary.tool_version.startswith("exiftool ")
    assert "GPS" in summary.message

    result = ctx.results[0]
    assert isinstance(result, MetadataSummary)
    assert result.gps is not None and result.gps.latitude == 50.4501
    (cap,) = ctx.captures
    assert cap["derived_from"] == sha(PHOTO) and cap["mime"] == "application/json"
    assert cap["transform"]["op"] == "metadata" and cap["transform"]["tool"] == "exiftool"
    assert result.metadata_sha256 == cap["sha256"]
    raw = ctx.blobs[cap["sha256"]]
    doc = json.loads(raw)
    assert doc["evidence_sha256"] == sha(PHOTO) and doc["ffprobe"] is None
    assert doc["exiftool"]["IFD0:Make"] == "Canon" and doc["summary"]["gps"]["latitude"] == 50.4501
    assert str(FIXTURES).encode() not in raw  # our storage path never ends up in evidence


async def test_mv007_video_adds_ffprobe_and_rerun_stores_the_same_bytes(tmp_path: Path) -> None:
    ctx = context(tmp_path, CLIP, "video/mp4")
    await ADAPTER.run(ctx, MetadataInput(evidence_sha256=sha(CLIP)))
    await ADAPTER.run(ctx, MetadataInput(evidence_sha256=sha(CLIP)))
    first, second = ctx.captures
    assert first["sha256"] == second["sha256"]  # deterministic, so EVD-001 de-duplicates it
    doc = json.loads(ctx.blobs[first["sha256"]])
    assert doc["ffprobe"]["format"]["tags"]["creation_time"] == "2026-09-28T11:03:11.000000Z"
    assert set(first["transform"]["tools"]) == {"exiftool", "ffprobe"}
    assert str(FIXTURES).encode() not in ctx.blobs[first["sha256"]]
    result = ctx.results[0]
    assert isinstance(result, MetadataSummary)
    assert any(t.tag == "ffprobe:format.tags.creation_time" for t in result.timestamps)


async def test_any_file_type_and_missing_evidence(tmp_path: Path) -> None:
    note = tmp_path / "note.txt"
    note.write_text("just text\n")
    ctx = context(tmp_path, note, "text/plain")
    summary = await ADAPTER.run(ctx, MetadataInput(evidence_sha256=sha(note)))
    assert summary.results == 1
    with pytest.raises(InvalidInput):
        await ADAPTER.run(ctx, MetadataInput(evidence_sha256="0" * 64))


async def test_healthcheck_reports_the_exiftool_version(tmp_path: Path) -> None:
    health = await ADAPTER.healthcheck(FakeContext(ADAPTER, scratch=tmp_path))
    assert health.ok and health.detail and health.detail.startswith("exiftool ")
