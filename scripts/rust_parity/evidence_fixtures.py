"""Parity fixtures for the `heimdall-evidence` crate (ADR-0043), written by the Python reference code.

Files the crate reads:

- `crates/heimdall-evidence/data/html5_entities.json`: Python's `html.entities.html5`, the table
  `html.unescape` uses, which the crate's HTML text reader loads.
- `crates/heimdall-evidence/tests/fixtures/text.json`: what `heimdall.evidence.text` makes of
  hand-written and generated HTML, WebVTT and plain text (`searchable_text`, `html_text`,
  `vtt_text`).
- `mime.json`: what python-magic answers for made-up files, from their bytes and from disk. It
  depends on the libmagic the machine has (the backend image and CI use file 5.4x).
- `http.json`: how Starlette's `FileResponse` reads `Range` headers, names a download and stamps a
  file (`content-disposition`, `last-modified`, `etag`), and the evidence list cursors.
- `scenario.json`: a run of the evidence service against a scratch database (captures, dedup,
  restore after delete, archive records, integrity checks on changed and missing blobs, tombstone
  delete, near-duplicates, paging, text indexing) with what each step answered and the rows, audit
  entries and blobs it left. Timestamps are left out; everything else must match.

`scenario.json` needs the Postgres of `deploy/docker-compose.test.yml` (PostGIS, the two Heimdall
roles); it works in a scratch database it creates and drops. From the repository root, on the Python
of the backend image (3.12: `html.parser` changed in later patch releases):

    PYTHONPATH=backend uv run --project backend --python 3.12.15 \
        python scripts/rust_parity/evidence_fixtures.py

`--check` writes nothing and fails when the committed files differ. Every value is made up and the
generated inputs come from a fixed seed, so a rerun writes the same files.
"""

# Test inputs: long literal HTML and VTT, look-alike characters on purpose, a seeded RNG, and the
# md5 Starlette uses for an etag.
# ruff: noqa: E501, RUF001, S311, S324

from __future__ import annotations

import asyncio
import base64
import hashlib
import html
import io
import json
import os
import random
import sys
import tempfile
from email.utils import formatdate
from html.entities import html5
from pathlib import Path
from typing import Any
from urllib.parse import quote

import magic
import numpy as np
from alembic.config import Config
from PIL import Image
from sqlalchemy import text
from starlette.responses import FileResponse, MalformedRangeHeader, RangeNotSatisfiable

from alembic import command
from heimdall.api.routes import evidence as routes
from heimdall.core.db import Database
from heimdall.evidence import neardup, service
from heimdall.evidence import text as evtext
from heimdall.evidence.blobstore import FilesystemBlobStore, IntegrityError

ROOT = Path(__file__).resolve().parents[2]
CRATE = ROOT / "crates" / "heimdall-evidence"
OUT = CRATE / "tests" / "fixtures"
DATA = CRATE / "data"
ALEMBIC_INI = ROOT / "backend" / "alembic.ini"

sys.path.insert(0, str(Path(__file__).resolve().parent))
from store_fixtures import APP_URL, OWNER_URL, SUPER_URL  # noqa: E402

SCRATCH = "heimdall_parity_evidence"
RNG = random.Random(20261218)


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode()


# --- text ---------------------------------------------------------------------------------------

HTML_CASES = [
    "",
    "plain words",
    "<p>one</p><p>two</p>",
    "<html><head><title>Port news</title><style>p{color:red}</style><script>var t='</p>'</script></head>"
    "<body><h1>Fire</h1><p>At&nbsp;berth&amp;7</p><img src=a.png alt='Smoke plume'><noscript>js</noscript>",
    "<title>A &amp; B &lt;c&gt;</title><textarea>&lt;kept&gt; <b>raw</b></textarea>",
    "<script>if (a < b && c > d) { x = '<p>'; }</script>after",
    "<SCRIPT type=x>alert(1)</SCRIPT >visible</script>",
    "<style>a{}</STYLE\t>shown",
    "<xmp><b>not a tag</b></xmp><iframe><p>raw</iframe>tail",
    "<plaintext><p>all raw &amp; to the end</p>",
    "<!-- a comment --> text <!-- unterminated",
    "<!--> abrupt --> <!---> abrupt2 <!-- x --!> after",
    "<!DOCTYPE html><html>doc</html>",
    "<![CDATA[ cdata <p> ]]> after <![if !IE]> cond <![endif]>",
    "<?xml version='1.0'?><p>pi</p>",
    "a < b and c <d e",
    "tail <",
    "tail </",
    "tail </p",
    "</> ignored </ bogus> </3 x>",
    '<a href=\'x\' alt="y">link</a><img alt=""><img alt=first ALT=second><IMG/alt=slash>',
    "<img alt='x' /><img\nalt=multi\nline>",
    "<div><span>in</span><br/>out<br>more</div>",
    "<p>&amp &lt &gt; &copy2026 &notit; &notin; &#65;&#x42;&#X43;&#0;&#128;&#x110000;&#xD800;&#1;&#65</p>",
    "&ampx &AMP; &unknown; &#; &#x; & alone &;",
    "x &#",
    "x &am",
    "<p a=1 b='2' c=\"3\" d e=>attrs</p>",
    "<p a='unterminated>still attr</p>more'>x",
    '<p"q"=1>odd</p>',
    '<a b="c"d=e>joined</a>',
    "<li>one<li>two<tr><td>c1<td>c2",
    "<h1>T</h1><h2>u</h2><h3>v</h3><h4>w</h4><h5>x</h5><h6>y</h6><dt>a</dt><dd>b</dd>",
    "<section><article><header>h</header><footer>f</footer></article></section><blockquote>q</blockquote><pre>p\n  re</pre>",
    "<svg><title>icon</title><text>hidden</text></svg>shown<template><p>no</p></template>",
    "<noscript><p>hidden</p></noscript><noscript/>after<script/>visible",
    "<svg><svg></svg>still hidden</svg>shown",
    "</svg></svg>extra closes<p>ok</p>",
    "Zürich → 東京 😀 <b>bold</b>\u00a0nbsp\u2003em\u3000ideo",
    "line1\r\nline2\rline3\x0bline4\x0cline5\x1cline6\x1dline7\x1eline8\x85line9\u2028line10\u2029end",
    " \t lead and trail \t ",
    "<p>a\x1fb\x1f</p>\x1f",
    "<P CLASS=x>upper</P><BR>",
    "<p\tid=a\n>ws</p >",
    "<a/b/c>slashes</a>",
    "<a ==b>eq</a>",
    "<br/ ><br / ><p/>",
    "<scriptx>not script</scriptx>",
    "<script>never closed <p>",
    "<style>never closed",
    "<title>never closed &amp;",
    "<textarea>x</textareax>y</textarea>z",
    "<noembed>raw<p></noembed><noframes>raw2</noframes>after",
    "&#x1F600;&#128512;&#9731;",
    "<img alt='&lt;tag&gt; &amp;'>",
    "<img alt>",
    "<img alt=>",
    "<p>" + "x" * 50 + "&am" + "p;</p>",
    "end with amp &",
    "end with amp & ",
    "&" * 5,
    "<<p>>",
    "<p<p>>text",
    "<a\x00b>nul</a>",
    "<div\u00a0class=x>nbsp in tag</div>",
    "<ruby>漢<rt>kan</rt></ruby>",
]

