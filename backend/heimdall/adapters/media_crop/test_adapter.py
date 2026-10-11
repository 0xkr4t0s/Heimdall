"""media_crop tests (08 §3 Media, MV-001): a drawn box becomes derived PNG evidence."""

from __future__ import annotations

import io
from pathlib import Path

import pytest
from PIL import Image

from heimdall.adapters.media_crop import ADAPTER
from heimdall.adapters.media_crop.adapter import Crop, CropInput, crop_png
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import InvalidInput


def quadrants(path: Path, *, exif_rotate: bool = False) -> Path:
    """A 200x100 image: red left half, blue right half."""
    img = Image.new("RGB", (200, 100), "red")
    img.paste(Image.new("RGB", (100, 100), "blue"), (100, 0))
    if exif_rotate:
        exif = Image.Exif()
        exif[0x0112] = 6  # Orientation: shown rotated 90° clockwise, so 100x200 on screen
        img.save(path, format="JPEG", exif=exif, quality=95)
    else:
        img.save(path, format="PNG")
    return path


def box(sha: str, x: int, y: int, w: int, h: int) -> CropInput:
    return CropInput(image_sha256=sha, x=x, y=y, width=w, height=h)


async def test_mv001_crop_is_derived_png_evidence(tmp_path: Path) -> None:
    ctx = FakeContext(ADAPTER)
    src = ctx.add_evidence(quadrants(tmp_path / "frame.png"), mime="image/png")
    summary = await ADAPTER.run(ctx, box(src.ref.sha256, 100, 10, 60, 40))

    assert summary.evidence == 1 and summary.tool_version and summary.tool_version.startswith("pillow ")
    [capture] = ctx.captures
    assert capture["derived_from"] == src.ref.sha256
    assert capture["transform"]["op"] == "crop"
    assert capture["transform"]["box"] == {"x": 100, "y": 10, "width": 60, "height": 40}
    with Image.open(io.BytesIO(ctx.blobs[capture["sha256"]])) as out:
        assert out.format == "PNG" and out.size == (60, 40)
        assert out.convert("RGB").getpixel((30, 20)) == (0, 0, 255)  # from the blue half
    assert ctx.results == [
        Crop(sha256=capture["sha256"], source_sha256=src.ref.sha256, x=100, y=10, width=60, height=40)
    ]


def test_box_is_in_displayed_pixels_after_exif_orientation(tmp_path: Path) -> None:
    raw = quadrants(tmp_path / "rotated.jpg", exif_rotate=True).read_bytes()
    # Shown upright the image is 100x200: red on top, blue below.
    png = crop_png(raw, box("0" * 64, 0, 150, 100, 50), min_side=16, max_pixels=10**8)
    with Image.open(io.BytesIO(png)) as out:
        assert out.size == (100, 50)
        r, _, b = out.convert("RGB").getpixel((50, 25))  # pyright: ignore[reportGeneralTypeIssues]
        assert b > 200 and r < 60
    with pytest.raises(InvalidInput, match="doesn't fit"):
        crop_png(raw, box("0" * 64, 0, 0, 150, 50), min_side=16, max_pixels=10**8)


@pytest.mark.parametrize(
    ("x", "y", "w", "h", "match"),
    [(150, 0, 60, 40, "doesn't fit"), (0, 0, 10, 40, "smaller than 16 px")],
)
async def test_boxes_that_dont_fit_are_rejected(
    tmp_path: Path, x: int, y: int, w: int, h: int, match: str
) -> None:
    ctx = FakeContext(ADAPTER)
    src = ctx.add_evidence(quadrants(tmp_path / "frame.png"), mime="image/png")
    with pytest.raises(InvalidInput, match=match):
        await ADAPTER.run(ctx, box(src.ref.sha256, x, y, w, h))
    assert ctx.captures == []


async def test_only_images_of_the_case(tmp_path: Path) -> None:
    ctx = FakeContext(ADAPTER)
    with pytest.raises(InvalidInput, match="no evidence"):
        await ADAPTER.run(ctx, box("a" * 64, 0, 0, 20, 20))
    text = tmp_path / "note.txt"
    text.write_text("not an image")
    item = ctx.add_evidence(text, mime="text/plain")
    with pytest.raises(InvalidInput, match="not an image"):
        await ADAPTER.run(ctx, box(item.ref.sha256, 0, 0, 20, 20))


def test_oversized_images_are_refused_before_decoding(tmp_path: Path) -> None:
    raw = quadrants(tmp_path / "frame.png").read_bytes()
    with pytest.raises(InvalidInput, match="too big"):
        crop_png(raw, box("0" * 64, 0, 0, 20, 20), min_side=16, max_pixels=1000)


# ---- canary (08 §5): the installed Pillow; run with the live canaries ----


@pytest.mark.live
async def test_canary(tmp_path: Path) -> None:
    """No external source: a crop of a drawn frame still comes out as a PNG of the box."""
    ctx = FakeContext(ADAPTER)
    src = ctx.add_evidence(quadrants(tmp_path / "frame.png"), mime="image/png")
    summary = await ADAPTER.run(ctx, box(src.ref.sha256, 100, 10, 60, 40))
    assert summary.evidence == 1
    with Image.open(io.BytesIO(ctx.blobs[ctx.captures[0]["sha256"]])) as out:
        assert out.format == "PNG" and out.size == (60, 40)
