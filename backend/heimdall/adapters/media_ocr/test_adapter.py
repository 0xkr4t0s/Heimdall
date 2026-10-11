"""media_ocr tests (08 §3 Media): MV-016 on a sign in English, Russian and Arabic, through real
Tesseract (CI installs it with the eng, rus and ara data), plus the pure parts on its recorded TSV.

Fixtures (made 2026-10-10):
- 2026-10-10_street_sign.jpg: 960x540, a blue sign on a striped background reading "MAIN STREET 42",
  "улица Ленина" and "شارع الملك فيصل" (DejaVu Sans Bold 64 px, Arabic shaped with Raqm), blurred
  by 0.8 px, drawn with Pillow.
- 2026-10-10_no_text_frame.jpg: the frame at 20 s of media_keyframes' four_scenes fixture (no text).
- *.tsv: `tesseract <image> <base> -l eng+rus+ara --psm 3 tsv` on those images (Tesseract 5.3.4).
"""

from __future__ import annotations

import hashlib
from pathlib import Path

import pytest
from PIL import Image

from heimdall.adapters.media_ocr import ADAPTER
from heimdall.adapters.media_ocr.adapter import OcrInput, OcrText
from heimdall.adapters.media_ocr.parse import (
    lines_of,
    parse_languages,
    parse_tsv,
    scale_for,
    split_languages,
    tesseract_argv,
    text_of,
)
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import InvalidInput

FIXTURES = Path(__file__).parent / "fixtures"
SIGN = FIXTURES / "2026-10-10_street_sign.jpg"
NO_TEXT = FIXTURES / "2026-10-10_no_text_frame.jpg"
SIGN_LINES = ["MAIN STREET 42", "улица Ленина", "شارع الملك فيصل"]


# ---- pure parts ----


def test_mv016_lines_from_tesseract_tsv_in_three_scripts() -> None:
    words = parse_tsv((FIXTURES / "2026-10-10_street_sign.tsv").read_text())
    lines = lines_of(words, min_confidence=40)
    assert [line.text for line in lines] == SIGN_LINES  # bidi marks around the Arabic are gone
    assert all(line.confidence > 85 for line in lines)
    assert lines[0].box == (189, 134, 583, 49)
    assert text_of(lines) == "\n".join(SIGN_LINES)


def test_no_text_and_low_confidence_noise_are_dropped() -> None:
    assert lines_of(parse_tsv((FIXTURES / "2026-10-10_no_text_frame.tsv").read_text())) == []
    header = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext"
    rows = [
        "5\t1\t1\t1\t1\t1\t10\t10\t30\t20\t22.5\tll1",  # low confidence
        "5\t1\t2\t1\t1\t1\t10\t40\t30\t20\t91.0\t~—",  # no letters or digits
        "5\t1\t3\t1\t1\t1\t10\t70\t30\t20\t-1\tx",  # not a word
        "5\t1\t4\t1\t1\t1\t20\t100\t60\t20\t88.0\tOK",
    ]
    lines = lines_of(parse_tsv("\n".join([header, *rows])), scale=2, min_confidence=40)
    assert [(line.text, line.box) for line in lines] == [("OK", (10, 50, 30, 10))]  # boxes scaled back


def test_arguments_languages_and_scaling() -> None:
    assert tesseract_argv("tesseract", "/i.png", "/o", languages="eng+ara", psm=3) == [
        "tesseract", "/i.png", "/o", "-l", "eng+ara", "--psm", "3", "tsv",
    ]  # fmt: skip
    assert split_languages("eng+rus+ara") == ["eng", "rus", "ara"]
    with pytest.raises(ValueError, match="look like eng"):
        split_languages("eng; rm -rf /")
    listing = 'List of available languages in "/usr/share/tesseract-ocr/5/tessdata/" (3):\nara\neng\nosd\n'
    assert parse_languages(listing) == {"ara", "eng", "osd"}
    assert scale_for(320, 180, min_side=480, max_scale=4) == 3
    assert scale_for(1920, 1080, min_side=480, max_scale=4) == 1
    assert scale_for(40, 20, min_side=480, max_scale=4) == 4


# ---- the adapter with real Tesseract ----


def context(tmp_path: Path, path: Path, mime: str = "image/jpeg") -> tuple[FakeContext, str]:
    ctx = FakeContext(ADAPTER, scratch=tmp_path / "scratch")
    return ctx, ctx.add_evidence(path, mime=mime).ref.sha256


async def test_mv016_reads_latin_cyrillic_and_arabic(tmp_path: Path) -> None:
    ctx, sha = context(tmp_path, SIGN)
    summary = await ADAPTER.run(ctx, OcrInput(image_sha256=sha))
    assert summary.results == 1 and summary.evidence == 1
    assert summary.tool_version and summary.tool_version.startswith("tesseract ")
    result = ctx.results[0]
    assert isinstance(result, OcrText)
    assert [line.text for line in result.lines] == SIGN_LINES
    assert (
        result.languages == ["eng", "rus", "ara"] and result.mean_confidence and result.mean_confidence > 85
    )


