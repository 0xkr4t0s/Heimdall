"""Pure parsing for revimg_google_lens (04 §3 rule 2): the "Exact matches" page → matches.

Google hides each result's destination behind `/goto?url=<token>`; the adapter resolves those
(a redirect) and builds the hits with `to_hit`.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from datetime import UTC, datetime
from urllib.parse import urljoin

from selectolax.lexbor import LexborHTMLParser

from heimdall.adapters.browser_kit import Selectors, extract_items
from heimdall.adapters.revimg_kit import parse_size
from heimdall.fusion.hits import RevImgHit

ENGINE = "google_lens"
_MONTHS = {m: i for i, m in enumerate(
    ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"], start=1
)}  # fmt: skip
_DAY_MONTH_YEAR = re.compile(r"^(\d{1,2})\s+([A-Za-z]+)\.?\s+(\d{4})$")  # 3 Nov 2024, 15 Sept 2026
_MONTH_DAY_YEAR = re.compile(r"^([A-Za-z]+)\.?\s+(\d{1,2}),\s+(\d{4})$")  # Nov 3, 2024


@dataclass(frozen=True)
class ExactMatch:
    goto: str  # absolute https://www.google.com/goto?url=… link; resolves to the page
    page_title: str | None
    site_name: str | None
    published: datetime | None  # the date Google shows next to the match
    width: int | None
    height: int | None


def parse_date(text: str) -> datetime | None:
    for pattern, (d, m, y) in ((_DAY_MONTH_YEAR, (1, 2, 3)), (_MONTH_DAY_YEAR, (2, 1, 3))):
        match = pattern.match(text.strip())
        if match:
            month = _MONTHS.get(match.group(m)[:3].lower())
            if month:
                try:
                    return datetime(int(match.group(y)), month, int(match.group(d)), tzinfo=UTC)
                except ValueError:
                    return None
    return None


def parse_exact(html: str, sel: Selectors, *, base_url: str, max_results: int = 50) -> list[ExactMatch]:
    tree = LexborHTMLParser(html)
    rows = extract_items(html, sel.at("results.item"), sel.at("results.fields"), base_url=base_url)
    nodes = tree.css(sel.at("results.item"))
    matches: list[ExactMatch] = []
    for row, node in zip(rows, nodes, strict=True):
        if not row["goto"]:
            continue
        meta = [s.text().strip() for s in node.css(sel.at("results.meta")) if s.text().strip()]
        published = next((d for d in map(parse_date, meta) if d), None)
        width, height = next(
            (parse_size(m.replace(",", "")) for m in meta if parse_size(m.replace(",", ""))[0]), (None, None)
        )
        leaves = [n.text(deep=False).strip() for n in node.css("*") if n.text(deep=False).strip()]
        site = leaves[-1] if leaves and leaves[-1] not in (*meta, row["page_title"], "·") else None
        matches.append(
            ExactMatch(
                goto=urljoin(base_url, row["goto"]),
                page_title=row["page_title"],
                site_name=site,
                published=published,
                width=width,
                height=height,
            )
        )
        if len(matches) >= max_results:
            break
    return matches


def to_hit(
    match: ExactMatch, *, page_url: str, rank: int, frame_sha256: str, evidence_sha256: str | None
) -> RevImgHit:
    return RevImgHit.make(
        engine=ENGINE,
        frame_sha256=frame_sha256,
        rank=rank,
        page_url=page_url,
        page_title=match.page_title,
        site_name=match.site_name,
        match_type="exact",  # the "Exact matches" tab
        first_seen=match.published,
        width=match.width,
        height=match.height,
        extra={k: v for k, v in {"evidence_sha256": evidence_sha256}.items() if v},
    )
