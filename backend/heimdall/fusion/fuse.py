"""Cross-engine result fusion (MV-004/005, 04 §5.5). Pure: hits and thumbnail hashes in, ranked groups out.

1. Hits are grouped by `canonical_url` (03 §3).
2. Groups whose thumbnails' pHashes are within `phash_max_distance` (Hamming) are merged, single
   linkage: the same picture on two different pages becomes one group.
3. Each group is scored `engine_weight·engines + frame_weight·frames + exact_match_bonus` (the bonus
   when any engine called it an exact match) and ranked by score, then by the best engine rank, then
   by the earliest date, then by URL, so equal inputs always give the same order.
"""

from __future__ import annotations

from collections.abc import Iterable, Mapping
from datetime import datetime
from typing import Any
from urllib.parse import urlsplit

import numpy as np
from pydantic import BaseModel, Field

from heimdall.core.config import FusionSettings
from heimdall.fusion.hits import RevImgHit
from heimdall.graph.normalize import NormalizationError, registrable_domain

THUMBS_ADAPTER = "media_thumbs"  # fetches thumbnails into the case; its captures are the thumbnail cache
HIT_KIND = "RevImgHit"  # run result kind of reverse-search hits


class Thumb(BaseModel):
    """A fetched thumbnail: the evidence item holding it and its pHash (None if Pillow couldn't hash it)."""

    sha256: str
    phash: str | None = None
    run_id: str | None = None  # the media_thumbs run that fetched it (provenance in the graph)


class ScoreBreakdown(BaseModel):
    engines: int
    frames: int
    exact: bool
    engine_points: float
    frame_points: float
    exact_points: float
    total: float


class GroupHit(BaseModel):
    engine: str
    frame_sha256: str
    rank: int
    page_url: str
    match_type: str
    first_seen: datetime | None = None


class FusedGroup(BaseModel):
    key: str  # the canonical URL of the group's best hit; stable while the group exists
    canonical_url: str
    page_url: str
    page_title: str | None = None
    site_name: str | None = None
    domain: str | None = None
    thumb_url: str | None = None  # the original URL; served through GET /api/thumbs (06 §5)
    thumb_sha256: str | None = None
    thumb_phash: str | None = None
    image_url: str | None = None
    width: int | None = None
    height: int | None = None
    engines: list[str]
    frames: list[str]
    match_types: list[str]
    earliest: datetime | None = None
    best_rank: int
    score: ScoreBreakdown
    urls: list[str]  # every canonical page URL in the group, best first
    hits: list[GroupHit]
    hints: dict[str, list[str]] = Field(default_factory=dict)  # engine → its labels (04 §5.4)
    entity_ids: list[str] = Field(default_factory=list)  # its pages' HdWebResults in the graph (M2.13)


_HINT_KEYS = ("description", "entity", "entities", "labels", "text")


def fuse(
    hits: Iterable[RevImgHit],
    thumbs: Mapping[str, Thumb] | None = None,
    weights: FusionSettings | None = None,
) -> list[FusedGroup]:
    """Group, score and rank. `thumbs` maps a hit's `thumb_url` to its fetched thumbnail."""
    w = weights or FusionSettings()
    thumbs = thumbs or {}
    by_url: dict[str, list[RevImgHit]] = {}
    for hit in hits:
        by_url.setdefault(hit.canonical_url, []).append(hit)
    urls = sorted(by_url)
    parent = list(range(len(urls)))

    def find(i: int) -> int:
        while parent[i] != i:
            parent[i] = parent[parent[i]]
            i = parent[i]
        return i

    def union(i: int, j: int) -> None:
        ri, rj = find(i), find(j)
        if ri != rj:
            parent[max(ri, rj)] = min(ri, rj)

    owners: dict[str, list[int]] = {}  # pHash → the URL groups whose thumbnails have it
    for i, url in enumerate(urls):
        for h in by_url[url]:
            thumb = thumbs.get(str(h.thumb_url)) if h.thumb_url else None
            if thumb is not None and thumb.phash:
                owners.setdefault(thumb.phash, []).append(i)
    unique = sorted(owners)
    values = np.array([int(p, 16) for p in unique], dtype=np.uint64)
    for a, phash in enumerate(unique):
        near = np.bitwise_count(values[a:] ^ values[a]) <= w.phash_max_distance
        for b in np.flatnonzero(near):
            for i in (*owners[phash], *owners[unique[a + int(b)]]):
                union(owners[phash][0], i)
    clusters: dict[int, list[RevImgHit]] = {}
    for i, url in enumerate(urls):
        clusters.setdefault(find(i), []).extend(by_url[url])
    groups = [_group(members, thumbs, w) for members in clusters.values()]
    groups.sort(key=_order)
    return groups


