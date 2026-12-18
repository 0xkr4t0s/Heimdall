"""Cut a PMTiles v3 extract out of a remote archive with HTTP range requests (13 §8, MG.4).

`heimdall map fetch-basemap` uses this to take the whole world down to a low zoom plus an area of
interest down to street level from a Protomaps planet build, without downloading the planet. The
directories are read first, only the leaves that hold wanted tiles are fetched, and tile data comes
in merged ranges. Tile bytes are copied as they are (still compressed), so the extract has the
source's tile type and compression.
"""

from __future__ import annotations

import asyncio
import gzip
import json
import os
import tempfile
from collections.abc import Awaitable, Callable, Iterable
from dataclasses import dataclass, field
from enum import Enum
from pathlib import Path
from typing import Any, BinaryIO, Protocol, cast

from pmtiles.tile import (
    Compression,
    Entry,
    HeaderDict,
    deserialize_directory,
    deserialize_header,
    find_tile,
    zxy_to_tileid,
)
from pmtiles.writer import Writer

from heimdall.core.tilemath import MAX_LAT, BBox, tile_count, tiles_in_bbox

HEADER_PREFETCH = 16384  # the spec keeps header + root directory within the first 16 KiB
MAX_DEPTH = 4
SPAN_GAP = 64 * 1024  # merge tile reads whose gap is at most this
SPAN_MAX = 8 * 1024 * 1024  # ... into requests of at most this many bytes
READ_CONCURRENCY = 4


class ExtractError(Exception):
    pass


class RangeReader(Protocol):
    async def read(self, offset: int, length: int) -> bytes: ...


@dataclass
class ExtractPlan:
    world_zoom: int
    bbox: BBox | None
    max_zoom: int
    tiles: int  # tile IDs asked for (not all exist in the source: oceans may be run-length coded)


@dataclass
class ExtractStats:
    tiles: int = 0
    unique: int = 0
    bytes: int = 0
    requests: int = 0
    header: dict[str, Any] = field(default_factory=dict)


def _zoom_ids(z: int) -> range:
    start = zxy_to_tileid(z, 0, 0)
    return range(start, start + (1 << z) * (1 << z))


def plan(
    world_zoom: int, bbox: BBox | None, max_zoom: int, *, source_max_zoom: int, max_tiles: int
) -> ExtractPlan:
    world_zoom = min(world_zoom, source_max_zoom)
    max_zoom = min(max_zoom, source_max_zoom) if bbox is not None else world_zoom
    count = sum(len(_zoom_ids(z)) for z in range(world_zoom + 1))
    if bbox is not None:
        count += sum(tile_count(bbox, z) for z in range(world_zoom + 1, max_zoom + 1))
    if count > max_tiles:
        raise ExtractError(
            f"the extract would hold {count:,} tiles (limit {max_tiles:,}); "
            "use a smaller bbox or a lower max zoom"
        )
    return ExtractPlan(world_zoom=world_zoom, bbox=bbox, max_zoom=max_zoom, tiles=count)


def wanted_ids(p: ExtractPlan) -> list[int]:
    ids: list[int] = []
    for z in range(p.world_zoom + 1):
        ids.extend(_zoom_ids(z))
    if p.bbox is not None:
        for z in range(p.world_zoom + 1, p.max_zoom + 1):
            ids.extend(zxy_to_tileid(z, x, y) for x, y in tiles_in_bbox(p.bbox, z))
    return sorted(set(ids))


async def read_header(reader: RangeReader) -> tuple[HeaderDict, bytes]:
    head = await reader.read(0, HEADER_PREFETCH)
    if len(head) < 127:
        raise ExtractError("not a PMTiles archive: too short")
    try:
        header = deserialize_header(head[:127])
    except Exception as exc:  # MagicNumberNotFound, SpecVersionUnsupported
        raise ExtractError(f"not a PMTiles v3 archive ({type(exc).__name__})") from None
    if header["internal_compression"] != Compression.GZIP:
        raise ExtractError(f"unsupported directory compression {header['internal_compression'].name}")
    return header, head


async def _resolve(
    reader: RangeReader, header: HeaderDict, head: bytes, ids: list[int], stats: ExtractStats
) -> list[tuple[int, int, int]]:
    """(tile_id, data offset, length) for each wanted ID the archive holds."""
    ro, rl = header["root_offset"], header["root_length"]
    if ro + rl <= len(head):
        root_raw = head[ro : ro + rl]
    else:
        root_raw = await reader.read(ro, rl)
        stats.requests += 1
    found: list[tuple[int, int, int]] = []
    pending: list[tuple[list[Entry], list[int]]] = [(deserialize_directory(root_raw), ids)]
    leaf_base = header["leaf_directory_offset"]
    for _depth in range(MAX_DEPTH):
        if not pending:
            break
        nxt: dict[tuple[int, int], list[int]] = {}
        for entries, group in pending:
            for tid in group:
                entry = find_tile(entries, tid)
                if entry is None:
                    continue
                if entry.run_length == 0:
                    nxt.setdefault((entry.offset, entry.length), []).append(tid)
                else:
                    found.append((tid, entry.offset, entry.length))
        pending = []
        leaves = sorted(nxt)
        raws = await _gather(lambda key: reader.read(leaf_base + key[0], key[1]), leaves)
        stats.requests += len(leaves)
        pending = [(deserialize_directory(raw), nxt[key]) for key, raw in zip(leaves, raws, strict=True)]
    if pending:
        raise ExtractError("directory nesting deeper than the spec allows")
    return found