VTT_CASES = [
    "WEBVTT\nKind: captions\n\nNOTE made by media_transcribe\n\n1\n00:00:01.000 --> 00:00:02.500 align:start\n"
    "<v Speaker>Hello</v> there\nsecond line\n\n01:00:03.000 --> 01:00:04.000\nGoodbye\n",
    "WEBVTT\r\n\r\n00:01.000 --> 00:02.000\r\nshort timing\r\n\r\n00:00:03,000 --> 00:00:04,000\r\ncomma\r\n",
    "WEBVTT\n\nSTYLE\n::cue { color: red }\n\nREGION\nid:r\n\n00:00.000 --> 00:01.000\nafter style\n",
    "WEBVTT\n\n00:00.000 -->00:01.000\nno space after arrow\n\n00:00.000-->00:01.000\nno spaces\n",
    "WEBVTT\n\n  00:00:00.000 --> 00:00:01.000  \n  indented  \n\n\n\n9:00:00.000 --> 9:00:01.000\none-digit hour\n",
    "WEBVTT\n\ncue-id\nnot timing\n00:00.000 --> 00:01.000\nwords\n<c.x>styled</c> <00:00:00.500>karaoke\n",
    "WEBVTT\n\n00:00.000 --> 00:01.000\n\n00:01.000 --> 00:02.000\nafter empty cue\n",
    "\ufeffWEBVTT\n\n00:00.000 --> 00:01.000\nbom\n",
    "WEBVTT\n \n00:00.000 --> 00:01.000\nblank line with space\n\u2003\n00:01.000 --> 00:02.000\nem space\n",
    "WEBVTT\n\n٠٠:٠١.٠٠٠ --> ٠٠:٠٢.٠٠٠\narabic digits\n",
    "WEBVTTX\n\n00:00.000 --> 00:01.000\nheader variant\n",
    "no header\n\n00:00.000 --> 00:01.000\nplain with timing\n",
    "WEBVTT\n\n00:00.000 --> 00:01.000\nline\x1cwith fs\x1dgs\n",
]

TOKENS = [
    "<p>", "</p>", "<div>", "</div>", "<br>", "<br/>", "<img alt='pic'>", "<img alt=\"a &amp; b\" src=x>",
    "<script>", "</script>", "<style>", "</style>", "<title>", "</title>", "<textarea>", "</textarea>",
    "<noscript>", "</noscript>", "<svg>", "</svg>", "<template>", "</template>", "<xmp>", "</xmp>",
    "<!--", "-->", "--!>", "<!", "<!DOCTYPE html>", "<![CDATA[", "]]>", "<?", "?>", "<", ">", "</", "/>",
    "&", "&amp;", "&amp", "&lt;", "&nbsp;", "&#", "&#x", "&#65;", "&#x41", "&notin;", "&noti", "&copy",
    ";", "=", "'", '"', " ", "  ", "\t", "\n", "\r\n", "\r", "\x0c", "\x0b", "\x1c", "\x85", "\u2028",
    "\u00a0", "\u3000", "a", "b", "word", "Zürich", "東京", "😀", "x=1", "alt=", "ALT", "<a ", "<A HREF=",
    "<li>", "<td>", "<h1>", "</H1>", "<P>", "<scr", "ipt>", "</scr", "<title", "</title ", "</style\t",
    "<p/", "<p ", "\x00", "<img ", "alt", "</a>", "<a b='c'd=e>", "<a b=\"\">", "-", "--", "/",
]  # fmt: skip


def random_html() -> str:
    return "".join(RNG.choice(TOKENS) for _ in range(RNG.randint(1, 60)))


