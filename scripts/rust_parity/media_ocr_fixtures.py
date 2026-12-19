"""Parity fixtures for the `heimdall-adapter-media-ocr` crate (card A8, ADR-0043), written by the
Python reference adapter `heimdall/adapters/media_ocr/` run on its own test kit (`FakeContext`).

The Rust tests in `adapters/heimdall-adapter-media-ocr/tests/parity.rs` read what this writes and
must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/media_ocr_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

Runs use `tests/fixtures/fake-tesseract` instead of Tesseract, so the fixtures don't depend on the
installed version: what it prints and writes comes from files the case puts in the scratch directory,
and it keeps the arguments it got and a copy of the image it was given. The tests that need real
Tesseract are the Python tests redone in `tests/adapter.rs`.

`--check` compares the JSON files with the committed ones instead of writing them. `--fuzz N --seed S
--out DIR` writes N times more random cases into DIR instead (for a review; point
`MEDIA_OCR_PARITY_DIR` at DIR to run the Rust tests on them). The test images in
`tests/fixtures/images/` are drawn once and committed; `--images` draws them again.

What it writes:
- `inputs.json`: `OcrInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `parse.json`: `parse_tsv` / `lines_of` / `text_of` on Tesseract's recorded TSV and on made-up
  rows, and `split_languages`, `parse_languages`, `scale_for`, `tesseract_argv` on made-up values.
- `runs.json`: runs on `FakeContext` over the test images, configs and fake Tesseract outcomes:
  summary or error, results, progress, captures, the arguments Tesseract got, and the image it read
  (the evidence file itself, or the prepared PNG's size and pixels).
"""

from __future__ import annotations

import argparse
import asyncio
import dataclasses
import hashlib
import io
import json
import random
import struct
import sys
import tempfile
import zlib
from pathlib import Path
from typing import Any

from PIL import Image, ImageDraw, ImageFont
from pydantic import ValidationError

from heimdall.adapters.media_ocr import ADAPTER
from heimdall.adapters.media_ocr.adapter import MediaOcr, OcrInput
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
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
CRATE = ROOT / "adapters" / "heimdall-adapter-media-ocr"
FIXTURES = CRATE / "tests" / "fixtures"
IMAGES = FIXTURES / "images"
FAKE = FIXTURES / "fake-tesseract"
SIGN_TSV = (FIXTURES / "2026-10-10_street_sign.tsv").read_text()
NO_TEXT_TSV = (FIXTURES / "2026-10-10_no_text_frame.tsv").read_text()
HEADER = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext"
SIGN = "../2026-10-10_street_sign.jpg"  # relative to IMAGES
NO_TEXT = "../2026-10-10_no_text_frame.jpg"
LANGS = 'List of available languages in "/usr/share/tesseract-ocr/5/tessdata/" (4):\nara\neng\nosd\nrus\n'


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


# ---------- test images ----------


