"""media_ocr tests (08 §3 Media, MV-016): a sign with an English, a Russian and an Arabic line, read by
real Tesseract (CI installs it with eng, rus and ara), plus the pure parts on its recorded TSV.

The fixture was rendered by Chromium (for correct Arabic shaping) from
    <div style="box-sizing:border-box;width:900px;padding:36px 48px;font:34px/1.5 sans-serif">
      <div>Checkpoint 14 closed until 18:00</div><div>Проспект Победы, 37</div>
      <div dir="rtl" style="text-align:right">شارع الملك فيصل</div></div>
at 900x260 and saved as JPEG (quality 88); `2026-10-05_sign_small.jpg` is the same at 12px, where a
native-size reading loses "18:00". `2026-10-05_sign.tsv` is
    tesseract 2026-10-05_sign_eng_rus_ara.jpg 2026-10-05_sign -l eng+rus+ara --psm 3 tsv
"""

from __future__ import annotations

import hashlib
from pathlib import Path

import pytest
from PIL import Image
from pydantic import ValidationError

from heimdall.adapters.media_ocr import ADAPTER
from heimdall.adapters.media_ocr.adapter import OcrInput, OcrText
from heimdall.adapters.media_ocr.parse import clean_text, parse_languages, parse_tsv, tesseract_argv
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import InvalidInput

FIXTURES = Path(__file__).parent / "fixtures"
SIGN = FIXTURES / "2026-10-05_sign_eng_rus_ara.jpg"
SMALL = FIXTURES / "2026-10-05_sign_small.jpg"
LINES = ("Checkpoint 14 closed until 18:00", "Проспект Победы, 37", "شارع الملك فيصل")


def sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


# ---- pure parts ----


def test_tsv_words_become_lines_with_boxes() -> None:
    lines = parse_tsv((FIXTURES / "2026-10-05_sign.tsv").read_text())
    assert [line.text for line in lines] == list(LINES)
    assert all(line.confidence > 80 for line in lines)
    assert lines[0].box[:2] == (49, 49)
    halved = parse_tsv((FIXTURES / "2026-10-05_sign.tsv").read_text(), scale=2.0)
    assert halved[0].box[:2] == (24, 24)  # read from a 2x copy: boxes in the original's pixels


def test_text_clean_up_and_language_list() -> None:
    assert clean_text("a  \n‏شارع‎\n\n\n\nb\f") == "a\nشارع\n\nb"  # noqa: RUF001
    assert parse_languages('List of available languages in "/usr/share/tessdata/" (3):\nara\neng\nrus\n') == {
        "ara",
        "eng",
        "rus",
    }
    argv = tesseract_argv("tesseract", "in.png", "out", ["eng", "ara"], 3)
    assert argv[3:] == ["-l", "eng+ara", "--psm", "3", "txt", "tsv"]


def test_language_codes_are_validated() -> None:
    with pytest.raises(ValidationError):
        OcrInput(evidence_sha256="0" * 64, languages=["eng; rm -rf /"])
    assert OcrInput(evidence_sha256="0" * 64, languages=["chi_sim"]).languages == ["chi_sim"]


# ---- the adapter with real Tesseract ----


def context(tmp_path: Path, path: Path, mime: str) -> FakeContext:
    ctx = FakeContext(ADAPTER, scratch=tmp_path / "scratch")
    ctx.add_evidence(path, mime=mime)
    return ctx