VTT_TOKENS = [
    "WEBVTT", "\n", "\n\n", "\r\n", "\r\n\r\n", " ", "\t", "00:00:01.000 --> 00:00:02.000", "00:01.000 --> 00:02.000",
    "1:00:00,000 --> 1:00:01,000 align:start", "-->", "NOTE x", "STYLE", "REGION", "cue", "hello", "world",
    "<v A>", "</v>", "<b>", "</b>", "<", ">", "1", "12:", "00:", "\u2003", "\x1c", "\ufeff", "Привет",
]  # fmt: skip


def random_vtt() -> str:
    return "".join(RNG.choice(VTT_TOKENS) for _ in range(RNG.randint(1, 40)))


def searchable_case(mime: str, data: bytes | tuple[bytes, int, bytes]) -> dict[str, Any]:
    if isinstance(data, bytes):
        out = evtext.searchable_text(mime, data)
        return {"mime": mime, "data": b64(data), "text": out}
    unit, times, tail = data
    out = evtext.searchable_text(mime, unit * times + tail)
    return {
        "mime": mime,
        "repeat": b64(unit),
        "times": times,
        "tail": b64(tail),
        "text_sha256": None if out is None else hashlib.sha256(out.encode()).hexdigest(),
        "text_chars": None if out is None else len(out),
    }


def text_fixture() -> dict[str, Any]:
    html_inputs = HTML_CASES + [random_html() for _ in range(700)]
    vtt_inputs = VTT_CASES + [random_vtt() for _ in range(250)]
    # Large inputs are written as a unit repeated, then a tail, and large results by their digest.
    searchable: list[tuple[str, bytes | tuple[bytes, int, bytes]]] = [
        ("text/plain", "  Привет,\n\n\tмир  \n".encode()),
        ("image/png", b"\x89PNG text"),
        ("text/plain", b"abc\x00def"),
        ("text/plain", (b"a", evtext.MAX_TEXT_BYTES + 1, b"")),
        ("text/plain", (b"a", evtext.MAX_TEXT_BYTES, b"")),
        ("text/plain", b" \n "),
        ("text/plain", b"\xff\xfebad utf-8"),
        (
            "text/plain",
            b"ok \xe2\x82 cut \xf0\x9f\x98 short \xed\xa0\x80 surrogate \xc0\xaf overlong \xf4\x90\x80\x80",
        ),
        ("text/plain", b"\xef\xbb\xbf\xef\xbb\xbfdouble bom"),
        ("text/plain", (b"x", 9000, b"\x00 late nul")),
        ("text/plain", (b"x", 8191, b"\x00 nul at 8191")),
        ("text/plain", (b"x", 8192, b"\x00 nul at 8192")),
        ("text/plain", (b"y", 1_500_000, b"")),
        ("text/csv", b"a,b\n1,2\n"),
        ("text/vtt", VTT_CASES[0].encode()),
        ("text/plain", VTT_CASES[0].encode()),
        ("text/html", HTML_CASES[3].encode()),
        ("application/xhtml+xml", b"<html><body><p>x</p></body></html>"),
        ("application/json", b'{"a": 1}'),
        ("text/x-script.python", b"print('hi')\n"),
        ("text/html", b"WEBVTT\n\n00:00.000 --> 00:01.000\nvtt wins over html\n"),
        ("text/plain", ("é".encode(), 600_000, b"")),
        ("text/plain", (b"ab\n", 400_000, b"")),
        ("text/plain", (b" \t", 499_999, "😀".encode())),
    ]
    searchable += [("text/html", random_html().encode()) for _ in range(150)]
    searchable += [("text/vtt", random_vtt().encode()) for _ in range(60)]
    searchable += [
        (
            "text/plain",
            bytes(RNG.choice(b"ab \n\t\r\x0b\x0c\x1c\x85\xc2\xa0\xe2\x80\xa8\xff") for _ in range(80)),
        )
        for _ in range(100)
    ]
    return {
        "max_text_bytes": evtext.MAX_TEXT_BYTES,
        "max_text_chars": evtext.MAX_TEXT_CHARS,
        "html": [{"input": s, "text": evtext.html_text(s)} for s in html_inputs],
        "vtt": [{"input": s, "text": evtext.vtt_text(s)} for s in vtt_inputs],
        "searchable": [searchable_case(mime, data) for mime, data in searchable],
    }


# --- MIME ---------------------------------------------------------------------------------------


def png(w: int = 4, h: int = 4, mode: str = "RGB") -> bytes:
    buf = io.BytesIO()
    Image.new(mode, (w, h), (10, 120, 200) if mode == "RGB" else 128).save(buf, "PNG")
    return buf.getvalue()


def encoded(fmt: str, **kw: Any) -> bytes:
    buf = io.BytesIO()
    Image.new("RGB", (8, 8), (200, 30, 30)).save(buf, fmt, **kw)
    return buf.getvalue()


