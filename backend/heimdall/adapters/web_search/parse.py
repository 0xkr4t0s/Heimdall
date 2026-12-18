"""Pure parsing for web_search (04 §3 rule 2): a saved results page → WebSearchHit results, and the
text kept from a page read in read mode."""

from __future__ import annotations

import re
from urllib.parse import parse_qs, urlencode, urlsplit

from pydantic import BaseModel, Field, HttpUrl, ValidationError

from heimdall.adapters.browser_kit import Selectors, extract_items
from heimdall.graph.normalize import canonical_url

ENGINE = "duckduckgo"
_ENGINE_HOSTS = ("duckduckgo.com",)
_BLANK_LINES = re.compile(r"\n{3,}")
_TRAILING = re.compile(r"[ \t\u00a0]+\n")


class WebSearchHit(BaseModel):
    """One result of a web search, in the engine's order."""

    engine: str
    query: str
    rank: int = Field(ge=1)
    url: HttpUrl
    canonical_url: str  # 03 §3, so the same page found by other tools groups with it
    title: str | None = None
    snippet: str | None = None
    site_name: str | None = None  # the page's host
    evidence_sha256: str | None = None  # the captured results page this hit was parsed from


class WebPageText(BaseModel):
    """A result page read in read mode: its visible text as text evidence, or why there is none."""

    rank: int
    url: str  # the result's URL
    final_url: str | None = None  # where the browser ended up
    title: str | None = None
    text_sha256: str | None = None  # the text evidence item; None when the page wasn't read
    chars: int = 0
    truncated: bool = False
    error: str | None = None


def search_url(base: str, query: str, region: str | None = None) -> str:
    """The results page for `query`; `region` is the engine's region code, e.g. "de-de"."""
    params = {"q": query}
    if region:
        params["kl"] = region
    return f"{base.split('?', 1)[0]}?{urlencode(params)}"


def _is_engine(host: str) -> bool:
    return any(host == h or host.endswith("." + h) for h in _ENGINE_HOSTS)


def target_url(href: str | None) -> str | None:
    """The page a result link leads to. The engine wraps links in its own redirect
    (`//duckduckgo.com/l/?uddg=<url>`); adverts go through `/y.js` and are dropped."""
    if not href:
        return None
    parts = urlsplit(href)
    if parts.scheme not in ("http", "https") or not parts.hostname:
        return None
    if _is_engine(parts.hostname.lower()):
        if parts.path.rstrip("/") != "/l":
            return None  # an advert or one of the engine's own pages
        wrapped = parse_qs(parts.query).get("uddg", [""])[0]
        inner = urlsplit(wrapped)
        if inner.scheme not in ("http", "https") or not inner.hostname:
            return None
        return wrapped
    return href


def parse_results(
    html: str,
    sel: Selectors,
    *,
    query: str,
    base_url: str,
    evidence_sha256: str | None = None,
    max_results: int = 10,
) -> list[WebSearchHit]:
    """Hits in page order, each page once. Adverts and rows without a usable link are skipped."""
    rows = extract_items(html, sel.at("results.item"), sel.at("results.fields"), base_url=base_url)
    hits: list[WebSearchHit] = []
    seen: set[str] = set()
    for row in rows:
        url = target_url(row["href"])
        if url is None:
            continue
        canonical = canonical_url(url)
        if canonical in seen:
            continue
        try:
            hit = WebSearchHit(
                engine=ENGINE,
                query=query,
                rank=len(hits) + 1,
                url=url,  # pyright: ignore[reportArgumentType]
                canonical_url=canonical,
                title=row["title"],
                snippet=row["snippet"],
                site_name=(urlsplit(url).hostname or "").lower() or None,
                evidence_sha256=evidence_sha256,
            )
        except ValidationError:
            continue
        seen.add(canonical)
        hits.append(hit)
        if len(hits) >= max_results:
            break
    return hits


def page_text(title: str | None, body: str, max_chars: int) -> tuple[str, bool]:
    """The text kept from a read page: its title on the first line, then the visible text with
    trailing spaces and runs of blank lines removed, cut at `max_chars`. Returns (text, was cut);
    the text is empty when the page shows none."""
    visible = _BLANK_LINES.sub("\n\n", _TRAILING.sub("\n", body.replace("\r\n", "\n"))).strip()
    if not visible:
        return "", False
    head = " ".join((title or "").split())
    text = f"{head}\n\n{visible}" if head and not visible.startswith(head) else visible
    cut = len(text) > max_chars
    return (text[:max_chars].rstrip() if cut else text) + "\n", cut
