"""Global search over notes, evidence text and job results (CORE-007, M2.9).

One ranked list across the generated tsvector columns of migration 0005 (core.fts). Snippets come
from `ts_headline`, computed for the returned page only. Entities join once the statements store
exists (M2.2). Tombstoned evidence is never returned.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from datetime import datetime
from typing import Any, Literal

from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.core import fts

Kind = Literal["note", "evidence", "result"]
KINDS: tuple[Kind, ...] = ("note", "evidence", "result")
MAX_LIMIT = 100

# Private-use characters mark the matched words; split out into segments before they leave here.
_START, _STOP = "", ""
_HEADLINE = (
    f"MaxFragments=2, MaxWords=28, MinWords=10, ShortWord=2, "
    f'FragmentDelimiter=" … ", StartSel={_START}, StopSel={_STOP}'
)
_WS = re.compile(r"\s+")
_RESULT_STRINGS = (
    "(SELECT string_agg(v #>> '{}', ' · ') FROM "
    "jsonb_path_query(r.payload, 'strict $.** ? (@.type() == \"string\")') v)"
)
# Normalisation 32: rank / (rank + 1), so scores from different kinds sit in the same 0..1 range.
_RANK = "ts_rank_cd({vec}, q.query, 32)"

# Every source names its columns: UNION takes the names of whichever comes first.
# The SQL below is built from constants only; the operator's words and IDs are always bound (:q, ...).

_SOURCES: dict[Kind, str] = {
    "note": f"""
        SELECT 'note' AS kind, n.id AS id, n.case_id, n.updated_at AS ts,
            {_RANK.format(vec="n.search_tsv")} AS rank
        FROM core.note n, q
        WHERE n.search_tsv @@ q.query {{case_filter:n}}""",
    "evidence": f"""
        SELECT 'evidence' AS kind, e.sha256 AS id, e.case_id, e.captured_at AS ts,
            {_RANK.format(vec="e.text_extracted")} AS rank
        FROM evidence.item e, q
        WHERE e.text_extracted @@ q.query AND e.deleted_at IS NULL {{case_filter:e}}""",
    "result": f"""
        SELECT 'result' AS kind, r.id AS id, j.case_id, r.created_at AS ts,
            {_RANK.format(vec="r.search_tsv")} AS rank
        FROM jobs.run_result r
        JOIN jobs.adapter_run ar ON ar.id = r.run_id
        JOIN jobs.job j ON j.id = ar.job_id, q
        WHERE r.search_tsv @@ q.query {{case_filter:j}}""",
}

_PAGE = f"""
WITH q AS (SELECT {fts.tsquery(":q")} AS query),
hits AS ({{union}}
    ORDER BY rank DESC, ts DESC, id
    LIMIT :limit OFFSET :offset)
SELECT h.kind, h.id, h.case_id, c.title AS case_title, h.ts, h.rank,
    n.body_md AS note_body,
    e.mime, e.original_name, e.adapter AS evidence_adapter, e.derived_from_sha256,
    e.transform ->> 'op' AS op,
    r.kind AS result_kind, ar.adapter AS result_adapter, ar.id AS run_id, ar.job_id,
    ts_headline('english',
        left(CASE h.kind
            WHEN 'note' THEN n.body_md
            WHEN 'evidence' THEN e.text_content
            ELSE {_RESULT_STRINGS} END, {fts.INDEX_CHARS}),
        q.query, '{_HEADLINE}') AS headline
FROM hits h
JOIN core.case c ON c.id = h.case_id
CROSS JOIN q
LEFT JOIN core.note n ON h.kind = 'note' AND n.id = h.id
LEFT JOIN evidence.item e ON h.kind = 'evidence' AND e.sha256 = h.id AND e.case_id = h.case_id
LEFT JOIN jobs.run_result r ON h.kind = 'result' AND r.id = h.id
LEFT JOIN jobs.adapter_run ar ON ar.id = r.run_id
ORDER BY h.rank DESC, h.ts DESC, h.id
"""


@dataclass(frozen=True)
class Segment:
    text: str
    match: bool


@dataclass(frozen=True)
class Hit:
    kind: Kind
    id: str  # note ID, evidence sha256 or result ID
    case_id: str
    case_title: str
    title: str
    snippet: list[Segment]
    rank: float
    ts: datetime
    detail: dict[str, Any] = field(default_factory=dict[str, Any])


@dataclass(frozen=True)
class Page:
    items: list[Hit]
    next_offset: int | None


async def search(
    session: AsyncSession,
    query: str,
    *,
    case_id: str | None = None,
    kinds: list[Kind] | None = None,
    limit: int = 20,
    offset: int = 0,
) -> Page:
    """The best matches for `query` (web-search syntax), best first."""
    limit = max(1, min(limit, MAX_LIMIT))
    wanted: list[Kind] = [k for k in KINDS if not kinds or k in kinds]
    usable = await session.scalar(text(f"SELECT numnode({fts.tsquery(':q')}) > 0"), {"q": query})
    if not usable or not wanted:
        return Page(items=[], next_offset=None)
    union = "\n    UNION ALL".join(_with_case_filter(_SOURCES[k], case_id is not None) for k in wanted)
    params: dict[str, Any] = {"q": query, "limit": limit + 1, "offset": offset}
    if case_id is not None:
        params["case_id"] = case_id
    rows = list((await session.execute(text(_PAGE.replace("{union}", union)), params)).mappings())
    items = [_hit(row) for row in rows[:limit]]
    return Page(items=items, next_offset=offset + limit if len(rows) > limit else None)


def _with_case_filter(sql: str, on: bool) -> str:
    for alias in ("n", "e", "j"):
        sql = sql.replace(f"{{case_filter:{alias}}}", f"AND {alias}.case_id = :case_id" if on else "")
    return sql


def _hit(row: Any) -> Hit:
    kind: Kind = row["kind"]
    detail: dict[str, Any]
    if kind == "note":
        title = _note_title(row["note_body"] or "")
        detail = {}
    elif kind == "evidence":
        title = row["original_name"] or f"{row['id'][:12]}…"
        detail = {
            "mime": row["mime"],
            "adapter": row["evidence_adapter"],
            "derived_from_sha256": row["derived_from_sha256"],
            "op": row["op"],
        }
    else:
        title = row["result_kind"]
        detail = {
            "result_kind": row["result_kind"],
            "adapter": row["result_adapter"],
            "run_id": row["run_id"],
            "job_id": row["job_id"],
        }
    return Hit(
        kind=kind,
        id=row["id"],
        case_id=row["case_id"],
        case_title=row["case_title"],
        title=title,
        snippet=segments(row["headline"] or ""),
        rank=float(row["rank"]),
        ts=row["ts"],
        detail=detail,
    )


def _note_title(body: str) -> str:
    first = next((line.strip() for line in body.splitlines() if line.strip()), "")
    first = first.lstrip("#>*- ").strip()
    return first[:120] + ("…" if len(first) > 120 else "")


def segments(headline: str) -> list[Segment]:
    """`ts_headline` output as plain and matched runs, so no markup ever reaches the UI."""
    out: list[Segment] = []
    for i, part in enumerate(headline.split(_START)):
        if i == 0:
            plain, matched = part, ""
        else:
            matched, _, plain = part.partition(_STOP)
        if matched:
            out.append(Segment(_WS.sub(" ", matched), True))
        plain = _WS.sub(" ", plain.replace(_STOP, ""))
        if plain:
            out.append(Segment(plain, False))
    return out
