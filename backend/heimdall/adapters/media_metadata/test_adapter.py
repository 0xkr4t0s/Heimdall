"""media_metadata tests (08 §3 Media): MV-007 on a JPEG with GPS and a phone-style video with a
creation time, through real ExifTool and ffprobe (CI installs both), plus the pure parts on the
tools' recorded JSON.

Fixtures (made 2026-10-10 with ImageMagick, ExifTool 12.76 and ffmpeg 6.1):
- 2026-10-10_gps.jpg: a gradient; ExifTool wrote Canon make/model/lens/serial, Lightroom as
  software, DateTimeOriginal 2026:10:03 14:05:06 with OffsetTimeOriginal +02:00, and GPS
  48.858370 N 2.294481 E, 35.2 m, 2026:10:03 12:05:06 UTC.
- 2026-10-10_phone_style.mov: 2 s testsrc2 + sine, with the QuickTime keys an iPhone writes:
    ffmpeg -f lavfi -i testsrc2=size=160x120:rate=10:duration=2 -f lavfi -i sine=duration=2 \\
      -c:v libx264 -pix_fmt yuv420p -c:a aac -shortest -fflags +bitexact -flags:v +bitexact \\
      -flags:a +bitexact -movflags use_metadata_tags \\
      -metadata creation_time=2026-10-03T12:05:06.000000Z \\
      -metadata com.apple.quicktime.location.ISO6709=+48.8584+002.2945+035.000/ \\
      -metadata com.apple.quicktime.make=Apple -metadata "com.apple.quicktime.model=iPhone 15 Pro" \\
      -metadata com.apple.quicktime.software=17.0.3 \\
      -metadata com.apple.quicktime.creationdate=2026-10-03T14:05:06+0200 2026-10-10_phone_style.mov
- 2026-10-10_no_metadata.png: a stripped gradient (ImageMagick -strip).
- *.exiftool.json / *.ffprobe.json: the tools' output on those files, with the adapter's arguments.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from heimdall.adapters.media_metadata import ADAPTER
from heimdall.adapters.media_metadata.adapter import MediaMetadata, MetadataInput
from heimdall.adapters.media_metadata.parse import (
    clean_exiftool,
    clean_ffprobe,
    highlights,
    parse_datetime,
    parse_iso6709,
)
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import InvalidInput

FIXTURES = Path(__file__).parent / "fixtures"
JPEG = FIXTURES / "2026-10-10_gps.jpg"
MOV = FIXTURES / "2026-10-10_phone_style.mov"
PNG = FIXTURES / "2026-10-10_no_metadata.png"


def load(name: str) -> Any:
    return json.loads((FIXTURES / name).read_text())


# ---- pure parts ----


def test_mv007_jpeg_gps_device_software_and_dates_from_exiftool_json() -> None:
    tags = clean_exiftool(load("2026-10-10_gps.exiftool.json"))
    assert "SourceFile" not in tags
    found = highlights(tags)
    assert found.gps is not None
    assert (round(found.gps.latitude, 5), round(found.gps.longitude, 5)) == (48.85837, 2.29448)
    assert found.gps.altitude_m == 35.2
    assert found.device is not None
    assert (found.device.make, found.device.model) == ("Canon", "Canon EOS 5D Mark IV")
    assert found.device.lens == "EF24-70mm f/2.8L II USM" and found.device.serial == "012345678901"
    assert found.software == ["Adobe Photoshop Lightroom Classic 13.0 (Windows)"]
    # The capture time keeps its zone (OffsetTimeOriginal); ModifyDate has none in the file.
    assert found.created is not None and found.created.iso == "2026-10-03T14:05:06.250000+02:00"
    assert found.created.zone == "explicit"
    assert found.modified is not None and (found.modified.iso, found.modified.zone) == (
        "2026-10-04T09:00:00",
        "unknown",
    )
    by_tag = {t.tag: t for t in found.timestamps}
    assert by_tag["ExifIFD:DateTimeOriginal"].iso == "2026-10-03T14:05:06+02:00"
    assert by_tag["Composite:GPSDateTime"].role == "gps"
    assert by_tag["Composite:GPSDateTime"].iso == "2026-10-03T12:05:06+00:00"
    assert found.warnings == []


def test_mv007_video_creation_time_location_and_device_from_exiftool_and_ffprobe() -> None:
    tags = clean_exiftool(load("2026-10-10_phone_style.exiftool.json"))
    probe = clean_ffprobe(load("2026-10-10_phone_style.ffprobe.json"))
    assert "filename" not in probe["format"]
    found = highlights(tags, probe)
    assert found.gps is not None and (found.gps.latitude, found.gps.longitude) == (48.8584, 2.2945)
    assert found.device is not None and (found.device.make, found.device.model) == ("Apple", "iPhone 15 Pro")
    assert "17.0.3" in found.software
    assert found.created is not None
    assert (found.created.tag, found.created.iso) == ("Keys:CreationDate", "2026-10-03T14:05:06+02:00")
    by_tag = {t.tag: t for t in found.timestamps}
    # ffprobe's creation_time is parsed, and QuickTime header dates are UTC by the format's spec.
    assert by_tag["ffprobe:format.creation_time"].iso == "2026-10-03T12:05:06+00:00"
    assert by_tag["QuickTime:CreateDate"].zone == "assumed_utc"
    assert by_tag["QuickTime:CreateDate"].iso == "2026-10-03T12:05:06+00:00"


def test_mv007_location_from_ffprobe_alone() -> None:
    probe = clean_ffprobe(load("2026-10-10_phone_style.ffprobe.json"))
    found = highlights({}, probe)
    assert found.gps is not None
    assert found.gps.source == "ffprobe:format.com.apple.quicktime.location.ISO6709"
    assert (found.gps.latitude, found.gps.longitude, found.gps.altitude_m) == (48.8584, 2.2945, 35.0)
    assert found.device is not None and found.device.model == "iPhone 15 Pro"


def test_stripped_file_and_null_island_are_flagged() -> None:
    found = highlights({"File:FileType": "PNG", "Composite:ImageSize": "320 240"})
    assert found.gps is None and found.device is None and found.created is None
    assert any("stripped" in w for w in found.warnings)
    zero = highlights({"Composite:GPSLatitude": 0, "Composite:GPSLongitude": 0, "IFD0:Make": "X"})
    assert zero.gps is None and any("0, 0" in w for w in zero.warnings)
    assert highlights({"ExifTool:Warning": "Truncated file"}).warnings[0] == "ExifTool: Truncated file"


@pytest.mark.parametrize(
    ("raw", "offset", "expected"),
    [
        ("2026:10:03 14:05:06", None, ("2026-10-03T14:05:06", False)),
        ("2026:10:03 14:05:06", "+02:00", ("2026-10-03T14:05:06+02:00", True)),
        ("2026:10:03 14:05:06.25-05:30", None, ("2026-10-03T14:05:06.250000-05:30", True)),
        ("2026-10-03T12:05:06.000000Z", None, ("2026-10-03T12:05:06+00:00", True)),
        ("2026-10-03T14:05:06+0200", None, ("2026-10-03T14:05:06+02:00", True)),
        ("2026:10:03", None, ("2026-10-03", False)),
        ("0000:00:00 00:00:00", None, None),
        ("2026:13:40 99:00:00", None, None),
        ("yesterday", None, None),
    ],
)
def test_datetime_parsing(raw: str, offset: str | None, expected: tuple[str, bool] | None) -> None:
    assert parse_datetime(raw, offset) == expected


def test_iso6709_forms() -> None:
    assert parse_iso6709("+48.8584+002.2945+035.000/") == (48.8584, 2.2945, 35.0)
    assert parse_iso6709("-33.8688+151.2093/") == (-33.8688, 151.2093, None)
    lat, lon, _ = parse_iso6709("+4851.504+00217.670/") or (0, 0, None)  # DDMM.mmm
    assert (round(lat, 4), round(lon, 4)) == (48.8584, 2.2945)
    assert parse_iso6709("+95.0+000.0/") is None
    assert parse_iso6709("nonsense") is None


# ---- the adapter with real ExifTool and ffprobe ----


def context(tmp_path: Path, path: Path, mime: str) -> tuple[FakeContext, str]:
    ctx = FakeContext(ADAPTER, scratch=tmp_path / "scratch")
    item = ctx.add_evidence(path, mime=mime)
    return ctx, item.ref.sha256


async def test_mv007_image_end_to_end_with_exiftool_output_as_derived_evidence(tmp_path: Path) -> None:
    ctx, sha = context(tmp_path, JPEG, "image/jpeg")
    summary = await ADAPTER.run(ctx, MetadataInput(media_sha256=sha))
    assert summary.results == 1 and summary.evidence == 1
    assert summary.tool_version and summary.tool_version.startswith("ExifTool ")
    assert "GPS" in summary.message
    result = ctx.results[0]
    assert isinstance(result, MediaMetadata) and result.kind == "image"
    assert result.gps is not None and round(result.gps.latitude, 4) == 48.8584
    assert (result.width, result.height) == (320, 240)
    assert result.tags["IFD0:Model"] == "Canon EOS 5D Mark IV"
    assert not any(k.startswith("System:") for k in result.tags)  # host paths and file dates stay out
    # EVD-008: the tool output is derived evidence of the image, with the tool and its arguments.
    capture = ctx.captures[0]
    assert capture["derived_from"] == sha and capture["mime"] == "application/json"
    assert capture["transform"]["tool"] == "exiftool" and "-n" in capture["transform"]["args"]
    stored = json.loads(ctx.blobs[result.evidence["exiftool"]])
    assert stored == result.tags and str(JPEG) not in ctx.blobs[result.evidence["exiftool"]].decode()


async def test_mv007_video_end_to_end_with_ffprobe(tmp_path: Path) -> None:
    ctx, sha = context(tmp_path, MOV, "video/quicktime")
    summary = await ADAPTER.run(ctx, MetadataInput(media_sha256=sha))
    assert summary.evidence == 2 and summary.tool_version and "ffprobe" in summary.tool_version
    result = ctx.results[0]
    assert isinstance(result, MediaMetadata) and result.kind == "video"
    assert result.created is not None and result.created.iso == "2026-10-03T14:05:06+02:00"
    assert result.duration_s is not None and 1.9 < result.duration_s < 2.2
    assert (result.width, result.height) == (160, 120) and result.codecs == ["h264", "aac"]
    assert result.ffprobe is not None and "filename" not in result.ffprobe["format"]
    assert {c["transform"]["tool"] for c in ctx.captures} == {"exiftool", "ffprobe"}


async def test_stripped_image_still_lists_its_tags(tmp_path: Path) -> None:
    ctx, sha = context(tmp_path, PNG, "image/png")
    await ADAPTER.run(ctx, MetadataInput(media_sha256=sha))
    result = ctx.results[0]
    assert isinstance(result, MediaMetadata)
    assert result.gps is None and result.created is None and result.tags["File:FileType"] == "PNG"
    assert any("stripped" in w for w in result.warnings)


async def test_rejects_what_is_not_media_of_the_case(tmp_path: Path) -> None:
    ctx, _ = context(tmp_path, JPEG, "image/jpeg")
    with pytest.raises(InvalidInput, match="no evidence"):
        await ADAPTER.run(ctx, MetadataInput(media_sha256="0" * 64))
    note = tmp_path / "note.txt"
    note.write_text("not media")
    item = ctx.add_evidence(note, mime="text/plain")
    with pytest.raises(InvalidInput, match="not an image or video"):
        await ADAPTER.run(ctx, MetadataInput(media_sha256=item.ref.sha256))


async def test_core005_cancelled_run_stops_cleanly(tmp_path: Path) -> None:
    ctx, sha = context(tmp_path, MOV, "video/quicktime")
    ctx.cancelled.set()
    summary = await ADAPTER.run(ctx, MetadataInput(media_sha256=sha))
    assert summary.message == "cancelled" and ctx.captures == [] and ctx.results == []


# ---- canary (08 §5): the installed ExifTool and ffprobe; run with the live canaries ----


@pytest.mark.live
async def test_canary(tmp_path: Path) -> None:
    """No external source: this checks the installed tools still read GPS from a photo and a phone
    video, e.g. after a tool upgrade (06 §9)."""
    for path, mime in ((JPEG, "image/jpeg"), (MOV, "video/quicktime")):
        ctx, sha = context(tmp_path / path.stem, path, mime)
        summary = await ADAPTER.run(ctx, MetadataInput(media_sha256=sha))
        (result,) = ctx.results
        assert isinstance(result, MediaMetadata) and result.gps is not None, (path.name, summary.message)
        assert round(result.gps.latitude, 2) == 48.86
