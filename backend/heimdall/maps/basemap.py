"""The local basemap (13 §8): fetched once by `heimdall map fetch-basemap`, served by the API.

Everything lands under `Settings.map_dir`:

    basemap.pmtiles            the extract (world to a low zoom, an optional area to street level)
    basemap.json               what was fetched, from where, when, and the file's SHA-256
    assets/fonts/<stack>/<range>.pbf   label glyphs for MapLibre
    assets/sprites/<flavor>[@2x].json|png   icon sprites
    tiles/<source>/<z>/<x>/<y>         the imagery cache (heimdall.maps.tiles)

Downloads go through `core.egress` on `map.route` and fail closed when the route is down.
"""

from __future__ import annotations

import asyncio
import hashlib
import json
import re
import shutil
from collections.abc import Callable
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from typing import Any
from urllib.parse import quote, urljoin

import httpx

from heimdall.core.config import Settings
from heimdall.core.egress import build_http_client, check_public_url, ensure_route_up, route_for
from heimdall.core.errors import SourceUnavailable
from heimdall.core.tilemath import BBox
from heimdall.maps.extract import ExtractError, ExtractStats, extract, local_header

ASSET_MAX_BYTES = 5_000_000
ASSET_CONCURRENCY = 8
RETRIES = 4
# Names the API accepts for font stacks and sprite flavours: letters, digits, spaces, - and _.
SAFE_NAME = re.compile(r"^[A-Za-z0-9 _-]{1,64}$")
GLYPH_RANGE = re.compile(r"^(\d{1,5})-(\d{1,5})$")


@dataclass(frozen=True)
class MapPaths:
    root: Path

    @classmethod
    def of(cls, settings: Settings) -> MapPaths:
        return cls(settings.map_dir)

    @property
    def basemap(self) -> Path:
        return self.root / "basemap.pmtiles"

    @property
    def manifest(self) -> Path:
        return self.root / "basemap.json"

    @property
    def fonts(self) -> Path:
        return self.root / "assets" / "fonts"

    @property
    def sprites(self) -> Path:
        return self.root / "assets" / "sprites"

    @property
    def tiles(self) -> Path:
        return self.root / "tiles"

    def glyph(self, fontstack: str, glyph_range: str) -> Path | None:
        """The glyph file for the first font of a comma-separated stack that has it, or None."""
        m = GLYPH_RANGE.match(glyph_range)
        if m is None or int(m.group(1)) % 256 or int(m.group(2)) != int(m.group(1)) + 255:
            return None
        for name in (f.strip() for f in fontstack.split(",")):
            if SAFE_NAME.match(name):
                path = self.fonts / name / f"{glyph_range}.pbf"
                if path.is_file():
                    return path
        return None

    def sprite(self, flavor: str, retina: bool, ext: str) -> Path | None:
        if not SAFE_NAME.match(flavor) or ext not in ("json", "png"):
            return None
        path = self.sprites / f"{flavor}{'@2x' if retina else ''}.{ext}"
        return path if path.is_file() else None


@dataclass(frozen=True)
class BasemapInfo:
    min_zoom: int
    max_zoom: int
    bounds: tuple[float, float, float, float]
    center: tuple[float, float, int]  # lon, lat, zoom
    detail_bbox: tuple[float, float, float, float] | None
    build: str | None
    fetched_at: str | None
    fonts: bool
    sprites: list[str]


