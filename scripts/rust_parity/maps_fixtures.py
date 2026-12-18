"""Parity fixtures for the `heimdall-maps` crate (card R17, ADR-0043), written by the Python reference.

The Rust tests in `crates/heimdall-maps/tests/parity.rs` read what this writes and must agree with it:

- `pmtiles.json`: tile ids, headers, directories and `find_tile` as the `pmtiles` package (3.8.2)
  reads and writes them, and archives its `Writer` wrote (Rust writes the same bytes).
- `extract.json`: `maps.extract.extract` on those archives (and on a big one with leaf directories,
  rebuilt from a formula on both sides), `plan`, `_spans`, and `json.loads`/`json.dumps` on the
  metadata texts an archive can carry.
- `basemap.json`: `urljoin`, the build list filter, the glyph and sprite paths, and
  `maps.basemap.fetch_basemap` end to end against a made-up server (manifest, progress lines, URLs
  asked for, files written).
- `routes.json`: the map routes of `api/routes/mapping.py`, mounted on a small FastAPI app with the
  reference's problem handlers and catch-all, played against map directories the fixture describes.

Run it from the repository root with the backend's environment (`cd backend && uv sync --frozen`):

    PYTHONPATH=backend backend/.venv/bin/python scripts/rust_parity/maps_fixtures.py

Every value is made up, and a rerun writes the same files. `--check` writes nothing and fails when
the committed files differ.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import difflib
import gzip
import hashlib
import json
import os
import random
import sys
import tempfile
from pathlib import Path
from typing import Any
from urllib.parse import urljoin

import httpx
from fastapi import FastAPI, Response
from fastapi.exceptions import RequestValidationError
from heimdall.api import deps
from heimdall.api.problems import Problem, handle_http, handle_problem, handle_validation, problem_response
from heimdall.api.routes import mapping
from heimdall.core.config import Settings
from heimdall.core.errors import AdapterError, SourceUnavailable
from heimdall.core.tilemath import BBox, tiles_in_bbox
from heimdall.maps import basemap as bm
from heimdall.maps.basemap import MapPaths, fetch_basemap
from heimdall.maps.extract import ExtractError, _spans, extract, plan
from pmtiles.tile import (
    Compression,
    Entry,
    TileType,
    deserialize_directory,
    deserialize_header,
    find_tile,
    serialize_directory,
    serialize_header,
    tileid_to_zxy,
    zxy_to_tileid,
)
from pmtiles.writer import Writer
from starlette.exceptions import HTTPException as StarletteHTTPException
from starlette.testclient import TestClient

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates" / "heimdall-maps" / "tests" / "fixtures"
BERLIN = BBox(13.3, 52.45, 13.5, 52.55)
PNG = (
    b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89"
    b"\x00\x00\x00\rIDATx\x9cc\xf8\x0f\x00\x00\x01\x01\x00\x05\x18\xd8N\x00\x00\x00\x00IEND\xaeB`\x82"
)
JPEG = b"\xff\xd8\xff\xe0" + b"\x00" * 64


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode()


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def dump(value: Any) -> str:
    return json.dumps(value, indent=1, ensure_ascii=False) + "\n"


def exc_name(exc: BaseException) -> str:
    return type(exc).__name__


# ---------- pmtiles ----------


def tile_bytes(tid: int) -> bytes:
    """The content of a tile in the made-up archives (the Rust tests use the same formula)."""
    z, x, y = tileid_to_zxy(tid)
    if z >= 7 and (x + y) % 5 == 0:
        return b"ocean"
    return f"{z}/{x}/{y}".encode() * (1 + (x * 7 + y * 13) % 11)


def write_archive(tiles: list[tuple[int, bytes]], header: dict[str, Any], metadata_text: str) -> bytes:
    with tempfile.TemporaryFile() as fh:
        w = Writer(fh)
        for tid, data in tiles:
            w.write_tile(tid, data)
        w.finalize(dict(header), json.loads(metadata_text))
        fh.seek(0)
        return fh.read()


def header_input(tile_type: int = 1, tile_compression: int = 2, center: tuple[int, int, int] = (0, 0, 0)) -> dict:
    return {
        "tile_type": TileType(tile_type),
        "tile_compression": Compression(tile_compression),
        "min_lon_e7": -1800000000,
        "min_lat_e7": -850000000,
        "max_lon_e7": 1800000000,
        "max_lat_e7": 850000000,
        "center_zoom": center[2],
        "center_lon_e7": center[0],
        "center_lat_e7": center[1],
    }


def header_json(h: dict[str, Any]) -> dict[str, Any]:
    return {k: (v.value if hasattr(v, "value") else v) for k, v in h.items()}


def big_ids(max_zoom: int = 9) -> list[int]:
    ids = set(range(zxy_to_tileid(8, 0, 0)))
    margin = BBox(BERLIN.west - 3, BERLIN.south - 3, BERLIN.east + 3, BERLIN.north + 3)
    for z in range(8, max_zoom + 1):
        ids |= {zxy_to_tileid(z, x, y) for x, y in tiles_in_bbox(margin, z)}
    return sorted(ids)


BIG_META = '{"name": "test source", "vector_layers": []}'


def big_archive() -> bytes:
    data = write_archive([(t, tile_bytes(t)) for t in big_ids()], header_input(), BIG_META)
    assert deserialize_header(data[:127])["leaf_directory_length"] > 0
    return data


def small_sources() -> dict[str, dict[str, Any]]:
    """Archives small enough to store, each with the recipe the Rust writer rebuilds it from."""
    out: dict[str, dict[str, Any]] = {}

    def add(name: str, tiles: list[tuple[int, bytes]], header: dict, meta: str, patches=()) -> None:
        data = write_archive(tiles, header, meta)
        out[name] = {
            "tiles": [[t, b64(d)] for t, d in tiles],
            "header": header_json(header),
            "metadata": meta,
            "archive": b64(data),
            "patches": [[off, val.hex()] for off, val in patches],
        }

    z3 = [(t, tile_bytes(t)) for t in range(zxy_to_tileid(4, 0, 0))]
    z4 = [(t, tile_bytes(t)) for t in range(zxy_to_tileid(5, 0, 0))]
    add("z3", z3, header_input(), '{"name": "small", "attribution": "\\u00a9 \u00e9t\u00e9 \U0001f600", "f": 1.5e-07, "n": 123456789012345678901234567890, "nested": {"a": [true, false, null, -0.0, 1e+16]}, "name": "twice"}')
    add("z4-png", z4, header_input(2, 1, (123, 456, 3)), "{}")
    add("list-meta", z3, header_input(), "[1, 2, 3]")
    add("dup", [(t, b"same" if t % 3 else b"other") for t in range(zxy_to_tileid(4, 0, 0))], header_input(), '{"x": "\\ud800"}')
    add("unsorted", [(t, tile_bytes(t)) for t in [5, 1, 3, 2, 4, 0, 20, 7, 6]], header_input(), '{"a": 1}')
    sparse = [(t, tile_bytes(t)) for t in range(zxy_to_tileid(5, 0, 0)) if t % 7 in (0, 3) or t < 3]
    add("sparse", sparse, header_input(), '{"b": "c"}')
    add("only-z5", [(t, tile_bytes(t)) for t in range(zxy_to_tileid(5, 0, 0), zxy_to_tileid(5, 0, 0) + 40)], header_input(), "{}")
    hz = deserialize_header(write_archive(z3, header_input(), "{}")[:127])
    # Damaged copies of z3: metadata bytes that aren't gzip, no metadata, other directory compression,
    # spec version 2, an unknown tile type, a bad magic.
    zz = write_archive(z3, header_input(), '{"name": "small"}')
    hzz = deserialize_header(zz[:127])
    add("bad-meta", z3, header_input(), '{"name": "small"}', [(hzz["metadata_offset"], b"\x00" * 4)])
    no_meta = dict(hzz)
    no_meta["metadata_length"] = 0
    add("no-meta", z3, header_input(), '{"name": "small"}', [(0, serialize_header(no_meta))])
    add("brotli-dirs", z3, header_input(), "{}", [(97, bytes([3]))])
    add("v2", z3, header_input(), "{}", [(7, bytes([2]))])
    add("bad-type", z3, header_input(), "{}", [(99, bytes([9]))])
    add("bad-comp", z3, header_input(), "{}", [(98, bytes([7]))])
    add("bad-magic", z3, header_input(), "{}", [(0, b"PMTilez")])
    add("non-utf8-magic", z3, header_input(), "{}", [(0, b"\xffMTiles")])
    utf16 = dict(hz)
    meta16 = gzip.compress('{"k": "v\u00e9"}'.encode("utf-16"), mtime=0)
    utf16["metadata_length"] = len(meta16)
    base = write_archive(z3, header_input(), "{}")
    # the metadata blob of "{}" is replaced by a UTF-16 one; the leaves and tiles after it move, so
    # this one is stored as bytes only (no recipe) and read for its metadata alone
    raw = bytearray(base)
    start, end = hz["metadata_offset"], hz["metadata_offset"] + hz["metadata_length"]
    shift = len(meta16) - (end - start)
    utf16["leaf_directory_offset"] += shift
    utf16["tile_data_offset"] += shift
    new = serialize_header(utf16) + bytes(raw[127:start]) + meta16 + bytes(raw[end:])
    out["utf16-meta"] = {"archive": b64(new), "patches": []}
    return out


def pmtiles_fixture(rng: random.Random, small: dict[str, dict[str, Any]]) -> dict[str, Any]:
    ids = []
    for z in range(0, 32):
        n = 1 << z
        for x, y in [(0, 0), (n - 1, n - 1), (n - 1, 0), (0, n - 1)] + [
            (rng.randrange(n), rng.randrange(n)) for _ in range(4)
        ]:
            ids.append([z, x, y, zxy_to_tileid(z, x, y)])
    ids_back = [[t, list(tileid_to_zxy(t))] for t in [0, 1, 2, 4, 5, 21, 84, 85, 2**40, 2**62 - 7, 6148914691236517204]]
    bad_ids = [[3, 8, 0], [0, 1, 0], [32, 0, 0]]
    for z, x, y in bad_ids:
        try:
            zxy_to_tileid(z, x, y)
            raise AssertionError
        except (ValueError, OverflowError):
            pass
    dirs = []
    for n in [0, 1, 2, 5, 50, 300]:
        entries = []
        tid, off = rng.randrange(5), 0
        for _ in range(n):
            ln = rng.randrange(1, 5000)
            rl = rng.choice([0, 1, 1, 1, 3, 200])
            o = off if rng.random() < 0.7 else rng.randrange(0, 10**9)
            entries.append(Entry(tid, o, ln, rl))
            off = o + ln
            tid += rng.choice([1, 1, 2, 9, 1000, 2**33])
        raw = serialize_directory(entries)
        back = deserialize_directory(raw)
        probes = sorted({rng.randrange(0, tid + 10) for _ in range(30)} | {e.tile_id for e in entries[:5]})
        dirs.append(
            {
                "entries": [[e.tile_id, e.offset, e.length, e.run_length] for e in entries],
                "bytes": raw.hex(),
                "back": [[e.tile_id, e.offset, e.length, e.run_length] for e in back],
                "find": [[p, None if (f := find_tile(back, p)) is None else f.tile_id] for p in probes],
            }
        )
    headers = []
    for name, src in small.items():
        data = bytearray(base64.b64decode(src["archive"]))
        for off, val in src["patches"]:
            data[off : off + len(bytes.fromhex(val))] = bytes.fromhex(val)
        head = bytes(data[:127])
        try:
            h = header_json(deserialize_header(head))
            headers.append({"name": name, "bytes": head.hex(), "header": h, "again": serialize_header(deserialize_header(head)).hex()})
        except Exception as exc:  # noqa: BLE001
            headers.append({"name": name, "bytes": head.hex(), "error": exc_name(exc)})
    return {"ids": ids, "ids_back": ids_back, "bad_ids": bad_ids, "directories": dirs, "headers": headers, "sources": small}


# ---------- extract ----------


class MemoryReader:
    def __init__(self, data: bytes) -> None:
        self.data = data
        self.calls: list[tuple[int, int]] = []

    async def read(self, offset: int, length: int) -> bytes:
        self.calls.append((offset, length))
        return self.data[offset : offset + length]


def bbox_json(b: BBox | None) -> list[float] | None:
    return None if b is None else [b.west, b.south, b.east, b.north]


async def run_extract(data: bytes, opts: dict[str, Any]) -> dict[str, Any]:
    said: list[str] = []
    reader = MemoryReader(data)
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / "sub" / "basemap.pmtiles"
        bbox = None if opts["bbox"] is None else BBox(*opts["bbox"])
        extra = None if opts.get("extra") is None else json.loads(opts["extra"])
        try:
            stats = await extract(
                reader,
                out,
                world_zoom=opts["world_zoom"],
                bbox=bbox,
                max_zoom=opts["max_zoom"],
                max_tiles=opts["max_tiles"],
                extra_metadata=extra,
                progress=said.append,
            )
        except ExtractError as exc:
            return {"error": str(exc), "said": said, "exists": out.exists()}
        except Exception as exc:  # noqa: BLE001
            return {"raises": exc_name(exc), "said": said}
        written = out.read_bytes()
        return {
            "sha256": sha(written),
            "size": len(written),
            "said": said,
            "stats": {
                "tiles": stats.tiles,
                "unique": stats.unique,
                "bytes": stats.bytes,
                "requests": stats.requests,
                "min_zoom": stats.header["min_zoom"],
                "max_zoom": stats.header["max_zoom"],
                "center_zoom": stats.header["center_zoom"],
                "center_lon_e7": stats.header["center_lon_e7"],
                "center_lat_e7": stats.header["center_lat_e7"],
            },
            "calls": sorted([list(c) for c in reader.calls]),
            "metadata": json.dumps(json.loads(gzip.decompress(written[
                (h := deserialize_header(written[:127]))["metadata_offset"] : h["metadata_offset"] + h["metadata_length"]
            ]))),
        }


def patched(src: dict[str, Any]) -> bytes:
    data = bytearray(base64.b64decode(src["archive"]))
    for off, val in src["patches"]:
        v = bytes.fromhex(val)
        data[off : off + len(v)] = v
    return bytes(data)


def extract_fixture(rng: random.Random, small: dict[str, dict[str, Any]]) -> dict[str, Any]:
    big = big_archive()
    fiji = [177.0, -19.0, -178.0, -16.0]
    extra = '{"heimdall": {"source": "https://b.example.org/x.pmtiles", "bbox": [13.3, 52.45, 13.5, 52.55]}}'
    cases: list[dict[str, Any]] = []
    big_opts = [
        {"world_zoom": 4, "bbox": bbox_json(BERLIN), "max_zoom": 9, "max_tiles": 100_000, "extra": extra},
        {"world_zoom": 3, "bbox": None, "max_zoom": 15, "max_tiles": 1000},
        {"world_zoom": 2, "bbox": fiji, "max_zoom": 9, "max_tiles": 100_000},
        {"world_zoom": 6, "bbox": bbox_json(BERLIN), "max_zoom": 9, "max_tiles": 10},
        {"world_zoom": 0, "bbox": None, "max_zoom": 0, "max_tiles": 1},
        {"world_zoom": 7, "bbox": [13.0, 52.0, 14.0, 53.0], "max_zoom": 8, "max_tiles": 100_000, "extra": '{"name": "replaced"}'},
        {"world_zoom": 9, "bbox": None, "max_zoom": 3, "max_tiles": 400_000},
    ]
    for opts in big_opts:
        cases.append({"source": "big", "options": opts, "expect": asyncio.run(run_extract(big, opts))})
    small_opts = [
        {"world_zoom": 2, "bbox": None, "max_zoom": 2, "max_tiles": 99},
        {"world_zoom": 1, "bbox": [-10.0, 40.0, 10.0, 50.0], "max_zoom": 5, "max_tiles": 99, "extra": extra},
        {"world_zoom": 5, "bbox": None, "max_zoom": 5, "max_tiles": 1000},
    ]
    for name in small:
        for opts in small_opts:
            cases.append({"source": name, "options": opts, "expect": asyncio.run(run_extract(patched(small[name]), opts))})
    for junk in [b"", b"<html>", b"<html>" + b"x" * 200, b"PMTiles\x03" + b"\x00" * 100]:
        opts = {"world_zoom": 2, "bbox": None, "max_zoom": 2, "max_tiles": 99}
        cases.append({"source": "junk:" + b64(junk), "options": opts, "expect": asyncio.run(run_extract(junk, opts))})

    plans = []
    boxes = [None, bbox_json(BERLIN), fiji, [-10.0, 35.0, 30.0, 60.0], [-180.0, -85.0, 180.0, 85.0], [0.0, 0.0, 0.0001, 0.0001]]
    for _ in range(120):
        wz, mz, smz = rng.randrange(0, 12), rng.randrange(0, 22), rng.randrange(0, 16)
        box = rng.choice(boxes)
        limit = rng.choice([1, 100, 10_000, 100_000, 400_000, 10**7])
        try:
            p = plan(wz, None if box is None else BBox(*box), mz, source_max_zoom=smz, max_tiles=limit)
            plans.append({"args": [wz, box, mz, smz, limit], "plan": [p.world_zoom, p.max_zoom, p.tiles]})
        except ExtractError as exc:
            plans.append({"args": [wz, box, mz, smz, limit], "error": str(exc)})
    spans = []
    for _ in range(60):
        chunks, off = [], rng.randrange(0, 1000)
        for _ in range(rng.randrange(0, 30)):
            ln = rng.choice([1, 100, 5000, 70_000, 3_000_000])
            chunks.append((off, ln))
            off += ln + rng.choice([0, 0, 1, 1000, 65_536, 65_537, 300_000, 9_000_000])
        spans.append({"chunks": chunks, "spans": [[s, ln, [list(m) for m in mem]] for s, ln, mem in _spans(chunks)]})
    return {"big": {"sha256": sha(big), "size": len(big)}, "cases": cases, "plans": plans, "spans": spans, "json": json_cases()}


def json_cases() -> list[dict[str, Any]]:
    """`json.loads` of bytes and of text, then `json.dumps` with and without an indent."""
    texts = [
        "{}", "[]", '{"a": 1, "b": [1, 2.5, "x"], "a": 3}', '{"k": "\\u00e9\\ud83d\\ude00\\ud800 \\u007f\\u0001"}',
        "1e400", "-1e400", "NaN", "[Infinity, -Infinity]", "-0", "-0.0", "123456789012345678901234567890",
        "1.0", "1e16", "1e-5", "0.1", "[1,]", '{"a" 1}', "01", "1.", "1e", "-", "[1] x", ' \t\n {"a":\r\n[]} ',
        '"\\x"', '"a\nb"', "\ufeff{}", "true", "null", '{"a": {"b": {"c": [[], {}]}}}', '"\u00e9"', "[1e5, 2E-3, 3e+2]",
        "[" * 50 + "]" * 50, "{\"\": 0}",
    ]
    out = []
    for t in texts:
        for kind, raw in [("str", t), ("utf8", t.encode("utf-8", "surrogatepass")), ("utf8sig", b"\xef\xbb\xbf" + t.encode()),
                          ("utf16", t.encode("utf-16")), ("utf16le", t.encode("utf-16-le")), ("utf16be", t.encode("utf-16-be")),
                          ("utf32", t.encode("utf-32"))]:
            case: dict[str, Any] = {"kind": kind, "data": t if kind == "str" else b64(raw)}
            try:
                v = json.loads(raw)
                case["dumps"] = json.dumps(v)
                case["indent"] = json.dumps(v, indent=2)
            except RecursionError:
                case["error"] = "recursion"
            except ValueError:
                case["error"] = "value"
            out.append(case)
    out.append({"kind": "utf8", "data": b64(b"\xff\xfe\x00"), **_loads_kind(b"\xff\xfe\x00")})
    out.append({"kind": "utf8", "data": b64(b'{"a": "\xc3"}'), **_loads_kind(b'{"a": "\xc3"}')})
    return out


def _loads_kind(raw: bytes) -> dict[str, Any]:
    try:
        v = json.loads(raw)
        return {"dumps": json.dumps(v), "indent": json.dumps(v, indent=2)}
    except RecursionError:
        return {"error": "recursion"}
    except ValueError:
        return {"error": "value"}


# ---------- basemap ----------


def basemap_fixture() -> dict[str, Any]:
    joins = []
    for base in ["https://build.protomaps.com/", "https://b.example.org", "https://b.example.org/a/b?q=1#f",
                 "https://b.example.org//a//b/", "HTTPS://b.example.org/x/../y/", "foo://b/x/", "http://u:p@h:8080/a;p/b;q",
                 "  https://b.example.org/\tx/", "", "//h/x/", "/rel/dir/", "rel", "https://h/a/./b/../", "file:///tmp/x/"]:
        for name in ["20261217.pmtiles", "x"]:
            joins.append([base, name, urljoin(base, name)])
    builds = []
    bodies = [
        b'[{"key": "20261215.pmtiles", "version": "4.13.0"}, {"key": "20261217.pmtiles"}, {"key": "20261216.pmtiles"}, {"key": "../../etc/passwd"}]',
        b"[]", b"{}", b'"x"', b"3", b"null", b"[1, 2]", b"not json", b'[{"key": "2026121.pmtiles"}]',
        '[{"key": "\u0662\u0660\u0662\u0666\u0661\u0662\u0661\u0667.pmtiles"}, {"key": "20261217.pmtiles"}]'.encode(),
        b'[{"key": "20261217.pmtiles\\n"}, {"key": "20261218.PMTILES"}, {"key": 20261219}]',
        '[{"key": "20261217.pmtiles"}]'.encode("utf-16"), b'{"key": "20261217.pmtiles"}',
    ]
    for body in bodies:
        case: dict[str, Any] = {"body": b64(body)}
        try:
            case["build"] = _pick(body)
        except ExtractError as exc:
            case["error"] = str(exc)
        except Exception as exc:  # noqa: BLE001
            case["raises"] = exc_name(exc)
        builds.append(case)

    files = ["assets/fonts/A/0-255.pbf", "assets/fonts/Noto Sans Regular/0-255.pbf", "assets/fonts/B/256-511.pbf",
             "assets/fonts/B/65280-65535.pbf", "assets/sprites/dark.json", "assets/sprites/dark@2x.png", "secret.pbf",
             "assets/fonts/A/\u0660-\u0662\u0665\u0665.pbf"]
    glyph_cases = [["A", "0-255"], ["../..", "0-255"], ["A", "../../secret"], ["A", "1-256"], ["Noto Sans Regular,Arial Unicode MS", "0-255"],
                   ["Arial, Noto Sans Regular", "0-255"], ["Arial,\x1cNoto Sans Regular\x1f", "0-255"], ["B", "256-511"], ["B", "65280-65535"],
                   ["A", "0-255\n"], ["A\n", "0-255"], ["A", "00000-00255"], ["A", "000000-255"], ["A", "\u0660-\u0662\u0665\u0665"],
                   ["", "0-255"], [",A", "0-255"], ["A" * 65, "0-255"], ["A", "256-511"], ["C", "0-255"], ["B", "512-767"]]
    sprite_cases = [["dark", False, "json"], ["dark", True, "png"], ["dark", True, "json"], ["../x", False, "json"],
                    ["dark", False, "svg"], ["dark\n", False, "json"], ["light", False, "json"]]
    with tempfile.TemporaryDirectory() as tmp:
        paths = MapPaths(Path(tmp))
        for f in files:
            p = Path(tmp) / f
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(b"x")
        rel = lambda p: None if p is None else str(p.relative_to(tmp))  # noqa: E731
        glyphs = [[fs, r, rel(paths.glyph(fs, r))] for fs, r in glyph_cases]
        sprites = [[f, ret, e, rel(paths.sprite(f, ret, e))] for f, ret, e in sprite_cases]
    return {"urljoin": joins, "builds": builds, "files": files, "glyphs": glyphs, "sprites": sprites, "fetch": fetch_cases()}


def _pick(body: bytes) -> str:
    async def go() -> str:
        def handler(request: httpx.Request) -> httpx.Response:
            return httpx.Response(200, content=body)

        async with httpx.AsyncClient(transport=httpx.MockTransport(handler)) as client:
            return await bm.latest_build(client, "https://meta.example.org/builds.json")

    return asyncio.run(go())


def fake_server(archive: bytes, glyphs: dict[str, bytes], seen: list[str], ranges: bool = True):
    """The made-up server `fetch_basemap` talks to (the Rust test serves the same answers)."""

    def handler(request: httpx.Request) -> httpx.Response:
        url = str(request.url)
        seen.append(url)
        if url == "http://meta.example.org/builds.json":
            return httpx.Response(200, json=[{"key": "20261216.pmtiles"}, {"key": "20261217.pmtiles"}])
        if url == "http://meta.example.org/broken.json":
            return httpx.Response(503)
        if "/fonts/" in url:
            for suffix, body in glyphs.items():
                if url.endswith(suffix):
                    return httpx.Response(200, content=body)
            return httpx.Response(404)
        if url.endswith("/sprites/v4/dark.json"):
            return httpx.Response(200, content=b'{"icon": {"x": 0}}')
        if url.endswith("/sprites/v4/huge.png"):
            return httpx.Response(200, content=b"\x00" * 5_000_001)
        if "/sprites/" in url:
            return httpx.Response(404 if "light" in url else 200, content=PNG)
        if url.endswith(".pmtiles"):
            rng = request.headers.get("range")
            if not ranges or rng is None or "noranges" in url:
                return httpx.Response(200, content=archive)
            start, end = (int(v) for v in rng.removeprefix("bytes=").split("-"))
            return httpx.Response(206, content=archive[start : end + 1])
        return httpx.Response(404)

    return handler


GLYPHS = {"/fonts/Noto%20Sans%20Regular/0-255.pbf": b"glyphs", "/fonts/Noto%20Sans%20Regular/256-511.pbf": b"more"}


def fetch_settings(tmp: str, **env: str) -> Settings:
    base = {
        "HEIMDALL_EVIDENCE_DIR": str(Path(tmp) / "evidence"),
        "HEIMDALL_MAP__BUILDS_URL": "http://meta.example.org/builds.json",
        "HEIMDALL_MAP__BUILD_BASE_URL": "http://build.example.org/",
        "HEIMDALL_MAP__ASSETS_URL": "http://assets.example.org/main/",
        "HEIMDALL_MAP__FONTSTACKS": '["Noto Sans Regular", "Noto Sans Bold"]',
    }
    base.update(env)
    old = {k: os.environ.get(k) for k in base}
    os.environ.update(base)
    try:
        return Settings()
    finally:
        for k, v in old.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v


def fetch_cases() -> list[dict[str, Any]]:
    big = big_archive()
    cases = [
        {"env": {}, "options": {"url": None, "bbox": bbox_json(BERLIN), "world_zoom": 3, "max_zoom": 8, "assets": True}},
        {"env": {"HEIMDALL_MAP__SPRITES": '["dark", "huge"]'}, "options": {"url": None, "bbox": None, "world_zoom": 2, "max_zoom": None, "assets": True}},
        {"env": {}, "options": {"url": "http://other.example.org/planet/v4.pmtiles", "bbox": None, "world_zoom": 1, "max_zoom": None, "assets": False}},
        {"env": {}, "options": {"url": "http://other.example.org/noranges.pmtiles", "bbox": None, "world_zoom": 1, "max_zoom": None, "assets": False}},
        {"env": {}, "options": {"url": "http://minio:9000/planet.pmtiles", "bbox": None, "world_zoom": 1, "max_zoom": None, "assets": False}},
        {"env": {"HEIMDALL_MAP__FONTSTACKS": '["Bad/Name"]'}, "options": {"url": None, "bbox": None, "world_zoom": 1, "max_zoom": None, "assets": True}},
        {"env": {"HEIMDALL_MAP__BUILDS_URL": "http://meta.example.org/broken.json"}, "options": {"url": None, "bbox": None, "world_zoom": 1, "max_zoom": None, "assets": False}},
        {"env": {"HEIMDALL_MAP__MAX_TILES": "50"}, "options": {"url": None, "bbox": None, "world_zoom": 6, "max_zoom": None, "assets": False}},
    ]
    for case in cases:
        with tempfile.TemporaryDirectory() as tmp:
            settings = fetch_settings(tmp, **case["env"])
            seen: list[str] = []
            said: list[str] = []
            opts = case["options"]

            async def go() -> dict[str, Any]:
                async with httpx.AsyncClient(transport=httpx.MockTransport(fake_server(big, GLYPHS, seen))) as client:
                    return await fetch_basemap(
                        settings,
                        url=opts["url"],
                        bbox=None if opts["bbox"] is None else BBox(*opts["bbox"]),
                        world_zoom=opts["world_zoom"],
                        max_zoom=opts["max_zoom"],
                        assets=opts["assets"],
                        progress=said.append,
                        client=client,
                    )

            expect: dict[str, Any] = {}
            # The retries on a 503 wait 1 + 2 + 4 s; the Rust test waits the same.
            try:
                manifest = asyncio.run(go())
                text = MapPaths.of(settings).manifest.read_text()
                expect["manifest"] = text.replace(manifest["fetched_at"], "<fetched_at>")
            except ExtractError as exc:
                expect["error"] = ["ExtractError", str(exc)]
            except AdapterError as exc:
                expect["error"] = [exc.error_class, str(exc)]
            except ValueError as exc:
                expect["error"] = ["ValueError", str(exc)]
            root = MapPaths.of(settings).root
            # What a failed run leaves behind depends on timing (gather raises while the other
            # downloads still run), so only a finished run lists its files; the Rust test checks
            # files only for those.
            expect["files"] = [] if "error" in expect else sorted(
                [str(p.relative_to(root)), sha(p.read_bytes()) if p.name != "basemap.json" else None]
                for p in root.rglob("*")
                if p.is_file()
            ) if root.exists() else []
            expect["said"] = said
            counts: dict[str, int] = {}
            for u in seen:
                counts[u] = counts.get(u, 0) + 1
            expect["seen"] = sorted([u, n] for u, n in counts.items())
            case["expect"] = expect
    return cases


# ---------- routes ----------


class FakeTiles:
    """Stands in for the worker: per request, writes the tile, marks it absent, or fails."""

    def __init__(self, cache_root: Path) -> None:
        from heimdall.maps.tiles import TileCache

        self.cache = TileCache(cache_root)
        self.outcome = "ok"
        self.calls: list[list[Any]] = []

    async def request(self, source: str, z: int, x: int, y: int, *, timeout_s: float) -> bool:
        self.calls.append([source, z, x, y, timeout_s])
        if self.outcome == "ok":
            self.cache.put(source, z, x, y, JPEG)
            return True
        if self.outcome == "absent":
            self.cache.put_absent(source, z, x, y)
            return False
        if self.outcome == "nothing":
            return True
        if self.outcome == "timeout":
            raise TimeoutError
        if self.outcome == "error":
            raise SourceUnavailable("imagery sat: HTTP 502")
        raise RuntimeError("worker crashed")


def mini_app(settings: Settings, tiles: FakeTiles) -> FastAPI:
    app = FastAPI()
    app.add_exception_handler(Problem, handle_problem)
    app.add_exception_handler(RequestValidationError, handle_validation)
    app.add_exception_handler(StarletteHTTPException, handle_http)
    app.include_router(mapping.router, prefix="/api")

    @app.api_route("/api/{path:path}", methods=["GET", "POST", "PUT", "PATCH", "DELETE"], include_in_schema=False)
    async def api_not_found(path: str) -> Response:
        return problem_response(404, f"no API route /api/{path}")

    class St:
        pass

    st = St()
    st.settings = settings  # type: ignore[attr-defined]
    st.tiles = tiles  # type: ignore[attr-defined]
    app.state.heimdall = st
    app.dependency_overrides[deps.current_operator] = lambda: None
    return app


KEEP_HEADERS = ("content-type", "content-length", "cache-control", "accept-ranges", "content-range", "content-disposition")

IMAGERY = (
    '{"aerial": {"url": "https://tiles.example.org/{z}/{y}/{x}.jpg", "route": "direct", "max_zoom": 18, "min_zoom": 2,'
    ' "title": "Aerial \u00e9", "attribution": "Example \\"imagery\\"", "refresh_days": 1},'
    ' "bad name": {"url": "https://x.example.org/{z}/{x}/{y}"},'
    ' "noxyz": {"url": "https://x.example.org/{z}/{x}"},'
    ' "sat": {"url": "https://tiles.example.org/{z}/{y}/{x}.jpg", "route": "direct", "max_zoom": 18},'
    ' "terrain": {"url": "https://dem.example.org/{z}/{x}/{y}.png", "max_zoom": 15, "encoding": "terrarium"}}'
)


def write_layout(root: Path, layout: list[list[Any]]) -> None:
    for entry in layout:
        kind, rel = entry[0], entry[1]
        p = root / rel
        if kind == "dir":
            p.mkdir(parents=True, exist_ok=True)
            continue
        p.parent.mkdir(parents=True, exist_ok=True)
        if kind == "archive":
            p.write_bytes(base64.b64decode(entry[2]))
        else:
            p.write_bytes(base64.b64decode(entry[2]))


def routes_fixture(small: dict[str, dict[str, Any]]) -> dict[str, Any]:
    archive = small["z3"]["archive"]
    centred = base64.b64decode(small["z4-png"]["archive"])
    manifests = [
        None,
        '{"build": "20261217.pmtiles", "fetched_at": "2026-12-17T10:00:00+00:00", "bbox": [13.3, 52.45, 13.5, 52.55]}',
        '{"build": null, "bbox": [1, 2, 3]}',
        '{"bbox": ["13.3", " 1e1 ", "inf", "-0"]}',
        '{"bbox": [true, false, 1, 2]}',
        '{"bbox": ["abc", 1, 2, 3]}',
        '{"bbox": [null, 1, 2, 3]}',
        '{"bbox": [1e400, 1, 2, 3]}',
        '{"bbox": [123456789012345678901234567890, 1, 2, 3]}',
        '{"bbox": [1, 2, 3, 4], "bbox": [5, 6, 7, 8]}',
        '{"build": 20261217}',
        '{"fetched_at": ["x"]}',
        '{"build": "\\ud800"}',
        '{"build": "caf\u00e9 \\"q\\" \\u0001"}',
        "[1, 2]",
        '"just text"',
        "null",
        "not json",
        "\ufeff{}",
        '{"bbox": [1.5e-07, 1e16, 0.00001, 123456789.123]}',
    ]
    worlds: list[dict[str, Any]] = []
    for i, m in enumerate(manifests):
        layout: list[list[Any]] = [["file", "basemap.pmtiles", archive]]
        if m is not None:
            layout.append(["file", "basemap.json", b64(m.encode("utf-8", "surrogatepass"))])
        if i == 1:
            layout += [["file", "assets/fonts/Noto Sans Regular/0-255.pbf", b64(b"glyphs")],
                       ["file", "assets/sprites/dark.json", b64(b'{"a": {}}')], ["file", "assets/sprites/dark@2x.png", b64(PNG)],
                       ["file", "assets/sprites/light.json", b64(b"{}")], ["file", "assets/sprites/.json", b64(b"{}")],
                       ["dir", "assets/sprites/folder.json"], ["file", "assets/sprites/x@y.json", b64(b"{}")]]
        if i == 2:
            layout += [["dir", "assets/fonts"], ["dir", "assets/sprites"]]
        if i == 3:
            layout += [["dir", "assets/fonts/empty"]]
        worlds.append({"layout": layout, "requests": [{"path": "/api/map/config"}]})
    worlds.append({"layout": [], "requests": [{"path": "/api/map/config"}, {"path": "/api/map/basemap.pmtiles"}]})
    worlds.append({"layout": [["file", "basemap.pmtiles", b64(b"not pmtiles at all" * 10)]], "requests": [{"path": "/api/map/config"}]})
    worlds.append({"layout": [["file", "basemap.pmtiles", b64(b"PMTiles\x03")]], "requests": [{"path": "/api/map/config"}]})
    worlds.append({"layout": [["dir", "basemap.pmtiles"]], "requests": [{"path": "/api/map/config"}, {"path": "/api/map/basemap.pmtiles"}]})
    worlds.append({"layout": [["file", "basemap.pmtiles", b64(centred)], ["dir", "basemap.json"]], "requests": [{"path": "/api/map/config"}]})
    assets = [
        ["file", "basemap.pmtiles", archive],
        ["file", "assets/fonts/Noto Sans Regular/0-255.pbf", b64(b"glyphs")],
        ["file", "assets/fonts/Noto Sans Regular/256-511.pbf", b64(b"more glyphs")],
        ["file", "assets/sprites/dark.json", b64(b'{"a": {}}')],
        ["file", "assets/sprites/dark@2x.png", b64(PNG)],
        ["file", "assets/sprites/light.png", b64(PNG)],
    ]
    asset_requests = [
        {"path": "/api/map/basemap.pmtiles", "headers": {"Range": "bytes=0-126"}},
        {"path": "/api/map/basemap.pmtiles", "headers": {"Range": "bytes=100-"}},
        {"path": "/api/map/basemap.pmtiles", "headers": {"Range": "bytes=-10"}},
        {"path": "/api/map/basemap.pmtiles", "headers": {"Range": "bytes=999999-"}},
        {"path": "/api/map/basemap.pmtiles", "headers": {"Range": "items=0-1"}},
        {"path": "/api/map/basemap.pmtiles"},
        {"path": "/api/map/basemap.pmtiles%0A"},
        {"path": "/api/map/config%0A"},
        {"path": "/api/map/other"},
        {"path": "/api/map/fonts/Noto%20Sans%20Regular,Arial%20Unicode%20MS%20Regular/0-255.pbf"},
        {"path": "/api/map/fonts/Noto%20Sans%20Regular/256-511.pbf"},
        {"path": "/api/map/fonts/Noto%20Sans%20Regular/512-767.pbf"},
        {"path": "/api/map/fonts/..%2F..%2Fbasemap/0-255.pbf"},
        {"path": "/api/map/fonts/Noto%20Sans%20Regular/..%2Fx.pbf"},
        {"path": "/api/map/fonts/Noto%20Sans%20Regular/0-255.pbf%0A"},
        {"path": "/api/map/fonts/Noto%20Sans%20Regular/0-255.pbf.pbf"},
        {"path": "/api/map/fonts/Noto%20Sans%20Regular/0-255.txt"},
        {"path": "/api/map/fonts/Noto%20Sans%20Regular/.pbf"},
        {"path": "/api/map/fonts/%20Noto%20Sans%20Regular%20/0-255.pbf"},
        {"path": "/api/map/sprites/dark.json"},
        {"path": "/api/map/sprites/dark@2x.png"},
        {"path": "/api/map/sprites/dark.svg"},
        {"path": "/api/map/sprites/..%2Fbasemap.json"},
        {"path": "/api/map/sprites/dark.json%0A"},
        {"path": "/api/map/sprites/light.png"},
        {"path": "/api/map/sprites/light.json"},
        {"path": "/api/map/sprites/dark@2x.json"},
        {"path": "/api/map/fonts//0-255.pbf"},
    ]
    worlds.append({"layout": assets, "requests": asset_requests})
    tile_requests = [
        {"path": "/api/map/tiles/sat/3/1/2", "outcome": "ok"},
        {"path": "/api/map/tiles/sat/3/1/2", "outcome": "error"},
        {"path": "/api/map/tiles/sat/3/1/3", "outcome": "absent"},
        {"path": "/api/map/tiles/sat/3/1/3", "outcome": "error"},
        {"path": "/api/map/tiles/sat/3/1/4", "outcome": "timeout"},
        {"path": "/api/map/tiles/sat/3/1/5", "outcome": "error"},
        {"path": "/api/map/tiles/sat/3/1/6", "outcome": "crash"},
        {"path": "/api/map/tiles/sat/3/1/7", "outcome": "nothing"},
        {"path": "/api/map/tiles/nope/3/1/2"},
        {"path": "/api/map/tiles/sat/19/1/2"},
        {"path": "/api/map/tiles/sat/3/8/2"},
        {"path": "/api/map/tiles/..%2F..%2Fx/3/1/2"},
        {"path": "/api/map/tiles/nowhere/a/b/c"},
        {"path": "/api/map/tiles/sat/25/0/0"},
        {"path": "/api/map/tiles/sat/-1/0/0"},
        {"path": "/api/map/tiles/sat/3/16777217/0"},
        {"path": "/api/map/tiles/sat/3.0/1/1", "outcome": "ok"},
        {"path": "/api/map/tiles/sat/%203%20/1/0", "outcome": "ok"},
        {"path": "/api/map/tiles/sat/3/1/0%0A", "outcome": "ok"},
        {"path": "/api/map/tiles/aerial/1/0/0"},
        {"path": "/api/map/tiles/aerial/2/0/0", "outcome": "ok"},
        {"path": "/api/map/tiles/aerial/2/0/0", "outcome": "error"},
        {"path": "/api/map/tiles/terrain/2/0/0", "outcome": "ok"},
        {"path": "/api/map/tiles/bad%20name/2/0/0"},
        {"path": "/api/map/tiles/it's/2/0/0"},
        {"path": "/api/map/tiles/noxyz/2/0/0", "outcome": "ok"},
        {"path": "/api/map/tiles/sat%0A/2/0/0"},
        {"path": "/api/map/tiles/sat/2/0/1", "outcome": "garbage"},
        {"path": "/api/map/tiles/sat/3/7/7", "outcome": "stale-ok"},
        {"path": "/api/map/tiles/sat//1/2"},
        {"path": "/api/map/tiles//3/1/2"},
    ]
    worlds.append({"layout": [["file", "tiles/sat/2/0/1", b64(b"<html>not an image</html>")],
                              ["file", "tiles/sat/3/7/7", b64(PNG)]], "requests": tile_requests, "stale": ["tiles/sat/3/7/7"]})
    worlds.append({"layout": [], "imagery": "{}", "requests": [{"path": "/api/map/config"}]})

    for w in worlds:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "map"
            root.mkdir()
            write_layout(root, w["layout"])
            for rel in w.get("stale", []):
                os.utime(root / rel, (1_000_000, 1_000_000))
            imagery = w.get("imagery", IMAGERY)
            settings = Settings(_env_file=None, map={"dir": root, "imagery": json.loads(imagery), "tile_wait_s": 7.5})
            w["imagery"] = imagery
            tiles = FakeTiles(root / "tiles")
            client = TestClient(mini_app(settings, tiles), raise_server_exceptions=False)
            for req in w["requests"]:
                tiles.outcome = req.get("outcome", "ok").removeprefix("stale-")
                if tiles.outcome == "garbage":
                    tiles.outcome = "nothing"
                before = len(tiles.calls)
                r = client.get(req["path"], headers=req.get("headers", {}))
                body = r.content
                try:
                    parsed = json.loads(body) if r.headers.get("content-type", "").startswith(("application/json", "application/problem+json")) else None
                except ValueError:
                    parsed = None
                req["expect"] = {
                    "status": r.status_code,
                    "headers": sorted([k, v] for k, v in r.headers.items() if k in KEEP_HEADERS),
                    "body": b64(body),
                    "json": parsed,
                    "asked": tiles.calls[before:],
                }
    return {"worlds": worlds}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--out", type=Path, default=OUT)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    small = small_sources()
    files = {
        "pmtiles.json": dump(pmtiles_fixture(random.Random(args.seed), small)),  # noqa: S311
        "extract.json": dump(extract_fixture(random.Random(args.seed + 1), small)),  # noqa: S311
        "basemap.json": dump(basemap_fixture()),
        "routes.json": dump(routes_fixture(small)),
    }
    if args.check:
        failed = False
        for name, content in files.items():
            current = (args.out / name).read_text() if (args.out / name).exists() else ""
            if current != content:
                failed = True
                sys.stdout.writelines(
                    list(difflib.unified_diff(current.splitlines(True), content.splitlines(True), name, name))[:40]
                )
        return 1 if failed else 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, content in files.items():
        (args.out / name).write_text(content)
    return 0


if __name__ == "__main__":
    sys.exit(main())
