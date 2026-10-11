"""Fusion (MV-004/005, 08 §3): the golden set, grouping by URL and pHash, and the score."""

from __future__ import annotations

import json
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

from heimdall.core.config import FusionSettings
from heimdall.fusion.fuse import Thumb, fuse
from heimdall.fusion.hits import RevImgHit

GOLDEN = Path(__file__).with_name("fusion_golden.json")
F1, F2 = "a" * 64, "b" * 64


def _golden() -> dict[str, Any]:
    return json.loads(GOLDEN.read_text())


def _hit(**kw: Any) -> RevImgHit:
    return RevImgHit.make(**{"engine": "yandex", "frame_sha256": F1, "rank": 1, **kw})


def test_mv004_mv005_golden_set_groups_and_ranking() -> None:
    golden = _golden()
    assert golden["version"] == 1
    weights = FusionSettings(**golden["weights"])
    assert weights == FusionSettings(), "the golden set pins the default weights; update both together"
    hits = [RevImgHit.make(**h) for h in golden["hits"]]
    thumbs = {url: Thumb(**t) for url, t in golden["thumbs"].items()}

    groups = fuse(hits, thumbs, weights)

    got = [
        {
            "key": g.key,
            "score": g.score.total,
            "engines": g.engines,
            "frames": len(g.frames),
            "earliest": g.earliest.isoformat().replace("+00:00", "Z") if g.earliest else None,
            "urls": len(g.urls),
        }
        for g in groups
    ]
    assert got == golden["expected"]
    assert sum(len(g.hits) for g in groups) == len(hits)


def test_golden_top_group_carries_title_thumbnail_breakdown_and_hints() -> None:
    golden = _golden()
    groups = fuse(
        [RevImgHit.make(**h) for h in golden["hits"]],
        {url: Thumb(**t) for url, t in golden["thumbs"].items()},
    )
    top = groups[0]
    assert top.page_title == "Story"
    assert top.domain == "example.com"
    assert top.thumb_sha256 == "1" * 64
    assert top.score.model_dump() == {
        "engines": 3,
        "frames": 3,
        "exact": True,
        "engine_points": 6.0,
        "frame_points": 3.0,
        "exact_points": 2.0,
        "total": 11.0,
    }
    assert top.hints == {"yandex": ["A story about it"]}
    merged = groups[1]
    assert merged.urls == ["https://mirror.example.net/copy", "https://blog.example.org/post"]


def test_url_variants_are_one_group() -> None:
    groups = fuse(
        [
            _hit(page_url="https://Example.com/a/?utm_source=x#frag", engine="yandex"),
            _hit(page_url="https://example.com/a", engine="google_lens", frame_sha256=F2),
        ]
    )
    assert len(groups) == 1
    assert groups[0].engines == ["google_lens", "yandex"]
    assert groups[0].score.total == 2 * 2 + 2


def test_thumbnails_merge_at_the_threshold_and_not_past_it() -> None:
    base = 0x0F0F0F0F0F0F0F0F
    hits = [
        _hit(page_url="https://a.example.com/", thumb_url="https://t.example.net/a"),
        _hit(page_url="https://b.example.com/", thumb_url="https://t.example.net/b", rank=2),
    ]

    def thumbs(bits: int) -> dict[str, Thumb]:
        return {
            "https://t.example.net/a": Thumb(sha256="1" * 64, phash=f"{base:016x}"),
            "https://t.example.net/b": Thumb(sha256="2" * 64, phash=f"{base ^ ((1 << bits) - 1):016x}"),
        }

    assert len(fuse(hits, thumbs(6))) == 1
    assert len(fuse(hits, thumbs(7))) == 2
    assert len(fuse(hits, thumbs(7), FusionSettings(phash_max_distance=7))) == 1


def test_merging_is_transitive_through_a_middle_thumbnail() -> None:
    # b is 6 bits from a and from c; a and c are 12 apart, but b links them.
    hashes = {"a": 0, "b": 0b111111, "c": 0b111111 | (0b111111 << 6)}
    hits = [
        _hit(page_url=f"https://{k}.example.com/", thumb_url=f"https://t.example.net/{k}", rank=i + 1)
        for i, k in enumerate(hashes)
    ]
    thumbs = {
        f"https://t.example.net/{k}": Thumb(sha256=k * 64, phash=f"{v:016x}") for k, v in hashes.items()
    }
    [group] = fuse(hits, thumbs)
    assert len(group.urls) == 3


def test_hits_without_thumbnails_group_by_url_only() -> None:
    hits = [
        _hit(page_url="https://a.example.com/", thumb_url="https://t.example.net/a"),
        _hit(page_url="https://b.example.com/", thumb_url="https://t.example.net/a", rank=2),
    ]
    assert len(fuse(hits, {})) == 2  # not fetched yet: same thumbnail URL alone doesn't merge
    unhashable = {"https://t.example.net/a": Thumb(sha256="1" * 64, phash=None)}
    assert len(fuse(hits, unhashable)) == 2


def test_score_weights_are_configurable() -> None:
    hits = [_hit(page_url="https://a.example.com/", match_type="exact")]
    [group] = fuse(hits, weights=FusionSettings(engine_weight=5, frame_weight=0, exact_match_bonus=10))
    assert group.score.total == 15
    assert (group.score.engine_points, group.score.frame_points, group.score.exact_points) == (5, 0, 10)


def test_earliest_date_and_ties_are_deterministic() -> None:
    hits = [
        _hit(page_url="https://b.example.com/", rank=3, first_seen=datetime(2020, 1, 1, tzinfo=UTC)),
        _hit(page_url="https://a.example.com/", rank=3, first_seen=datetime(2018, 1, 1, tzinfo=UTC)),
        _hit(page_url="https://c.example.com/", rank=3),
        _hit(page_url="https://d.example.com/", rank=3),
    ]
    keys = [g.key for g in fuse(hits)]
    assert keys == [
        "https://a.example.com/",
        "https://b.example.com/",
        "https://c.example.com/",
        "https://d.example.com/",
    ]
    assert keys == [g.key for g in fuse(reversed(hits))]


def test_no_hits_no_groups() -> None:
    assert fuse([]) == []