MIME_SAMPLES: list[tuple[str, bytes]] = [
    ("empty", b""),
    ("one byte", b"a"),
    ("png", png()),
    ("png truncated", png()[:40]),
    ("jpeg", encoded("JPEG", quality=80)),
    ("gif", encoded("GIF")),
    ("webp", encoded("WEBP")),
    ("bmp", encoded("BMP")),
    ("tiff", encoded("TIFF")),
    ("ico", encoded("ICO")),
    ("pdf", b"%PDF-1.4\n1 0 obj << /Type /Catalog >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF\n"),
    ("zip", bytes.fromhex("504b0304140000000000") + b"\x00" * 20 + b"a.txt" + b"hello"),
    ("gzip", bytes.fromhex("1f8b0800000000000003") + b"\x4b\x4c\x4a\x06\x00\xc2\x41\x24\x35\x03\x00\x00\x00"),
    ("mp4", b"\x00\x00\x00\x20ftypisom\x00\x00\x02\x00isomiso2avc1mp41" + b"\x00\x00\x00\x08free"),
    ("quicktime", b"\x00\x00\x00\x14ftypqt  \x00\x00\x00\x00qt  "),
    (
        "webm",
        bytes.fromhex("1a45dfa39f4286810142f7810142f2810442f381084282847765626d42878104428581021853806701"),
    ),
    ("mp3 id3", b"ID3\x03\x00\x00\x00\x00\x00\x0a" + b"\x00" * 10 + b"\xff\xfb\x90\x64" + b"\x00" * 40),
    (
        "wav",
        b"RIFF\x24\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x44\xac\x00\x00\x88\x58\x01\x00\x02\x00\x10\x00data\x00\x00\x00\x00",
    ),
    ("ogg", b"OggS\x00\x02" + b"\x00" * 20 + b"\x01vorbis" + b"\x00" * 20),
    ("html", b"<!DOCTYPE html>\n<html><head><title>x</title></head><body><p>hi</p></body></html>\n"),
    ("html fragment", b"<p>just a paragraph</p>\n"),
    ("xhtml", b'<?xml version="1.0"?>\n<html xmlns="http://www.w3.org/1999/xhtml"><body/></html>\n'),
    ("xml", b'<?xml version="1.0" encoding="UTF-8"?>\n<root><a>1</a></root>\n'),
    ("svg", b'<?xml version="1.0"?>\n<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"></svg>\n'),
    ("json", b'{"format": "heimdall.page_capture/1", "items": [1, 2, 3]}\n'),
    ("ascii", b"plain ascii text\nsecond line\n"),
    ("utf-8", "Zürich → 東京 😀\n".encode()),
    ("utf-16", "\ufeffhello utf16\n".encode("utf-16-le")),
    ("latin-1", "café résumé\n".encode("latin-1")),
    ("csv", b"name,count\nalpha,1\nbeta,2\n"),
    ("vtt", VTT_CASES[0].encode()),
    ("shell", b"#!/bin/sh\necho hi\n"),
    ("python", b"#!/usr/bin/env python3\nprint('hi')\n"),
    ("rtf", b"{\\rtf1\\ansi hello}\n"),
    ("sqlite", b"SQLite format 3\x00" + b"\x10\x00\x01\x01\x00\x40\x20\x20" + b"\x00" * 76),
    ("elf", b"\x7fELF\x02\x01\x01\x00" + b"\x00" * 8 + b"\x02\x00\x3e\x00\x01\x00\x00\x00" + b"\x00" * 40),
    ("pe", b"MZ\x90\x00" + b"\x00" * 60),
    ("binary noise", bytes(RNG.randrange(256) for _ in range(512))),
    ("nul padded text", b"text then\x00\x00\x00binary"),
    ("long text then binary", b"a" * 70000 + bytes(range(256)) * 4),
    ("email", b"From: a@example.org\nTo: b@example.org\nSubject: hi\n\nbody\n"),
    ("tar", b"a.txt".ljust(100, b"\x00") + b"0000644\x00" + b"\x00" * 149 + b"ustar\x0000" + b"\x00" * 247),
]


def mime_fixture() -> dict[str, Any]:
    out = []
    with tempfile.TemporaryDirectory() as tmp:
        for name, data in MIME_SAMPLES:
            path = Path(tmp) / "sample"
            path.write_bytes(data)
            out.append(
                {
                    "name": name,
                    "data": b64(data),
                    "from_bytes": service.sniff_mime_bytes(data),
                    "from_file": service.sniff_mime(path),
                }
            )
    return {"libmagic": magic.version(), "samples": out}


# --- HTTP ---------------------------------------------------------------------------------------

RANGES = [
    "bytes=0-0", "bytes=0-9", "bytes=5-", "bytes=-5", "bytes=-0", "bytes=-200", "bytes=0-999", "bytes=99-",
    "bytes=100-", "bytes=100-200", "bytes=50-10", "bytes=10-10", "bytes= 3 - 7 ", "BYTES=1-2", " bytes =1-2",
    "bytes=1-2,4-5", "bytes=4-5,1-2", "bytes=1-5,3-8", "bytes=1-2,3-4", "bytes=0-1,-3", "bytes=1-2, ,-,x,7",
    "bytes=,", "bytes=", "bytes", "items=0-1", "bytes=a-b", "bytes=1-b", "bytes=1--5", "bytes=+1-2",
    "bytes=1_0-2_0", "bytes=-", "bytes=0-1," * 99 + "2-3", "bytes=0-1," * 100 + "2-3", "bytes=5",
    "bytes=0-1\u00a0", "bytes=\u00850-1", "bytes=0-18446744073709551616", "bytes=18446744073709551616-",
    "bytes=-18446744073709551616", "bytes=1-1,1-1", "bytes=0-49,50-99", "bytes=98-,0-0", "=0-1", "bytes=0=1",
]  # fmt: skip


def parse_range(header: str, size: int) -> dict[str, Any]:
    try:
        ranges = FileResponse._parse_range_header(header, size)
    except MalformedRangeHeader as exc:
        return {"status": 400, "body": exc.content}
    except RangeNotSatisfiable as exc:
        return {"status": 416, "content_range": f"bytes */{exc.max_size}"}
    return {"status": 200, "ranges": [list(r) for r in ranges]}