def basemap_info(paths: MapPaths) -> BasemapInfo | None:
    if not paths.basemap.is_file():
        return None
    try:
        h = local_header(paths.basemap)
    except Exception:  # MagicNumberNotFound, SpecVersionUnsupported, truncated
        return None
    manifest: dict[str, Any] = {}
    if paths.manifest.is_file():
        try:
            manifest = json.loads(paths.manifest.read_text())
        except ValueError:
            manifest = {}
    e7 = 1e7
    bbox = manifest.get("bbox")
    sprites = (
        sorted(p.stem for p in paths.sprites.glob("*.json") if "@" not in p.stem)
        if paths.sprites.is_dir()
        else []
    )
    return BasemapInfo(
        min_zoom=h["min_zoom"],
        max_zoom=h["max_zoom"],
        bounds=(h["min_lon_e7"] / e7, h["min_lat_e7"] / e7, h["max_lon_e7"] / e7, h["max_lat_e7"] / e7),
        center=(h["center_lon_e7"] / e7, h["center_lat_e7"] / e7, h["center_zoom"]),
        detail_bbox=tuple(bbox) if isinstance(bbox, list) and len(bbox) == 4 else None,  # type: ignore[arg-type]
        build=manifest.get("build"),
        fetched_at=manifest.get("fetched_at"),
        fonts=paths.fonts.is_dir() and any(paths.fonts.iterdir()),
        sprites=sprites,
    )


async def _get(client: httpx.AsyncClient, url: str, headers: dict[str, str] | None = None) -> httpx.Response:
    """GET with retries on transport errors, 429 and 5xx (backoff 1, 2, 4 s)."""
    delay = 1.0
    for attempt in range(RETRIES):
        try:
            resp = await client.get(url, headers=headers)
        except httpx.TransportError as exc:
            if attempt == RETRIES - 1:
                raise SourceUnavailable(f"{url}: {type(exc).__name__}") from None
        else:
            if resp.status_code != 429 and resp.status_code < 500:
                return resp
            if attempt == RETRIES - 1:
                raise SourceUnavailable(f"{url}: HTTP {resp.status_code}")
        await asyncio.sleep(delay)
        delay *= 2
    raise AssertionError("unreachable")


class HttpRangeReader:
    """`RangeReader` over HTTP range requests through the given (egress) client."""

    def __init__(self, client: httpx.AsyncClient, url: str) -> None:
        self._client = client
        self._url = url

    async def read(self, offset: int, length: int) -> bytes:
        resp = await _get(self._client, self._url, {"Range": f"bytes={offset}-{offset + length - 1}"})
        if resp.status_code == 206:
            return resp.content
        if resp.status_code == 200:
            raise ExtractError("the basemap server ignores range requests")
        raise ExtractError(f"basemap server answered HTTP {resp.status_code}")


async def latest_build(client: httpx.AsyncClient, builds_url: str) -> str:
    """The newest build's file name from the Protomaps build list, e.g. "20261217.pmtiles"."""
    resp = await _get(client, builds_url)
    if resp.status_code != 200:
        raise SourceUnavailable(f"build list: HTTP {resp.status_code}")
    try:
        builds = resp.json()
    except ValueError:
        raise ExtractError("build list is not JSON") from None
    keys = [
        b["key"]
        for b in builds
        if isinstance(b, dict) and isinstance(b.get("key"), str) and re.fullmatch(r"\d{8}\.pmtiles", b["key"])
    ]
    if not keys:
        raise ExtractError("build list names no builds")
    return max(keys)