def _order(g: FusedGroup) -> tuple[Any, ...]:
    earliest = g.earliest.timestamp() if g.earliest else float("inf")
    return (-g.score.total, g.best_rank, earliest, g.canonical_url)


def _hit_order(h: RevImgHit) -> tuple[Any, ...]:
    return (h.rank, 0 if h.match_type == "exact" else 1, h.engine, h.canonical_url)


def _group(members: list[RevImgHit], thumbs: Mapping[str, Thumb], w: FusionSettings) -> FusedGroup:
    members = sorted(members, key=_hit_order)
    best = members[0]
    engines = sorted({h.engine for h in members})
    frames = list(dict.fromkeys(h.frame_sha256 for h in sorted(members, key=lambda h: h.frame_sha256)))
    exact = any(h.match_type == "exact" for h in members)
    score = ScoreBreakdown(
        engines=len(engines),
        frames=len(frames),
        exact=exact,
        engine_points=w.engine_weight * len(engines),
        frame_points=w.frame_weight * len(frames),
        exact_points=w.exact_match_bonus if exact else 0.0,
        total=w.engine_weight * len(engines)
        + w.frame_weight * len(frames)
        + (w.exact_match_bonus if exact else 0.0),
    )
    dates = [h.first_seen for h in members if h.first_seen is not None]
    thumb_hit = next((h for h in members if h.thumb_url and str(h.thumb_url) in thumbs), None)
    thumb_hit = thumb_hit or next((h for h in members if h.thumb_url), None)
    thumb = thumbs.get(str(thumb_hit.thumb_url)) if thumb_hit else None
    sized = next((h for h in members if h.width and h.height), None)
    return FusedGroup(
        key=best.canonical_url,
        canonical_url=best.canonical_url,
        page_url=str(best.page_url),
        page_title=next((h.page_title for h in members if h.page_title), None),
        site_name=next((h.site_name for h in members if h.site_name), None),
        domain=domain_of(str(best.page_url)),
        thumb_url=str(thumb_hit.thumb_url) if thumb_hit else None,
        thumb_sha256=thumb.sha256 if thumb else None,
        thumb_phash=thumb.phash if thumb else None,
        image_url=next((str(h.image_url) for h in members if h.image_url), None),
        width=sized.width if sized else None,
        height=sized.height if sized else None,
        engines=engines,
        frames=frames,
        match_types=sorted({h.match_type for h in members}),
        earliest=min(dates) if dates else None,
        best_rank=best.rank,
        score=score,
        urls=list(dict.fromkeys(h.canonical_url for h in members)),
        hits=[
            GroupHit(
                engine=h.engine,
                frame_sha256=h.frame_sha256,
                rank=h.rank,
                page_url=str(h.page_url),
                match_type=h.match_type,
                first_seen=h.first_seen,
            )
            for h in members
        ],
        hints=_hints(members),
    )


def domain_of(url: str) -> str | None:
    host = urlsplit(url).hostname
    if not host:
        return None
    try:
        return registrable_domain(host) or host
    except NormalizationError:
        return host


def _hints(members: list[RevImgHit]) -> dict[str, list[str]]:
    out: dict[str, list[str]] = {}
    for h in members:
        for key in _HINT_KEYS:
            value = h.extra.get(key)
            values: list[Any] = value if isinstance(value, list) else [value]  # pyright: ignore[reportUnknownVariableType]
            for v in values:
                if isinstance(v, str) and v.strip() and v.strip() not in out.get(h.engine, []):
                    out.setdefault(h.engine, []).append(v.strip())
    return out