NAMES = [
    "photo.jpg", "my photo.jpg", "Zürich.png", "東京.mp4", 'quote".txt', "semi;colon.txt", "a/b.txt",
    "tilde~_-.x", "percent%20.txt", "comma,.txt", "plus+.txt", "emoji😀.png", "tab\t.txt", "",
    "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
]  # fmt: skip


def disposition(name: str, kind: str) -> str:
    quoted = quote(name)
    if quoted != name:
        return f"{kind}; filename*=utf-8''{quoted}"
    return f'{kind}; filename="{name}"'


STAMPS = [
    (1766078487, 0, 0),
    (1766078487, 123456789, 5),
    (1766078487, 500000000, 1234567),
    (1766078487, 999999999, 1),
    (1700000000, 1, 42),
    (0, 0, 0),
    (2000000000, 250000000, 10 * 1024**3),
]


def stamp_fixture() -> list[dict[str, Any]]:
    out = []
    with tempfile.TemporaryDirectory() as tmp:
        for sec, nsec, size in STAMPS:
            path = Path(tmp) / "f"
            with path.open("wb") as fh:
                fh.truncate(size)
            os.utime(path, ns=(sec * 10**9 + nsec, sec * 10**9 + nsec))
            st = os.stat(path)
            mtime = str(st.st_mtime)
            out.append(
                {
                    "mtime_ns": st.st_mtime_ns,
                    "size": size,
                    "last_modified": formatdate(st.st_mtime, usegmt=True),
                    "etag": f'"{hashlib.md5((mtime + "-" + str(size)).encode()).hexdigest()}"',
                }
            )
    return out


def multipart_lengths() -> list[dict[str, Any]]:
    resp = FileResponse(__file__)
    out = []
    for ranges, size, ctype in [
        ([(0, 2), (5, 9)], 10, "image/png"),
        ([(0, 1), (10, 100), (1000, 10000)], 123456, "text/plain; charset=utf-8"),
    ]:
        boundary = "0123456789abcdef0123456789"
        length, gen = resp.generate_multipart(ranges, boundary, size, ctype)
        body = b"".join(gen(s, e) + b"x" * (e - s) + b"\r\n" for s, e in ranges) + f"--{boundary}--".encode()
        assert len(body) == length
        out.append(
            {"ranges": [list(r) for r in ranges], "size": size, "content_type": ctype, "boundary": boundary,
             "content_length": length, "first_part_header": gen(*ranges[0]).decode("latin-1")}
        )  # fmt: skip
    return out


class _Item:
    def __init__(self, captured_at: Any, sha256: str) -> None:
        self.captured_at = captured_at
        self.sha256 = sha256


def cursor_fixture() -> dict[str, Any]:
    from datetime import UTC, datetime, timedelta, timezone

    sha = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
    times = [
        datetime(2026, 12, 18, 17, 21, 27, tzinfo=UTC),
        datetime(2026, 12, 18, 17, 21, 27, 120, tzinfo=UTC),
        datetime(2026, 1, 2, 3, 4, 5, 999999, tzinfo=UTC),
    ]
    encoded_cursors = [
        {"captured_at": t.isoformat(), "sha256": sha, "cursor": routes._encode_cursor(_Item(t, sha))}
        for t in times
    ]  # type: ignore[arg-type]
    other = datetime(2026, 12, 18, 18, 21, 27, tzinfo=timezone(timedelta(hours=1)))
    decode_inputs = [c["cursor"] for c in encoded_cursors] + [
        base64.urlsafe_b64encode(json.dumps([other.isoformat(), sha]).encode()).decode(),
        base64.urlsafe_b64encode(json.dumps(["2026-12-18T17:21:27", sha]).encode()).decode(),
        base64.urlsafe_b64encode(json.dumps(["2026-12-18", 5]).encode()).decode(),
        base64.urlsafe_b64encode(json.dumps(["2026-12-18T17:21:27Z", "x"]).encode()).decode(),
        base64.urlsafe_b64encode(json.dumps(["nope", sha]).encode()).decode(),
        base64.urlsafe_b64encode(json.dumps([1, 2, 3]).encode()).decode(),
        base64.urlsafe_b64encode(json.dumps({"a": 1}).encode()).decode(),
        base64.urlsafe_b64encode(json.dumps("ab").encode()).decode(),
        base64.urlsafe_b64encode(b"not json").decode(),
        "!!!!",
        "",
        "abc",
    ]
    decoded = []
    for c in decode_inputs:
        try:
            ts, s = routes._decode_cursor(c)
            decoded.append(
                {"cursor": c, "captured_at": ts.isoformat(), "aware": ts.tzinfo is not None, "sha256": s}
            )
        except Exception as exc:
            decoded.append({"cursor": c, "error": getattr(exc, "detail", repr(exc))})
    return {"encode": encoded_cursors, "decode": decoded}


def http_fixture() -> dict[str, Any]:
    sizes = [1, 10, 100]
    return {
        "max_ranges": FileResponse.max_ranges,
        "ranges": [{"header": h, "size": n, **parse_range(h, n)} for n in sizes for h in RANGES],
        "multipart": multipart_lengths(),
        "content_disposition": [
            {"name": n, "kind": k, "header": disposition(n, k)}
            for n in NAMES
            for k in ("inline", "attachment")
        ],
        "stamps": stamp_fixture(),
        "cursors": cursor_fixture(),
    }


# --- the service against a database --------------------------------------------------------------

CASE_A = "01JA0000000000000000000CA1"
CASE_B = "01JA0000000000000000000CB2"


def picture(seed: int, size: int = 96) -> Image.Image:
    rng = np.random.default_rng(seed)
    small = rng.integers(0, 256, (8, 8, 3), dtype=np.uint8)
    return Image.fromarray(small).resize((size, size), Image.Resampling.BICUBIC)