async def fetch_assets(
    client: httpx.AsyncClient, base_url: str, paths: MapPaths, fontstacks: list[str], sprites: list[str]
) -> dict[str, list[str]]:
    """Download label glyphs (every 256-codepoint range of each stack) and sprites, replacing the old set."""
    staging = paths.root / "assets.part"
    shutil.rmtree(staging, ignore_errors=True)
    jobs: list[tuple[str, Path]] = []
    base = base_url.rstrip("/")
    for stack in fontstacks:
        if not SAFE_NAME.match(stack):
            raise ValueError(f"unsafe font stack name {stack!r}")
        for start in range(0, 65536, 256):
            rng = f"{start}-{start + 255}"
            jobs.append((f"{base}/fonts/{quote(stack)}/{rng}.pbf", staging / "fonts" / stack / f"{rng}.pbf"))
    for flavor in sprites:
        if not SAFE_NAME.match(flavor):
            raise ValueError(f"unsafe sprite name {flavor!r}")
        for suffix in ("", "@2x"):
            for ext in ("json", "png"):
                name = f"{flavor}{suffix}.{ext}"
                jobs.append((f"{base}/sprites/v4/{name}", staging / "sprites" / name))
    sem = asyncio.Semaphore(ASSET_CONCURRENCY)

    async def one(url: str, dest: Path) -> bool:
        async with sem:
            resp = await _get(client, url)
        if resp.status_code == 404:
            return False
        if resp.status_code != 200:
            raise SourceUnavailable(f"{url}: HTTP {resp.status_code}")
        if len(resp.content) > ASSET_MAX_BYTES:
            raise ExtractError(f"{url}: asset larger than {ASSET_MAX_BYTES} bytes")
        await asyncio.to_thread(_write, dest, resp.content)
        return True

    got = await asyncio.gather(*(one(u, d) for u, d in jobs))
    fonts = sorted(
        {d.parent.name for (_u, d), ok in zip(jobs, got, strict=True) if ok and d.suffix == ".pbf"}
    )
    sprite_names = sorted(
        {
            d.stem
            for (_u, d), ok in zip(jobs, got, strict=True)
            if ok and d.suffix == ".json" and "@" not in d.stem
        }
    )
    target = paths.root / "assets"
    old = paths.root / "assets.old"
    shutil.rmtree(old, ignore_errors=True)
    if target.exists():
        target.rename(old)
    staging.mkdir(parents=True, exist_ok=True)
    staging.rename(target)
    shutil.rmtree(old, ignore_errors=True)
    return {"fonts": fonts, "sprites": sprite_names}


def _write(dest: Path, data: bytes) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_bytes(data)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while chunk := fh.read(1 << 20):
            h.update(chunk)
    return h.hexdigest()


async def fetch_basemap(
    settings: Settings,
    *,
    url: str | None = None,
    bbox: BBox | None = None,
    world_zoom: int | None = None,
    max_zoom: int | None = None,
    assets: bool = True,
    progress: Callable[[str], None] | None = None,
    client: httpx.AsyncClient | None = None,
) -> dict[str, Any]:
    """Fetch the basemap extract (and, with `assets`, glyphs and sprites); return the manifest written."""
    say = progress or (lambda _msg: None)
    cfg = settings.map
    paths = MapPaths.of(settings)
    paths.root.mkdir(parents=True, exist_ok=True)
    own = client is None
    if client is None:
        route = route_for(settings, cfg.route)
        await ensure_route_up(route)
        client = build_http_client(route, timeout_s=120.0)
    try:
        build: str | None = None
        if url is None:
            check_public_url(cfg.builds_url)
            build = await latest_build(client, cfg.builds_url)
            url = urljoin(cfg.build_base_url, build)
            say(f"newest Protomaps build: {build}")
        check_public_url(url)
        stats: ExtractStats = await extract(
            HttpRangeReader(client, url),
            paths.basemap,
            world_zoom=cfg.world_zoom if world_zoom is None else world_zoom,
            bbox=bbox,
            max_zoom=cfg.max_zoom if max_zoom is None else max_zoom,
            max_tiles=cfg.max_tiles,
            extra_metadata={"heimdall": {"source": url, "bbox": _bbox_list(bbox)}},
            progress=say,
        )
        manifest: dict[str, Any] = {
            "source": url,
            "build": build or url.rsplit("/", 1)[-1],
            "fetched_at": datetime.now(UTC).isoformat(timespec="seconds"),
            "bbox": _bbox_list(bbox),
            "min_zoom": stats.header.get("min_zoom"),
            "max_zoom": stats.header.get("max_zoom"),
            "tiles": stats.tiles,
            "bytes": stats.bytes,
            "requests": stats.requests,
            "sha256": sha256_file(paths.basemap),
        }
        if assets:
            check_public_url(cfg.assets_url)
            say("fetching label fonts and sprites")
            manifest["assets"] = await fetch_assets(
                client, cfg.assets_url, paths, cfg.fontstacks, cfg.sprites
            )
        paths.manifest.write_text(json.dumps(manifest, indent=2))
        return manifest
    finally:
        if own:
            await client.aclose()


def _bbox_list(bbox: BBox | None) -> list[float] | None:
    return None if bbox is None else [bbox.west, bbox.south, bbox.east, bbox.north]