async def _gather[K](fetch: Callable[[K], Awaitable[bytes]], keys: Iterable[K]) -> list[bytes]:
    sem = asyncio.Semaphore(READ_CONCURRENCY)

    async def one(key: K) -> bytes:
        async with sem:
            return await fetch(key)

    return list(await asyncio.gather(*(one(k) for k in keys)))


def _spans(chunks: list[tuple[int, int]]) -> list[tuple[int, int, list[tuple[int, int]]]]:
    """Merge sorted (offset, length) reads into (start, length, members) spans."""
    spans: list[tuple[int, int, list[tuple[int, int]]]] = []
    for off, length in chunks:
        if spans:
            start, slen, members = spans[-1]
            end = start + slen
            if off - end <= SPAN_GAP and off + length - start <= SPAN_MAX:
                spans[-1] = (start, max(end, off + length) - start, [*members, (off, length)])
                continue
        spans.append((off, length, [(off, length)]))
    return spans


async def extract(
    reader: RangeReader,
    out: Path,
    *,
    world_zoom: int,
    bbox: BBox | None,
    max_zoom: int,
    max_tiles: int,
    extra_metadata: dict[str, Any] | None = None,
    progress: Callable[[str], None] | None = None,
) -> ExtractStats:
    """Write the extract to `out` (via a temporary file next to it, renamed when complete)."""
    say = progress or (lambda _msg: None)
    stats = ExtractStats(requests=1)
    header, head = await read_header(reader)
    p = plan(world_zoom, bbox, max_zoom, source_max_zoom=header["max_zoom"], max_tiles=max_tiles)
    ids = wanted_ids(p)
    say(f"reading directories for {len(ids):,} tiles (world to z{p.world_zoom}, bbox to z{p.max_zoom})")
    found = await _resolve(reader, header, head, ids, stats)
    if not found:
        raise ExtractError("the archive holds none of the wanted tiles")

    base = header["tile_data_offset"]
    unique = sorted({(off, length) for _tid, off, length in found})
    local: dict[tuple[int, int], int] = {}
    pos = 0
    for chunk in unique:
        local[chunk] = pos
        pos += chunk[1]
    spans = _spans(unique)
    say(f"fetching {pos / 1e6:,.1f} MB of tile data in {len(spans)} requests")

    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryFile(dir=out.parent) as data:
        fd = data.fileno()

        async def fetch_span(span: tuple[int, int, list[tuple[int, int]]]) -> bytes:
            start, length, members = span
            raw = await reader.read(base + start, length)
            if len(raw) != length:
                raise ExtractError(f"short read at {base + start}: {len(raw)} of {length} bytes")
            for off, ln in members:
                os.pwrite(fd, raw[off - start : off - start + ln], local[(off, ln)])
            return b""

        await _gather(fetch_span, spans)
        stats.requests += len(spans)

        tmp = out.with_name(out.name + ".part")
        with tmp.open("wb") as fh:
            writer = Writer(fh)
            for tid, off, length in sorted(found):
                writer.write_tile(tid, os.pread(fd, length, local[(off, length)]))
            out_header = _out_header(header, p)
            metadata = await _metadata(reader, header)
            metadata.update(extra_metadata or {})
            writer.finalize(out_header, metadata)
        tmp.replace(out)

    stats.tiles = len(found)
    stats.unique = len(unique)
    stats.bytes = os.stat(out).st_size
    stats.header = {k: (v.name if isinstance(v, Enum) else v) for k, v in out_header.items()}
    return stats


def _out_header(src: HeaderDict, p: ExtractPlan) -> HeaderDict:
    header = cast(HeaderDict, dict(src))
    e7 = 10_000_000
    header.update(
        min_lon_e7=-180 * e7,
        min_lat_e7=int(-MAX_LAT * e7),
        max_lon_e7=180 * e7,
        max_lat_e7=int(MAX_LAT * e7),
    )
    if p.bbox is not None:
        b = p.bbox
        east = b.east if b.west <= b.east else b.east + 360
        lon = (b.west + east) / 2
        lon = lon - 360 if lon > 180 else lon
        header.update(
            center_lon_e7=int(lon * e7),
            center_lat_e7=int((b.south + b.north) / 2 * e7),
            center_zoom=min(p.max_zoom, max(p.world_zoom + 2, 10)),
        )
    else:
        header.update(center_lon_e7=0, center_lat_e7=0, center_zoom=min(2, p.world_zoom))
    return header


async def _metadata(reader: RangeReader, header: HeaderDict) -> dict[str, Any]:
    if not header["metadata_length"]:
        return {}
    raw = await reader.read(header["metadata_offset"], header["metadata_length"])
    try:
        if header["internal_compression"] == Compression.GZIP:
            raw = gzip.decompress(raw)
        value = json.loads(raw)
    except (OSError, ValueError):  # metadata is informational; a bad blob doesn't spoil the tiles
        return {}
    return value if isinstance(value, dict) else {}


def local_header(path: Path) -> HeaderDict:
    """The header of a local archive (for the API's map config)."""
    with path.open("rb") as fh:
        return deserialize_header(_read_exact(fh, 127))


def _read_exact(fh: BinaryIO, n: int) -> bytes:
    raw = fh.read(n)
    if len(raw) != n:
        raise ExtractError("truncated PMTiles archive")
    return raw
