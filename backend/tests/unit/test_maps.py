"""The map (MG.4, GEO-003 part): tile maths, PMTiles extracts over range requests, basemap fetch,
the imagery tile cache and the asset paths the API serves. No network: httpx MockTransport."""

from __future__ import annotations

import gzip
import json
import time
from pathlib import Path

import httpx
import pytest
from pmtiles.reader import MmapSource, Reader, all_tiles
from pmtiles.tile import Compression, TileType, tileid_to_zxy, zxy_to_tileid
from pmtiles.writer import Writer

from heimdall.core.config import ImagerySource, Settings
from heimdall.core.tilemath import BBox, lonlat_to_tile, tile_bounds, tile_count, tiles_in_bbox, valid_tile
from heimdall.maps.basemap import HttpRangeReader, MapPaths, basemap_info, fetch_basemap, latest_build
from heimdall.maps.extract import ExtractError, extract, plan
from heimdall.maps.tiles import TileCache, check_source, sniff_image, tile_url

PNG = (
    b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89"
    b"\x00\x00\x00\rIDATx\x9cc\xf8\x0f\x00\x00\x01\x01\x00\x05\x18\xd8N\x00\x00\x00\x00IEND\xaeB`\x82"
)
BERLIN = BBox(13.3, 52.45, 13.5, 52.55)


# ---------- tile maths ----------


def test_lonlat_to_tile_known_values() -> None:
    assert lonlat_to_tile(0, 0, 0) == (0, 0)
    assert lonlat_to_tile(13.4, 52.52, 10) == (550, 335)  # Berlin
    assert lonlat_to_tile(-180, 85.06, 3) == (0, 0)
    assert lonlat_to_tile(180, -85.06, 3) == (7, 7)  # clamped into the square


def test_tile_bounds_round_trip() -> None:
    b = tile_bounds(10, 550, 335)
    assert b.west <= 13.4 <= b.east and b.south <= 52.52 <= b.north
    assert tile_bounds(0, 0, 0).north == pytest.approx(85.0511, abs=1e-3)


def test_tiles_in_bbox_and_antimeridian() -> None:
    assert tile_count(BERLIN, 10) == len(list(tiles_in_bbox(BERLIN, 10)))
    fiji = BBox(177.0, -19.0, -178.0, -16.0)  # crosses 180°
    xs = {x for x, _ in tiles_in_bbox(fiji, 6)}
    assert 0 in xs and 63 in xs and 32 not in xs


def test_bbox_parse_rejects_nonsense() -> None:
    assert BBox.parse("13.3,52.45,13.5,52.55") == BERLIN
    for bad in ("1,2,3", "a,b,c,d", "0,10,1,5", "0,0,200,1"):
        with pytest.raises(ValueError, match="bbox"):
            BBox.parse(bad)


def test_valid_tile() -> None:
    assert (
        valid_tile(3, 7, 7)
        and not valid_tile(3, 8, 0)
        and not valid_tile(-1, 0, 0)
        and not valid_tile(25, 0, 0)
    )


# ---------- PMTiles extracts ----------


def _tile_bytes(tid: int) -> bytes:
    z, x, y = tileid_to_zxy(tid)
    if z >= 7 and (x + y) % 5 == 0:
        return b"ocean"  # repeated content, like real oceans (run-length and dedup in the archive)
    return gzip.compress(f"{z}/{x}/{y}".encode() * (1 + (x * 7 + y * 13) % 11), mtime=0)


def build_source(path: Path, max_zoom: int = 9, detail: BBox = BERLIN) -> set[int]:
    """A source archive: every tile to z5, then the Berlin bbox (plus a margin) down to `max_zoom`.
    Enough entries that the writer needs leaf directories."""
    ids = set(range(zxy_to_tileid(8, 0, 0)))  # the whole world to z7
    margin = BBox(detail.west - 3, detail.south - 3, detail.east + 3, detail.north + 3)
    for z in range(8, max_zoom + 1):
        ids |= {zxy_to_tileid(z, x, y) for x, y in tiles_in_bbox(margin, z)}
    with path.open("wb") as fh:
        w = Writer(fh)
        for tid in sorted(ids):
            w.write_tile(tid, _tile_bytes(tid))
        w.finalize(
            {
                "tile_type": TileType.MVT,
                "tile_compression": Compression.GZIP,
                "min_lon_e7": -1800000000,
                "min_lat_e7": -850000000,
                "max_lon_e7": 1800000000,
                "max_lat_e7": 850000000,
                "center_zoom": 0,
                "center_lon_e7": 0,
                "center_lat_e7": 0,
            },
            {"name": "test source", "vector_layers": []},
        )
    return ids