def _drawn(size: tuple[int, int], seed: int) -> Image.Image:
    """Text-like dark strokes on a light, noisy background."""
    rng = random.Random(seed)  # noqa: S311
    img = Image.new("RGB", size, (rng.randint(180, 255), rng.randint(180, 255), rng.randint(180, 255)))
    draw = ImageDraw.Draw(img)
    for _ in range(size[0] * size[1] // 400):
        x, y = rng.randrange(size[0]), rng.randrange(size[1])
        draw.point((x, y), fill=(rng.randrange(256), rng.randrange(256), rng.randrange(256)))
    font = ImageFont.load_default(size=max(10, size[1] // 6))
    draw.text((size[0] // 10, size[1] // 3), "AB 12 cd", fill=(20, 30, 40), font=font)
    draw.rectangle((2, 2, size[0] - 3, size[1] - 3), outline=(200, 30, 30), width=2)
    return img


def _exif(orientation: int) -> Image.Exif:
    exif = Image.Exif()
    exif[0x0112] = orientation
    return exif


def _bomb_png(width: int, height: int) -> bytes:
    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 0, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(b"\x00"))
        + chunk(b"IEND", b"")
    )


def draw_images() -> None:
    """The test images, by file name. Only drawn when asked: the committed ones are the fixtures."""
    IMAGES.mkdir(parents=True, exist_ok=True)
    with Image.open(IMAGES / SIGN) as sign:
        sign.load()
    sign.resize((320, 180), Image.Resampling.LANCZOS).save(IMAGES / "small.png")
    sign.resize((40, 20), Image.Resampling.LANCZOS).save(IMAGES / "tiny.png")
    sign.resize((131, 77), Image.Resampling.LANCZOS).save(IMAGES / "odd.png")
    base = _drawn((300, 200), 1)
    rgba = base.convert("RGBA")
    rgba.putalpha(Image.linear_gradient("L").resize((300, 200)))
    rgba.save(IMAGES / "rgba.png")
    base.convert("L").save(IMAGES / "grey.png")
    base.convert("L").save(IMAGES / "grey_trns.png", transparency=200)
    la = base.convert("LA")
    la.putalpha(128)
    la.save(IMAGES / "la.png")
    base.convert("P", palette=Image.Palette.ADAPTIVE, colors=64).save(IMAGES / "pal.png")
    base.convert("P", palette=Image.Palette.ADAPTIVE, colors=64).save(IMAGES / "pal_trns.png", transparency=3)
    grey16 = Image.new("I;16", (200, 100))
    grey16.putdata([(x * 331 + y * 17) % 65536 for y in range(100) for x in range(200)])
    grey16.save(IMAGES / "grey16.png")
    base.convert("1").save(IMAGES / "one_bit.png")
    base.save(IMAGES / "pal.gif")
    small_base = base.resize((150, 100))
    small_base.save(IMAGES / "rgb.bmp")
    base.convert("CMYK").save(IMAGES / "cmyk.jpg", quality=90)
    base.convert("L").save(IMAGES / "grey.jpg", quality=90)
    small_base.save(IMAGES / "rgb.ppm")
    big = _drawn((640, 480), 2)
    big.save(IMAGES / "big.webp", quality=90)
    big.save(IMAGES / "big.tif", compression="tiff_lzw")
    big.save(IMAGES / "big.png")
    big.save(IMAGES / "orient1.jpg", exif=_exif(1), quality=90)
    big.save(IMAGES / "orient9.jpg", exif=_exif(9), quality=90)
    sign.transpose(Image.Transpose.ROTATE_90).save(IMAGES / "rot6.jpg", exif=_exif(6), quality=90)
    small = sign.resize((320, 180), Image.Resampling.LANCZOS)
    small.transpose(Image.Transpose.ROTATE_180).save(IMAGES / "rot3_small.jpg", exif=_exif(3), quality=90)
    small.transpose(Image.Transpose.ROTATE_270).save(IMAGES / "rot8.png", exif=_exif(8))
    big.transpose(Image.Transpose.FLIP_LEFT_RIGHT).save(IMAGES / "rot2.webp", exif=_exif(2), quality=90)
    big.transpose(Image.Transpose.TRANSPOSE).save(IMAGES / "rot5.jpg", exif=_exif(5), quality=90)
    big.transpose(Image.Transpose.TRANSVERSE).save(IMAGES / "rot7.jpg", exif=_exif(7), quality=90)
    big.transpose(Image.Transpose.FLIP_TOP_BOTTOM).save(IMAGES / "rot4.jpg", exif=_exif(4), quality=90)
    buf = io.BytesIO()
    base.save(buf, "JPEG", quality=90)
    (IMAGES / "truncated_small.jpg").write_bytes(buf.getvalue()[: len(buf.getvalue()) // 2])
    buf = io.BytesIO()
    big.save(buf, "JPEG", quality=90)
    (IMAGES / "truncated_big.jpg").write_bytes(buf.getvalue()[: len(buf.getvalue()) // 2])
    (IMAGES / "garbage.bin").write_bytes(b"this is not an image at all\n" * 4)
    (IMAGES / "broken.jpg").write_bytes(b"\xff\xd8\xff" + b"\x00" * 64)
    (IMAGES / "bomb.png").write_bytes(_bomb_png(20000, 10000))
    (IMAGES / "note.txt").write_text("not an image")


# (file, evidence mime) every run case may use.
IMAGE_CASES: list[tuple[str, str]] = [
    (SIGN, "image/jpeg"),
    (NO_TEXT, "image/jpeg"),
    ("small.png", "image/png"),
    ("tiny.png", "image/png"),
    ("odd.png", "image/png"),
    ("rgba.png", "image/png"),
    ("grey.png", "image/png"),
    ("grey_trns.png", "image/png"),
    ("la.png", "image/png"),
    ("pal.png", "image/png"),
    ("pal_trns.png", "image/png"),
    ("grey16.png", "image/png"),
    ("one_bit.png", "image/png"),
    ("pal.gif", "image/gif"),
    ("rgb.bmp", "image/bmp"),
    ("cmyk.jpg", "image/jpeg"),
    ("grey.jpg", "image/jpeg"),
    ("rgb.ppm", "image/x-portable-pixmap"),
    ("big.webp", "image/webp"),
    ("big.tif", "image/tiff"),
    ("big.png", "image/png"),
    ("big.png", "image/x-unknown"),
    (SIGN, "image/heic"),
    ("orient1.jpg", "image/jpeg"),
    ("orient9.jpg", "image/jpeg"),
    ("rot6.jpg", "image/jpeg"),
    ("rot3_small.jpg", "image/jpeg"),
    ("rot8.png", "image/png"),
    ("rot2.webp", "image/webp"),
    ("rot5.jpg", "image/jpeg"),
    ("rot7.jpg", "image/jpeg"),
    ("rot4.jpg", "image/jpeg"),
    ("truncated_small.jpg", "image/jpeg"),
    ("truncated_big.jpg", "image/jpeg"),
    ("garbage.bin", "image/png"),
    ("broken.jpg", "image/heic"),
    ("bomb.png", "image/png"),
    ("note.txt", "text/plain"),
    ("note.txt", "image/png"),
]


# ---------- inputs ----------

SHA = "a" * 64
INPUT_VALUES: dict[str, list[Any]] = {
    "image_sha256": [
        SHA,
        "0" * 64,
        "A" * 64,
        "a" * 63,
        "a" * 65,
        "g" * 64,
        SHA + "\n",
        " " + SHA,
        "",
        1,
        None,
        True,
        [],
        {},
    ],
    "languages": [
        None,
        "eng",
        "eng+rus+ara",
        "chi_sim",
        "eng+",
        "+eng",
        "eng++rus",
        "eng rus",
        "eng\n",
        "",
        "ENG",
        "eng; rm -rf /",
        "\u00e9ng",
        1,
        True,
        [],
        {},
        ["eng"],
    ],
}


def input_cases(rng: random.Random, k: int) -> list[Any]:
    cases: list[Any] = [None, [], "x", 1, True, {}, {"languages": "eng"}]
    cases.append({"image_sha256": SHA, "extra": 1})
    for name, values in INPUT_VALUES.items():
        for value in values:
            base: dict[str, Any] = {"image_sha256": SHA}
            base[name] = value
            cases.append(base)
    for _ in range(60 * k):
        raw = {n: rng.choice(v) for n, v in INPUT_VALUES.items() if rng.random() < 0.85}
        cases.append(raw)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = OcrInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": model.model_dump(mode="json"), "errors": []}


# ---------- pure parts ----------

INT_TEXTS = [
    "0",
    "7",
    "12",
    "345",
    " 12",
    "12 ",
    "+3",
    "-5",
    "1_0",
    "007",
    "\u0661\u0662",
    "x",
    "",
    "1.5",
    "_1",
    "1__0",
]
CONF_TEXTS = [
    "96.5",
    "91",
    "40",
    "39.99",
    "0",
    "-1",
    "-0",
    " 88 ",
    "1e1",
    "1E2",
    "\u0669\u0660",
    "\u0669\u0660.\u0665",
    "1_0.5",
    "0x10",
    "",
    "x",
    ".5",
    "5.",
    "33.333333",
    "66.666667",
    "12.25",
    "12.35",
]
WORD_TEXTS = [
    "MAIN",
    "STREET",
    "42",
    "\u0443\u043b\u0438\u0446\u0430",
    "\u200f\u0634\u0627\u0631\u0639\u200e",
    "\u202b\u0641\u064a\u0635\u0644\u202c",
    "~\u2014",
    "|",
    "''",
    " ",
    "",
    "\u00a0x\u00a0",
    "\u0651",
    "\u0640",
    "\u2160",
    "\u00b2",
    "\u0663",
    "\u0915\u093f",
    "\u093f",
    "\u2066a\u2069",
    "\u200e",
    "\x1fz",
    "a\x85b",
    "\U0001f525",
    "\u3042",
]


def random_tsv(rng: random.Random) -> str:
    rows = [HEADER]
    for _ in range(rng.randint(0, 25)):
        cols = [
            rng.choice(["5", "5", "5", "5", "4", "1", " 5", "6"]),
            "1",
            str(rng.randint(1, 3)) if rng.random() < 0.9 else rng.choice(INT_TEXTS),
            str(rng.randint(1, 2)) if rng.random() < 0.9 else rng.choice(INT_TEXTS),
            str(rng.randint(1, 3)) if rng.random() < 0.9 else rng.choice(INT_TEXTS),
            str(rng.randint(1, 9)),
            str(rng.randint(0, 2000)) if rng.random() < 0.9 else rng.choice(INT_TEXTS),
            str(rng.randint(0, 1000)) if rng.random() < 0.9 else rng.choice(INT_TEXTS),
            str(rng.randint(0, 600)) if rng.random() < 0.9 else rng.choice(INT_TEXTS),
            str(rng.randint(0, 120)) if rng.random() < 0.9 else rng.choice(INT_TEXTS),
            f"{rng.uniform(-1, 100):.6f}" if rng.random() < 0.6 else rng.choice(CONF_TEXTS),
            rng.choice(WORD_TEXTS) + (rng.choice(WORD_TEXTS) if rng.random() < 0.2 else ""),
        ]
        if rng.random() < 0.05:
            cols = cols[:-1]
        elif rng.random() < 0.05:
            cols.append("extra")
        rows.append("\t".join(cols))
    sep = rng.choice(
        ["\n"] * 6 + ["\r\n", "\r", "\x0b", "\x0c", "\x1c", "\x1d", "\x1e", "\x85", "\u2028", "\u2029"]
    )
    return sep.join(rows) + (sep if rng.random() < 0.7 else "")


def parse_case(tsv: str, scale: float, min_confidence: float) -> dict[str, Any]:
    words = parse_tsv(tsv)
    lines = lines_of(words, scale=scale, min_confidence=min_confidence)
    return {
        "tsv": tsv,
        "scale": scale,
        "min_confidence": min_confidence,
        "words": [dataclasses.asdict(w) for w in words],
        "lines": [line.model_dump(mode="json") for line in lines],
        "text": text_of(lines),
    }


def pure_cases(rng: random.Random, k: int) -> dict[str, Any]:
    tsvs: list[dict[str, Any]] = []
    for tsv in (SIGN_TSV, NO_TEXT_TSV):
        for scale in (1, 1.0, 2, 3, 4, 2.5):
            for min_conf in (0, 40, 40.0, 85, 95, 100):
                tsvs.append(parse_case(tsv, scale, min_conf))
    tsvs.append(parse_case("", 1, 0))
    tsvs.append(parse_case(HEADER, 1, 0))
    tsvs.append(parse_case("5\t1\t1\t1\t1\t1\t1\t1\t1\t1\t90\tfirst-row-is-header", 1, 0))
    for _ in range(150 * k):
        tsvs.append(
            parse_case(
                random_tsv(rng), rng.choice([1, 1, 2, 3, 4, 1.5]), rng.choice([0, 40, 40.0, 50.5, 90, -5])
            )
        )
    languages = []
    for text in [
        "eng",
        "eng+rus+ara",
        "chi_sim+eng",
        "eng\n",
        "eng; rm -rf /",
        "",
        "eng+",
        "a'b",
        'a"b',
        "\u00e9",
        "e\\n",
    ]:
        try:
            languages.append({"languages": text, "ok": split_languages(text), "error": None})
        except ValueError as exc:
            languages.append({"languages": text, "ok": None, "error": str(exc)})
    listings = [
        LANGS,
        "",
        "header only",
        "header\n\n  eng  \n\neng\nrus\r\nara\x0cosd\u2028fra\n",
        "header\r\nchi_sim\r\n",
    ]
    scales = []
    for w, h in [
        (320, 180),
        (1920, 1080),
        (40, 20),
        (480, 480),
        (479, 1000),
        (1, 1),
        (0, 10),
        (10, 0),
        (100, 200),
        (161, 900),
    ]:
        for min_side, max_scale in [
            (480, 4),
            (480, 2),
            (480, 0),
            (480, -1),
            (0, 4),
            (1, 4),
            (2000, 10),
            (100, 4),
        ]:
            scales.append(
                {
                    "width": w,
                    "height": h,
                    "min_side": min_side,
                    "max_scale": max_scale,
                    "scale": scale_for(w, h, min_side=min_side, max_scale=max_scale),
                }
            )
    for _ in range(50 * k):
        w, h, ms, mx = rng.randint(0, 3000), rng.randint(0, 3000), rng.randint(-10, 3000), rng.randint(-2, 12)
        scales.append(
            {
                "width": w,
                "height": h,
                "min_side": ms,
                "max_scale": mx,
                "scale": scale_for(w, h, min_side=ms, max_scale=mx),
            }
        )
    argv = tesseract_argv("/usr/bin/tesseract", "/s/i.png", "/s/ocr", languages="eng+ara", psm=6)
    return {
        "tsv": tsvs,
        "languages": languages,
        "listings": [{"listing": t, "languages": sorted(parse_languages(t))} for t in listings],
        "scales": scales,
        "argv": argv,
    }


# ---------- runs ----------

LONG_STDERR = (
    "Error in pixReadStream: \u00e9" + "x" * 400 + "\nTesseract couldn't load any languages! \U0001f525\n\n"
)


def run_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []

    def add(
        image: str = SIGN, mime: str = "image/jpeg", inp: dict[str, Any] | None = None, **kw: Any
    ) -> None:
        case = {
            "image": image,
            "mime": mime,
            "input": inp or {},
            "config": kw.get("config", {}),
            "fake": {
                "version": "tesseract 5.3.4\n leptonica-1.82.0\n",
                "langs": LANGS,
                "tsv": SIGN_TSV,
                **kw.get("fake", {}),
            },
            "cancelled": kw.get("cancelled", False),
        }
        cases.append(case)

    for image, mime in IMAGE_CASES:
        add(image, mime)
    add(NO_TEXT, "image/jpeg", fake={"tsv": NO_TEXT_TSV})
    add(inp={"languages": "eng"})
    add(inp={"languages": "eng+rus"}, config={"languages": "fra"})
    add(inp={"languages": "eng+xyz"})
    add(inp={"languages": "chi_sim+abc"})
    add(config={"languages": "fra"})
    add(config={"languages": "eng; rm -rf /"})
    add(config={"languages": "eng\n"})
    add(config={"languages": "it's"})
    add(config={"languages": 5})
    add(config={"psm": 6})
    add(config={"psm": "7"})
    add(config={"psm": 6.9})
    add(config={"psm": True})
    add(config={"min_confidence": 90})
    add(config={"min_confidence": "95.5"})
    add(config={"min_confidence": 0})
    add(config={"min_confidence": 100})
    add(config={"min_confidence": 92.25})
    add(config={"min_side": 2000})
    add(config={"min_side": 2000, "max_scale": 2})
    add("small.png", "image/png", config={"max_scale": 2})
    add("small.png", "image/png", config={"max_scale": 0})
    add("small.png", "image/png", config={"min_side": 0})
    add("small.png", "image/png", config={"min_side": "200"})
    add("small.png", "image/png", config={"min_side": 181.9})
    add(fake={"rc": "1", "stderr": LONG_STDERR})
    add(fake={"rc": "3", "stderr": "  \n"})
    add(fake={"notsv": ""})
    add(fake={"version_rc": "1"})
    add(fake={"version": ""})
    add(fake={"version": "\n\n  tesseract 9  \nx\n"})
    add(fake={"langs": ""})
    add(fake={"langs": "only a header\n"})
    add(fake={"langs": "header\neng\nrus\n"})
    add(fake={"langs": "header\neng\nrus\nosd\n"}, inp={"languages": "eng+rus"})
    add(fake={"tsv": ""})
    add(fake={"tsv": HEADER + "\n5\t1\t1\t1\t1\t1\t10\t10\t30\t20\t22.5\tll1\n"})
    add(
        "small.png",
        "image/png",
        fake={
            "tsv": HEADER
            + "\n5\t1\t4\t1\t1\t1\t21\t100\t60\t20\t88.0\tOK\n5\t1\t4\t1\t1\t2\t90\t99\t60\t23\t91.25\tgo\n"
        },
    )
    add(cancelled=True)
    add("small.png", "image/png", cancelled=True)
    add("missing", "image/jpeg")
    for _ in range(25 * k):
        image, mime = rng.choice(IMAGE_CASES[:32])
        config: dict[str, Any] = {}
        if rng.random() < 0.3:
            config["min_confidence"] = rng.choice([0, 20, 40, 60.5, 90, 99])
        if rng.random() < 0.2:
            config["min_side"] = rng.choice([0, 100, 480, 700, 1200])
        if rng.random() < 0.2:
            config["max_scale"] = rng.choice([1, 2, 3, 5])
        fake: dict[str, Any] = {"tsv": rng.choice([SIGN_TSV, NO_TEXT_TSV, random_tsv(rng), random_tsv(rng)])}
        inp: dict[str, Any] = {}
        if rng.random() < 0.3:
            inp["languages"] = rng.choice(["eng", "rus+eng", "ara", "eng+fra", "osd"])
        add(image, mime, inp, config=config, fake=fake)
    return cases


def _sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def run_one(case: dict[str, Any]) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as tmp:
        scratch = Path(tmp) / "scratch"
        fake = scratch / "fake"
        fake.mkdir(parents=True)
        for name, text in case["fake"].items():
            (fake / name).write_text(text)
        config = {**ADAPTER.meta.config, **case["config"], "tesseract_bin": str(FAKE)}
        MediaOcr._version = None  # cached per worker process: each case starts afresh
        MediaOcr._installed = None
        ctx = FakeContext(ADAPTER, scratch=scratch, config=config)
        image = IMAGES / case["image"]
        sha = ctx.add_evidence(image, mime=case["mime"]).ref.sha256 if image.exists() else "0" * 64
        if case["cancelled"]:
            ctx.cancelled.set()
        inp = OcrInput.model_validate({"image_sha256": sha, **case["input"]})

        def norm(text: str) -> str:
            for path, name in (
                (str(FAKE.resolve()), "<tesseract>"),
                (str(FAKE), "<tesseract>"),
                (str(image.resolve()), "<evidence>"),
                (str(scratch.resolve()), "<scratch>"),
                (str(scratch), "<scratch>"),
            ):
                text = text.replace(path, name)
            return text

        out: dict[str, Any] = dict(case)
        try:
            summary = asyncio.run(ADAPTER.run(ctx, inp))
            out["summary"] = summary.model_dump(mode="json")
            out["error"] = None
        except AdapterError as e:
            out["summary"] = None
            out["error"] = {"class": type(e).__name__, "message": norm(str(e))}
        out["results"] = [r.model_dump(mode="json") for r in ctx.results]
        out["progress"] = [[pct, msg] for pct, msg in ctx.progress_calls]
        out["captures"] = [
            {
                "data": c["data"].decode(),
                "sha256": c["sha256"],
                "mime": c.get("mime"),
                "derived_from": c.get("derived_from"),
                "original_name": c.get("original_name"),
                "transform": c.get("transform"),
            }
            for c in ctx.captures
        ]
        argv_file = fake / "argv"
        out["argv"] = [norm(a) for a in argv_file.read_text().splitlines()] if argv_file.exists() else None
        seen = fake / "seen"
        if not seen.exists():
            out["seen"] = None
        elif out["argv"] and out["argv"][0] == "<evidence>":
            out["seen"] = {"file_sha256": _sha(seen.read_bytes())}
        else:
            with Image.open(seen) as img:
                out["seen"] = {
                    "format": img.format,
                    "mode": img.mode,
                    "size": list(img.size),
                    "rgb_sha256": _sha(img.convert("RGB").tobytes()),
                }
        return out


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    inputs = [verdict(raw) for raw in input_cases(rng, k)]
    pure = pure_cases(rng, k)
    runs = [run_one(case) for case in run_cases(rng, k)]
    return {
        "inputs.json": dump({"schema": OcrInput.model_json_schema(), "cases": inputs}),
        "parse.json": dump(pure),
        "runs.json": dump(runs),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="compare with the committed files")
    ap.add_argument("--images", action="store_true", help="draw the test images again")
    ap.add_argument("--fuzz", type=int, default=1, help="N times more random cases")
    ap.add_argument("--seed", type=int, default=20261219)
    ap.add_argument("--out", type=Path, default=FIXTURES)
    args = ap.parse_args()
    if args.images:
        draw_images()
    files = build(args.fuzz, args.seed)
    if args.check:
        stale = [
            n
            for n, text in files.items()
            if not (args.out / n).is_file() or (args.out / n).read_text() != text
        ]
        if stale:
            sys.stderr.write(f"stale media_ocr fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