def save(img: Image.Image, fmt: str = "PNG", **kw: Any) -> bytes:
    buf = io.BytesIO()
    img.save(buf, fmt, **kw)
    return buf.getvalue()


def scenario_ops() -> list[dict[str, Any]]:
    original = save(picture(1))
    near = save(picture(1).crop((3, 3, 96, 96)), "JPEG", quality=40)
    far = save(picture(1).crop((8, 8, 96, 96)))
    other = save(picture(2))
    copies = [save(picture(3).crop((i, i, 96, 96))) for i in range(4)]
    page = b"<html><head><title>Harbour</title></head><body><p>Grain&nbsp;terminal</p></body></html>"
    vtt = VTT_CASES[0].encode()
    upload = {"origin": "upload", "actor": "operator", "original_name": "photo.txt"}
    capture = {
        "origin": "capture",
        "actor": "adapter:capture_page",
        "source_url": "https://example.org/a",
        "original_name": "page.html",
        "adapter": "capture_page",
        "adapter_version": "1.2.0",
        "run_id": "01JA0000000000000000000RUN",
    }
    sha_original = hashlib.sha256(original).hexdigest()
    derived = {
        "origin": "derived",
        "actor": "system",
        "derived_from_sha256": sha_original,
        "transform": {"op": "crop", "box": [3, 3, 96, 96], "nested": {"q": 40, "ratio": 0.5}},
        "adapter": "media_crop",
    }
    ops: list[dict[str, Any]] = [
        {"op": "case", "id": CASE_A, "title": "Here"},
        {"op": "case", "id": CASE_B, "title": "Elsewhere"},
        {"op": "capture_bytes", "case": CASE_A, "data": b64(original), "provenance": upload},
        {"op": "capture_bytes", "case": CASE_A, "data": b64(original), "provenance": upload},
        {"op": "capture_bytes", "case": CASE_B, "data": b64(original), "provenance": {**upload, "original_name": None}},
        {"op": "capture_file", "case": CASE_B, "data": b64(near), "expected": "right", "provenance": derived},
        {"op": "capture_file", "case": CASE_B, "data": b64(far), "expected": None, "provenance": upload},
        {"op": "capture_file", "case": CASE_A, "data": b64(other), "expected": "0" * 64, "provenance": upload},
        {"op": "capture_bytes", "case": CASE_A, "data": b64(other), "provenance": upload},
        {"op": "capture_bytes", "case": CASE_A, "data": b64(page), "provenance": capture},
        {"op": "capture_file", "case": CASE_A, "data": b64(vtt), "expected": None, "provenance": {**upload, "original_name": "talk.vtt"}},
        {"op": "capture_bytes", "case": CASE_A, "data": b64(b"not an image"), "provenance": upload},
        {"op": "capture_bytes", "case": CASE_A, "data": b64(png()[:40]), "provenance": upload},
        {"op": "capture_bytes", "case": CASE_A, "data": b64(b""), "provenance": upload},
        {"op": "neardup", "case": CASE_A, "max_distance": 6, "per_item": 20},
        {"op": "neardup", "case": CASE_A, "max_distance": 0, "per_item": 20},
        {"op": "neardup", "case": CASE_A, "max_distance": 16, "per_item": 20},
        {"op": "neardup", "case": CASE_B, "max_distance": 6, "per_item": 1},
        {"op": "neardup", "case": CASE_A, "max_distance": 17, "per_item": 20},
        {"op": "neardup", "case": CASE_A, "max_distance": -1, "per_item": 20},
        {"op": "archive", "case": CASE_A, "sha": hashlib.sha256(page).hexdigest(), "service": "internet_archive",
         "entry": {"url": "https://web.archive.org/web/2026/https://example.org/a", "archived_at": "x"},
         "actor": "adapter:capture_page", "run_id": "01JA0000000000000000000RUN"},
        {"op": "archive", "case": CASE_A, "sha": hashlib.sha256(page).hexdigest(), "service": "archive_today",
         "entry": {"url": "https://archive.ph/AbCd1", "archived_at": None, "service": "overridden?"},
         "actor": "adapter:capture_page", "run_id": None},
        {"op": "archive", "case": CASE_A, "sha": hashlib.sha256(page).hexdigest(), "service": "internet_archive",
         "entry": {"url": "https://web.archive.org/web/2027/https://example.org/a"}, "actor": "operator", "run_id": None},
        {"op": "archive", "case": CASE_B, "sha": hashlib.sha256(page).hexdigest(), "service": "x", "entry": {},
         "actor": "operator", "run_id": None},
        {"op": "tombstone", "case": CASE_A, "sha": sha_original, "reason": "duplicate upload"},
        {"op": "tombstone", "case": CASE_A, "sha": sha_original, "reason": "again"},
        {"op": "neardup", "case": CASE_B, "max_distance": 6, "per_item": 20},
        {"op": "capture_bytes", "case": CASE_A, "data": b64(original), "provenance": {**upload, "original_name": "back.png"}},
        {"op": "tombstone", "case": CASE_B, "sha": hashlib.sha256(far).hexdigest(), "reason": "not relevant"},
        {"op": "archive", "case": CASE_B, "sha": hashlib.sha256(far).hexdigest(), "service": "x", "entry": {},
         "actor": "operator", "run_id": None},
        {"op": "tamper", "sha": hashlib.sha256(b"not an image").hexdigest(), "data": b64(b"tampered")},
        {"op": "tamper", "sha": hashlib.sha256(other).hexdigest(), "data": None},
        {"op": "verify_all"},
        {"op": "legacy_text", "case": CASE_B, "data": b64(page), "mime": "text/html", "original_name": "old.html"},
        {"op": "legacy_text", "case": CASE_B, "data": b64(b"old notes\n\n  kept"), "mime": "text/plain", "original_name": None},
        {"op": "legacy_text", "case": CASE_B, "data": b64(b"\x00binary"), "mime": "text/plain", "original_name": None},
        {"op": "legacy_text", "case": CASE_B, "data": b64(b"gone"), "mime": "text/plain", "original_name": None, "remove_blob": True},
        {"op": "legacy_text", "case": CASE_B, "data": b64(png()), "mime": "image/png", "original_name": None},
        {"op": "index_text", "limit": 2},
        {"op": "index_text", "limit": 500},
        {"op": "index_text", "limit": 500},
    ]  # fmt: skip
    for i, data in enumerate(copies):
        ops.append(
            {
                "op": "capture_bytes",
                "case": CASE_B,
                "data": b64(data),
                "provenance": {**upload, "original_name": f"copy{i}.png"},
            }
        )
    ops += [
        {"op": "neardup", "case": CASE_B, "max_distance": 16, "per_item": 2},
        {"op": "list", "case": CASE_A, "limit": 3},
        {"op": "list", "case": CASE_B, "limit": 50},
        {"op": "list", "case": CASE_B, "limit": 1},
    ]
    return ops