class MemoryReader:
    def __init__(self, data: bytes) -> None:
        self.data = data
        self.calls: list[tuple[int, int]] = []

    async def read(self, offset: int, length: int) -> bytes:
        self.calls.append((offset, length))
        return self.data[offset : offset + length]


def _read_all(path: Path) -> dict[tuple[int, int, int], bytes]:
    with path.open("rb") as fh:
        return dict(all_tiles(MmapSource(fh)))


@pytest.fixture(scope="module")
def source(tmp_path_factory: pytest.TempPathFactory) -> tuple[bytes, set[int]]:
    path = tmp_path_factory.mktemp("src") / "planet.pmtiles"
    ids = build_source(path)
    with path.open("rb") as fh:
        header = Reader(MmapSource(fh)).header()
    assert header["leaf_directory_length"] > 0  # the test exercises leaf directories
    return path.read_bytes(), ids


async def test_extract_world_plus_bbox(tmp_path: Path, source: tuple[bytes, set[int]]) -> None:
    data, _ids = source
    reader = MemoryReader(data)
    out = tmp_path / "basemap.pmtiles"
    stats = await extract(reader, out, world_zoom=4, bbox=BERLIN, max_zoom=9, max_tiles=100_000)
    got = _read_all(out)
    want = {tileid_to_zxy(t) for t in range(zxy_to_tileid(5, 0, 0))}
    for z in range(5, 10):
        want |= {(z, x, y) for x, y in tiles_in_bbox(BERLIN, z)}
    assert set(got) == want
    assert all(got[zxy] == _tile_bytes(zxy_to_tileid(*zxy)) for zxy in got)  # bytes copied as they were
    assert stats.tiles == len(want) and stats.bytes == out.stat().st_size
    with out.open("rb") as fh:
        r = Reader(MmapSource(fh))
        h, meta = r.header(), r.metadata()
    assert (h["min_zoom"], h["max_zoom"]) == (0, 9)
    assert h["tile_type"] == TileType.MVT and h["tile_compression"] == Compression.GZIP
    assert h["center_zoom"] == 9 and abs(h["center_lon_e7"] / 1e7 - 13.4) < 0.01
    assert meta["name"] == "test source"
    # far fewer requests than tiles: directories once, tile data in merged spans
    assert len(reader.calls) < 40


async def test_extract_world_only_clamps_to_source_zoom(
    tmp_path: Path, source: tuple[bytes, set[int]]
) -> None:
    data, _ = source
    out = tmp_path / "w.pmtiles"
    await extract(MemoryReader(data), out, world_zoom=3, bbox=None, max_zoom=15, max_tiles=1000)
    assert {z for z, _x, _y in _read_all(out)} == {0, 1, 2, 3}


def test_plan_refuses_too_many_tiles() -> None:
    with pytest.raises(ExtractError, match="limit"):
        plan(6, BBox(-10, 35, 30, 60), 15, source_max_zoom=15, max_tiles=100_000)
    p = plan(6, BERLIN, 20, source_max_zoom=15, max_tiles=10**6)
    assert p.max_zoom == 15  # clamped to what the source has


async def test_extract_rejects_non_pmtiles(tmp_path: Path) -> None:
    with pytest.raises(ExtractError, match="PMTiles"):
        await extract(
            MemoryReader(b"<html>" + b"x" * 200),
            tmp_path / "o",
            world_zoom=2,
            bbox=None,
            max_zoom=2,
            max_tiles=99,
        )
    assert not (tmp_path / "o").exists()


# ---------- HTTP: range reader, build list, fetch-basemap ----------