async def test_mv016_latin_cyrillic_and_arabic_text_is_captured(tmp_path: Path) -> None:
    ctx = context(tmp_path, SIGN, "image/jpeg")
    summary = await ADAPTER.run(ctx, OcrInput(evidence_sha256=sha(SIGN)))
    assert summary.results == 1 and summary.evidence == 1
    assert summary.tool_version and summary.tool_version.startswith("tesseract ")

    result = ctx.results[0]
    assert isinstance(result, OcrText)
    assert result.text.splitlines() == list(LINES)
    assert result.languages == ["eng", "rus", "ara"]
    assert result.mean_confidence and result.mean_confidence > 80
    assert [line.text for line in result.lines] == list(LINES)
    left, top, width, height = result.lines[0].box
    assert abs(left - 49) <= 3 and abs(top - 49) <= 3 and width > 300 and height > 20

    (cap,) = ctx.captures
    assert cap["derived_from"] == sha(SIGN) and cap["mime"] == "text/plain"
    assert cap["transform"]["op"] == "ocr" and cap["transform"]["params"]["scale"] == 1.0
    assert ctx.blobs[cap["sha256"]].decode() == "\n".join(LINES) + "\n"
    assert result.text_sha256 == cap["sha256"]
    assert SIGN.read_bytes() == ctx.evidence_items[sha(SIGN)].path.read_bytes()  # original untouched


async def test_small_text_is_read_from_an_enlarged_copy(tmp_path: Path) -> None:
    ctx = context(tmp_path, SMALL, "image/jpeg")
    await ADAPTER.run(ctx, OcrInput(evidence_sha256=sha(SMALL)))
    result = ctx.results[0]
    assert isinstance(result, OcrText) and result.text.splitlines() == list(LINES)
    assert ctx.captures[0]["transform"]["params"]["scale"] == 2.0
    left, top, _, height = result.lines[0].box
    assert abs(left - 49) <= 3 and abs(top - 40) <= 4 and height < 20  # in the original's pixels


async def test_upright_copy_follows_exif_orientation(tmp_path: Path) -> None:
    rotated = tmp_path / "rotated.jpg"
    with Image.open(SIGN) as img:
        exif = img.getexif()
        exif[0x0112] = 6  # stored rotated; viewers turn it 90° clockwise
        img.rotate(90, expand=True).save(rotated, quality=90, exif=exif)
    ctx = context(tmp_path, rotated, "image/jpeg")
    await ADAPTER.run(ctx, OcrInput(evidence_sha256=sha(rotated), languages=["eng"]))
    result = ctx.results[0]
    assert isinstance(result, OcrText) and LINES[0] in result.text


async def test_blank_image_has_no_text_and_stores_nothing(tmp_path: Path) -> None:
    blank = tmp_path / "blank.png"
    Image.new("RGB", (400, 200), (255, 255, 255)).save(blank)
    ctx = context(tmp_path, blank, "image/png")
    summary = await ADAPTER.run(ctx, OcrInput(evidence_sha256=sha(blank), languages=["eng"]))
    assert summary.message == "no text found" and ctx.captures == []
    result = ctx.results[0]
    assert isinstance(result, OcrText) and result.text == "" and result.text_sha256 is None


async def test_rejects_non_images_missing_languages_and_broken_files(tmp_path: Path) -> None:
    note = tmp_path / "note.txt"
    note.write_text("text")
    ctx = context(tmp_path, note, "text/plain")
    with pytest.raises(InvalidInput, match="not an image"):
        await ADAPTER.run(ctx, OcrInput(evidence_sha256=sha(note)))
    ctx = context(tmp_path, SIGN, "image/jpeg")
    with pytest.raises(InvalidInput, match="not installed: zzz"):
        await ADAPTER.run(ctx, OcrInput(evidence_sha256=sha(SIGN), languages=["eng", "zzz"]))
    broken = tmp_path / "broken.png"
    broken.write_bytes(SIGN.read_bytes()[:200])
    ctx = context(tmp_path, broken, "image/jpeg")
    with pytest.raises(InvalidInput, match="can't be decoded"):
        await ADAPTER.run(ctx, OcrInput(evidence_sha256=sha(broken), languages=["eng"]))


async def test_healthcheck_checks_the_default_languages(tmp_path: Path) -> None:
    health = await ADAPTER.healthcheck(FakeContext(ADAPTER, scratch=tmp_path))
    assert health.ok, health.detail