def provenance(p: dict[str, Any]) -> service.Provenance:
    return service.Provenance(**p)


async def run_scenario(db: Database, store: FilesystemBlobStore, ops: list[dict[str, Any]]) -> list[Any]:
    results: list[Any] = []
    for op in ops:
        kind = op["op"]
        async with db.session() as s, s.begin():
            if kind == "case":
                await s.execute(text('INSERT INTO core."case" (id, title) VALUES (:id, :title)'), op)
                results.append(None)
            elif kind == "capture_bytes":
                ref = await service.capture_bytes(
                    s,
                    store,
                    case_id=op["case"],
                    data=base64.b64decode(op["data"]),
                    provenance=provenance(op["provenance"]),
                )
                results.append(ref.model_dump())
            elif kind == "capture_file":
                data = base64.b64decode(op["data"])
                tmp = store.temp_path()
                tmp.write_bytes(data)
                expected = hashlib.sha256(data).hexdigest() if op["expected"] == "right" else op["expected"]
                try:
                    ref = await service.capture_file(
                        s, store, case_id=op["case"], path=tmp, provenance=provenance(op["provenance"]),
                        expected_sha256=expected,
                    )  # fmt: skip
                    results.append(ref.model_dump())
                except IntegrityError as exc:
                    results.append({"error": "integrity", "message": str(exc), "temp_left": tmp.exists()})
            elif kind == "archive":
                try:
                    await service.record_archive(
                        s, sha256=op["sha"], case_id=op["case"], service=op["service"], entry=op["entry"],
                        actor=op["actor"], run_id=op["run_id"],
                    )  # fmt: skip
                    results.append(None)
                except service.EvidenceNotFound:
                    results.append({"error": "not_found"})
            elif kind == "tombstone":
                try:
                    removed = await service.tombstone_delete(
                        s, store, sha256=op["sha"], case_id=op["case"], reason=op["reason"]
                    )
                    results.append({"blob_removed": removed})
                except service.EvidenceNotFound:
                    results.append({"error": "not_found"})
            elif kind == "tamper":
                p = store.path(op["sha"])
                if op["data"] is None:
                    p.unlink()
                else:
                    p.chmod(0o644)
                    p.write_bytes(base64.b64decode(op["data"]))
                results.append(None)
            elif kind == "verify_all":
                results.append([o.__dict__ for o in await service.verify_all(s, store)])
            elif kind == "neardup":
                try:
                    found = await neardup.find_for_case(
                        s, op["case"], max_distance=op["max_distance"], per_item=op["per_item"]
                    )
                    results.append(
                        [
                            {
                                "sha256": g.sha256,
                                "total": g.total,
                                "matches": [
                                    {k: v for k, v in m.__dict__.items() if k != "captured_at"}
                                    for m in g.matches
                                ],
                            }
                            for g in found
                        ]
                    )
                except ValueError as exc:
                    results.append({"error": str(exc)})
            elif kind == "legacy_text":
                data = base64.b64decode(op["data"])
                blob = store.put_bytes(data)
                if op.get("remove_blob"):
                    store.delete(blob.sha256)
                await s.execute(
                    text(
                        "INSERT INTO evidence.item (sha256, case_id, size, mime, original_name, captured_at, origin) "
                        "VALUES (:sha, :case, :size, :mime, :name, now(), 'upload')"
                    ),
                    {"sha": blob.sha256, "case": op["case"], "size": blob.size, "mime": op["mime"], "name": op["original_name"]},
                )  # fmt: skip
                results.append(None)
            elif kind == "index_text":
                results.append(await service.index_text(s, store, limit=op["limit"]))
            elif kind == "list":
                pages, before = [], None
                while True:
                    items = await service.list_items(s, op["case"], limit=op["limit"], before=before)
                    pages.append([i.sha256 for i in items])
                    if len(items) < op["limit"]:
                        break
                    before = (items[-1].captured_at, items[-1].sha256)
                results.append(pages)
            else:
                raise AssertionError(kind)
    return results