async def test_evd008_text_is_derived_evidence_with_its_transform(tmp_path: Path) -> None:
    ctx, sha = context(tmp_path, SIGN)
    await ADAPTER.run(ctx, OcrInput(image_sha256=sha))
    result = ctx.results[0]
    assert isinstance(result, OcrText) and result.text_sha256
    capture = ctx.captures[0]
    assert capture["derived_from"] == sha and capture["mime"] == "text/plain"
    assert capture["transform"]["op"] == "ocr" and capture["transform"]["tool"] == "tesseract"
    assert capture["transform"]["params"] == {
        "languages": "eng+rus+ara",
        "psm": 3,
        "min_confidence": 40.0,
        "scale": 1,
    }
    assert ctx.blobs[result.text_sha256].decode() == result.text + "\n"
    assert hashlib.sha256(ctx.blobs[result.text_sha256]).hexdigest() == result.text_sha256


async def test_small_keyframe_is_enlarged_and_boxes_are_in_its_own_pixels(tmp_path: Path) -> None:
    small = tmp_path / "small.png"
    with Image.open(SIGN) as img:
        img.resize((320, 180), Image.Resampling.LANCZOS).save(small)
    ctx, sha = context(tmp_path, small, "image/png")
    await ADAPTER.run(ctx, OcrInput(image_sha256=sha, languages="eng+rus"))
    result = ctx.results[0]
    assert isinstance(result, OcrText) and ctx.captures[0]["transform"]["params"]["scale"] == 3
    assert result.lines[0].text == "MAIN STREET 42" and result.lines[1].text == "улица Ленина"
    left, top, width, height = result.lines[0].box
    assert 50 < left < 80 and 35 < top < 55 and width < 320 and height < 30


async def test_exif_orientation_is_applied_before_reading(tmp_path: Path) -> None:
    rotated = tmp_path / "rotated.jpg"
    with Image.open(SIGN) as img:
        exif = Image.Exif()
        exif[0x0112] = 6  # stored rotated; viewers turn it 90° clockwise
        img.transpose(Image.Transpose.ROTATE_90).save(rotated, exif=exif, quality=90)
    ctx, sha = context(tmp_path, rotated)
    await ADAPTER.run(ctx, OcrInput(image_sha256=sha, languages="eng"))
    result = ctx.results[0]
    assert isinstance(result, OcrText) and result.lines[0].text == "MAIN STREET 42"


async def test_image_without_text_gives_an_empty_result_and_no_evidence(tmp_path: Path) -> None:
    ctx, sha = context(tmp_path, NO_TEXT)
    summary = await ADAPTER.run(ctx, OcrInput(image_sha256=sha))
    result = ctx.results[0]
    assert isinstance(result, OcrText) and result.text == "" and result.text_sha256 is None
    assert summary.evidence == 0 and ctx.captures == [] and summary.message == "no text found"


async def test_rejects_what_is_not_an_image_of_the_case_or_unknown_languages(tmp_path: Path) -> None:
    ctx, sha = context(tmp_path, SIGN)
    with pytest.raises(InvalidInput, match="no evidence"):
        await ADAPTER.run(ctx, OcrInput(image_sha256="0" * 64))
    with pytest.raises(InvalidInput, match="no Tesseract data for xyz"):
        await ADAPTER.run(ctx, OcrInput(image_sha256=sha, languages="eng+xyz"))
    note = tmp_path / "note.txt"
    note.write_text("not an image")
    item = ctx.add_evidence(note, mime="text/plain")
    with pytest.raises(InvalidInput, match="not an image"):
        await ADAPTER.run(ctx, OcrInput(image_sha256=item.ref.sha256))
    broken = tmp_path / "broken.jpg"
    broken.write_bytes(b"\xff\xd8\xff" + b"\x00" * 64)
    item = ctx.add_evidence(broken, mime="image/heic")  # not native, so Pillow has to open it
    with pytest.raises(InvalidInput, match="can't read this image"):
        await ADAPTER.run(ctx, OcrInput(image_sha256=item.ref.sha256))


async def test_core005_cancelled_run_stops_cleanly(tmp_path: Path) -> None:
    ctx, sha = context(tmp_path, SIGN)
    ctx.cancelled.set()
    summary = await ADAPTER.run(ctx, OcrInput(image_sha256=sha))
    assert summary.message == "cancelled" and ctx.captures == [] and ctx.results == []


# ---- canary (08 §5): the installed Tesseract and its language data; run with the live canaries ----


@pytest.mark.live
async def test_canary(tmp_path: Path) -> None:
    """No external source: this checks the installed Tesseract still reads all three scripts on the
    sign, e.g. after a tool upgrade (06 §9)."""
    ctx, sha = context(tmp_path, SIGN)
    summary = await ADAPTER.run(ctx, OcrInput(image_sha256=sha))
    (result,) = ctx.results
    assert isinstance(result, OcrText), summary.message
    assert [line.text for line in result.lines] == SIGN_LINES