def range_server(archive: bytes, *, ranges: bool = True, extra: dict[str, httpx.Response] | None = None):
    seen: list[str] = []

    def handler(request: httpx.Request) -> httpx.Response:
        url = str(request.url)
        seen.append(url)
        if extra and url in extra:
            return extra[url]
        if url.endswith("/fonts/Noto%20Sans%20Regular/0-255.pbf"):
            return httpx.Response(200, content=b"glyphs")
        if "/fonts/" in url:
            return httpx.Response(404)
        if url.endswith("/sprites/v4/dark.json"):
            return httpx.Response(200, json={"icon": {"x": 0}})
        if "/sprites/" in url:
            return httpx.Response(404 if "light" in url else 200, content=PNG)
        if url.endswith(".pmtiles"):
            rng = request.headers.get("range")
            if not ranges or rng is None:
                return httpx.Response(200, content=archive)
            start, end = (int(v) for v in rng.removeprefix("bytes=").split("-"))
            return httpx.Response(206, content=archive[start : end + 1])
        return httpx.Response(404)

    return handler, seen


async def test_http_range_reader_requires_range_support(source: tuple[bytes, set[int]]) -> None:
    handler, _ = range_server(source[0], ranges=False)
    async with httpx.AsyncClient(transport=httpx.MockTransport(handler)) as client:
        with pytest.raises(ExtractError, match="ignores range"):
            await HttpRangeReader(client, "https://b.example.org/x.pmtiles").read(0, 127)


async def test_latest_build_picks_newest_key() -> None:
    builds = [
        {"key": "20261215.pmtiles", "version": "4.13.0"},
        {"key": "20261217.pmtiles", "version": "4.13.1"},
        {"key": "20261216.pmtiles"},
        {"key": "../../etc/passwd"},
    ]

    def handler(request: httpx.Request) -> httpx.Response:
        return httpx.Response(200, json=builds)

    async with httpx.AsyncClient(transport=httpx.MockTransport(handler)) as client:
        assert await latest_build(client, "https://meta.example.org/builds.json") == "20261217.pmtiles"


def map_settings(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, **env: str) -> Settings:
    monkeypatch.setenv("HEIMDALL_EVIDENCE_DIR", str(tmp_path / "evidence"))
    monkeypatch.setenv("HEIMDALL_MAP__BUILDS_URL", "https://meta.example.org/builds.json")
    monkeypatch.setenv("HEIMDALL_MAP__BUILD_BASE_URL", "https://build.example.org/")
    monkeypatch.setenv("HEIMDALL_MAP__ASSETS_URL", "https://assets.example.org/main")
    monkeypatch.setenv("HEIMDALL_MAP__FONTSTACKS", '["Noto Sans Regular"]')
    for k, v in env.items():
        monkeypatch.setenv(k, v)
    return Settings()


async def test_fetch_basemap_end_to_end(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, source: tuple[bytes, set[int]]
) -> None:
    settings = map_settings(tmp_path, monkeypatch)
    builds = httpx.Response(200, json=[{"key": "20261217.pmtiles"}])
    handler, seen = range_server(source[0], extra={"https://meta.example.org/builds.json": builds})
    said: list[str] = []
    async with httpx.AsyncClient(transport=httpx.MockTransport(handler)) as client:
        manifest = await fetch_basemap(
            settings, bbox=BERLIN, world_zoom=3, max_zoom=8, progress=said.append, client=client
        )
    paths = MapPaths.of(settings)
    assert paths.root == tmp_path / "evidence" / "map"
    assert manifest["build"] == "20261217.pmtiles"
    assert manifest["source"] == "https://build.example.org/20261217.pmtiles"
    assert manifest["bbox"] == [13.3, 52.45, 13.5, 52.55] and manifest["max_zoom"] == 8
    assert manifest["assets"] == {"fonts": ["Noto Sans Regular"], "sprites": ["dark"]}
    assert json.loads(paths.manifest.read_text())["sha256"] == manifest["sha256"]
    assert (paths.fonts / "Noto Sans Regular" / "0-255.pbf").read_bytes() == b"glyphs"
    assert any("newest Protomaps build" in m for m in said)
    assert all(u.startswith("https://") for u in seen)

    info = basemap_info(paths)
    assert info is not None
    assert (info.min_zoom, info.max_zoom) == (0, 8) and info.fonts and info.sprites == ["dark"]
    assert info.detail_bbox == (13.3, 52.45, 13.5, 52.55)
    assert paths.glyph("Noto Sans Regular,Arial Unicode MS", "0-255") is not None
    assert paths.sprite("dark", False, "json") is not None and paths.sprite("dark", True, "png") is not None