async def dump(db: Database, store: FilesystemBlobStore) -> dict[str, Any]:
    async with db.session() as s:
        items = await s.execute(
            text(
                "SELECT sha256, case_id, size, mime, original_name, source_url, origin, adapter, adapter_version, "
                "run_id, derived_from_sha256, transform::text AS transform, jsonb_typeof(transform) AS transform_type, "
                "archive_urls::text AS archive_urls, deleted_at IS NOT NULL AS deleted, tombstone_reason, "
                "phash::text AS phash_bits, text_content, text_extracted IS NOT NULL AS has_tsvector "
                "FROM evidence.item ORDER BY case_id, sha256"
            )
        )
        checks = await s.execute(
            text("SELECT sha256, ok, observed_sha256, detail FROM evidence.integrity_check ORDER BY id")
        )
        audits = await s.execute(
            text(
                "SELECT actor, action, case_id, subject_type, subject_id, details::text AS details "
                "FROM core.audit_log ORDER BY id"
            )
        )
        return {
            "items": [dict(r._mapping) for r in items],
            "integrity_checks": [dict(r._mapping) for r in checks],
            "audit": [dict(r._mapping) for r in audits],
            "blobs": sorted(p.name for p in (store.root / "sha256").rglob("*") if p.is_file()),
            "blob_modes": sorted({oct(p.stat().st_mode & 0o777) for p in (store.root / "sha256").rglob("*") if p.is_file()}),
            "temp_files": sorted(p.name for p in (store.root / "tmp").iterdir()),
        }  # fmt: skip


def scratch(url: str) -> str:
    from sqlalchemy.engine import make_url

    return make_url(url).set(database=SCRATCH).render_as_string(hide_password=False)


async def recreate_database() -> None:
    from sqlalchemy.ext.asyncio import create_async_engine

    engine = create_async_engine(SUPER_URL, isolation_level="AUTOCOMMIT")
    async with engine.connect() as conn:
        await conn.execute(text(f'DROP DATABASE IF EXISTS "{SCRATCH}" WITH (FORCE)'))
        await conn.execute(text(f'CREATE DATABASE "{SCRATCH}" OWNER heimdall'))
    await engine.dispose()
    engine = create_async_engine(scratch(SUPER_URL), isolation_level="AUTOCOMMIT")
    async with engine.connect() as conn:
        await conn.execute(text("CREATE EXTENSION IF NOT EXISTS postgis"))
        await conn.execute(text("CREATE EXTENSION IF NOT EXISTS pg_trgm"))
        await conn.execute(text(f'REVOKE ALL ON DATABASE "{SCRATCH}" FROM PUBLIC'))
        await conn.execute(text(f'GRANT CONNECT ON DATABASE "{SCRATCH}" TO heimdall_app'))
    await engine.dispose()


async def drop_database() -> None:
    from sqlalchemy.ext.asyncio import create_async_engine

    engine = create_async_engine(SUPER_URL, isolation_level="AUTOCOMMIT")
    async with engine.connect() as conn:
        await conn.execute(text(f'DROP DATABASE IF EXISTS "{SCRATCH}" WITH (FORCE)'))
    await engine.dispose()


async def scenario_fixture() -> dict[str, Any]:
    ops = scenario_ops()
    db = Database(scratch(APP_URL), pool_size=2)
    try:
        with tempfile.TemporaryDirectory() as tmp:
            store = FilesystemBlobStore(Path(tmp))
            results = await run_scenario(db, store, ops)
            state = await dump(db, store)
    finally:
        await db.dispose()
    return {"ops": ops, "results": results, "state": state}


# --- output -------------------------------------------------------------------------------------


def build() -> dict[Path, str]:
    files: dict[Path, Any] = {
        DATA / "html5_entities.json": dict(sorted(html5.items())),
        OUT / "text.json": text_fixture(),
        OUT / "mime.json": mime_fixture(),
        OUT / "http.json": http_fixture(),
    }
    asyncio.run(recreate_database())
    try:
        cfg = Config(str(ALEMBIC_INI))
        cfg.attributes["url"] = scratch(OWNER_URL)
        command.upgrade(cfg, "head")
        files[OUT / "scenario.json"] = asyncio.run(scenario_fixture())
    finally:
        asyncio.run(drop_database())
    assert html.unescape("&amp;") == "&"
    return {path: json.dumps(value, indent=1, ensure_ascii=False) + "\n" for path, value in files.items()}


# The Python of the backend image. `html.parser` and `html.entities` change between 3.12 patch
# releases, so the text fixtures are written and checked only on this one.
REFERENCE_PYTHON = (3, 12, 15)
PYTHON_BOUND = (DATA / "html5_entities.json", OUT / "text.json")


def main() -> int:
    on_reference = sys.version_info[:3] == REFERENCE_PYTHON
    files = build()
    if "--check" in sys.argv[1:]:
        if not on_reference:
            sys.stderr.write(
                f"Python {sys.version.split()[0]} is not the reference "
                f"{'.'.join(map(str, REFERENCE_PYTHON))}: text fixtures not checked\n"
            )
            files = {p: body for p, body in files.items() if p not in PYTHON_BOUND}
        stale = [p for p, body in files.items() if not p.exists() or p.read_text() != body]
        for p in stale:
            sys.stderr.write(
                f"{p} differs from what the Python reference gives; rerun {Path(__file__).name}\n"
            )
        return 1 if stale else 0
    if not on_reference:
        sys.stderr.write(f"run this on Python {'.'.join(map(str, REFERENCE_PYTHON))}, the backend image's\n")
        return 1
    for path, body in files.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(body)
        sys.stdout.write(f"wrote {path.relative_to(ROOT)}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
