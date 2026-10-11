"""Near-duplicate finder (MV-014): images and frames in a case that look like other evidence.

Every image gets a 64-bit pHash at capture (03 §4, ADR-0015), so the comparison runs in Postgres
as `bit_count(a # b)` over all live evidence in every case. The threshold matches keyframe dedup
and fusion grouping (Hamming distance ≤ 6).
"""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime

from sqlalchemy import Integer, and_, func, not_, select
from sqlalchemy.dialects.postgresql import BIT
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.orm import aliased

from heimdall.evidence.models import EvidenceItem

DEFAULT_MAX_DISTANCE = 6
MAX_DISTANCE_LIMIT = 16  # beyond this, unrelated images start to match
DEFAULT_PER_ITEM = 20


@dataclass(frozen=True)
class Match:
    sha256: str
    case_id: str
    distance: int
    mime: str
    original_name: str | None
    captured_at: datetime
    origin: str
    derived_from_sha256: str | None


@dataclass(frozen=True)
class NearDuplicates:
    sha256: str  # the item in the case asked about
    total: int  # all matches; `matches` holds the closest `per_item`
    matches: list[Match]


async def find_for_case(
    session: AsyncSession,
    case_id: str,
    *,
    max_distance: int = DEFAULT_MAX_DISTANCE,
    per_item: int = DEFAULT_PER_ITEM,
) -> list[NearDuplicates]:
    """Each image in the case that has near-duplicates, closest matches first.

    Matches come from all cases, this one included; the same bytes in another case count (distance
    0). Deleted evidence on either side is left out.
    """
    if not 0 <= max_distance <= MAX_DISTANCE_LIMIT:
        raise ValueError(f"max_distance must be between 0 and {MAX_DISTANCE_LIMIT}")
    a, b = aliased(EvidenceItem), aliased(EvidenceItem)
    distance = func.bit_count(a.phash.op("#", return_type=BIT(64))(b.phash), type_=Integer)
    order = (distance, b.captured_at.desc(), b.sha256, b.case_id)
    pairs = (
        select(
            a.sha256.label("item"),
            b.sha256,
            b.case_id,
            distance.label("distance"),
            b.mime,
            b.original_name,
            b.captured_at,
            b.origin,
            b.derived_from_sha256,
            func.row_number().over(partition_by=a.sha256, order_by=order).label("rank"),
            func.count().over(partition_by=a.sha256).label("total"),
        )
        .select_from(a)
        .join(b, and_(b.phash.is_not(None), b.deleted_at.is_(None)))
        .where(
            a.case_id == case_id,
            a.phash.is_not(None),
            a.deleted_at.is_(None),
            not_(and_(b.sha256 == a.sha256, b.case_id == a.case_id)),
            distance <= max_distance,
        )
        .subquery()
    )
    rows = (
        await session.execute(
            select(pairs).where(pairs.c.rank <= per_item).order_by(pairs.c.item, pairs.c.rank)
        )
    ).all()
    found: dict[str, NearDuplicates] = {}
    for r in rows:
        group = found.setdefault(r.item, NearDuplicates(sha256=r.item, total=r.total, matches=[]))
        group.matches.append(
            Match(
                sha256=r.sha256,
                case_id=r.case_id,
                distance=r.distance,
                mime=r.mime,
                original_name=r.original_name,
                captured_at=r.captured_at,
                origin=r.origin,
                derived_from_sha256=r.derived_from_sha256,
            )
        )
    return list(found.values())