async def test_fetch_basemap_refuses_internal_url(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from heimdall.core.errors import InvalidInput

    settings = map_settings(tmp_path, monkeypatch)
    async with httpx.AsyncClient(transport=httpx.MockTransport(lambda r: httpx.Response(500))) as client:
        with pytest.raises(InvalidInput):
            await fetch_basemap(settings, url="http://minio:9000/planet.pmtiles", client=client)


async def test_fetch_basemap_fails_closed_when_route_down(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from heimdall.core.errors import SourceUnavailable

    settings = map_settings(
        tmp_path, monkeypatch, HEIMDALL_EGRESS__ROUTES='{"vpn":{"proxy":"http://127.0.0.1:9"}}'
    )
    with pytest.raises(SourceUnavailable, match="down"):
        await fetch_basemap(settings)


def test_basemap_info_none_without_file(tmp_path: Path) -> None:
    assert basemap_info(MapPaths(tmp_path)) is None
    (tmp_path / "basemap.pmtiles").write_bytes(b"not pmtiles at all" * 10)
    assert basemap_info(MapPaths(tmp_path)) is None


def test_asset_paths_refuse_traversal(tmp_path: Path) -> None:
    paths = MapPaths(tmp_path)
    (tmp_path / "assets" / "fonts" / "A").mkdir(parents=True)
    (tmp_path / "assets" / "fonts" / "A" / "0-255.pbf").write_bytes(b"g")
    (tmp_path / "secret.pbf").write_bytes(b"s")
    assert paths.glyph("A", "0-255") is not None
    assert paths.glyph("../..", "0-255") is None
    assert paths.glyph("A", "../../secret") is None
    assert paths.glyph("A", "1-256") is None  # not a 256-aligned range
    assert paths.sprite("../x", False, "json") is None
    assert paths.sprite("dark", False, "svg") is None


# ---------- imagery cache ----------


def test_sniff_image() -> None:
    assert sniff_image(PNG) == "image/png"
    assert sniff_image(b"\xff\xd8\xff\xe0rest") == "image/jpeg"
    assert sniff_image(b"RIFF\x00\x00\x00\x00WEBPVP8 ") == "image/webp"
    assert sniff_image(b"<html>") is None


def test_tile_cache_put_get_absent_and_stale(tmp_path: Path) -> None:
    cache = TileCache(tmp_path)
    assert cache.get("sat", 3, 1, 2, max_age_s=60) is None
    cache.put("sat", 3, 1, 2, PNG)
    hit = cache.get("sat", 3, 1, 2, max_age_s=60)
    assert not isinstance(hit, bool) and hit is not None and hit.data == PNG and hit.mime == "image/png"
    old = time.time() - 120
    import os

    os.utime(tmp_path / "sat" / "3" / "1" / "2", (old, old))
    assert cache.get("sat", 3, 1, 2, max_age_s=60) is None  # stale: fetch again
    cache.put_absent("sat", 3, 1, 2)
    assert cache.get("sat", 3, 1, 2, max_age_s=60) is False
    from heimdall.core.errors import InvalidInput

    with pytest.raises(InvalidInput):
        cache.get("../etc", 3, 1, 2, max_age_s=60)
    with pytest.raises(InvalidInput):
        cache.put("sat", 3, 9, 2, PNG)


def test_imagery_source_checks() -> None:
    from heimdall.core.errors import NotConfigured

    good = ImagerySource(url="https://t.example.org/{z}/{y}/{x}.jpg")
    check_source("sat", good)
    assert tile_url(good, 5, 3, 7) == "https://t.example.org/5/7/3.jpg"
    with pytest.raises(NotConfigured):
        check_source("Sat Bad", good)
    with pytest.raises(NotConfigured):
        check_source("sat", ImagerySource(url="https://t.example.org/{z}/{x}.jpg"))


def test_imagery_from_env(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv(
        "HEIMDALL_MAP__IMAGERY", '{"sat": {"url": "https://t.example.org/{z}/{x}/{y}", "max_zoom": 18}}'
    )
    s = Settings()
    assert s.map.imagery["sat"].max_zoom == 18 and s.map.imagery["sat"].route == "vpn"
    assert s.map_dir == s.evidence_dir / "map"
