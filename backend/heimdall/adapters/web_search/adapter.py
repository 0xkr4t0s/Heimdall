"""web_search: search the open web for a name, a phrase or a shop sign (GEO-023, MG.5e, 13 §6).

Flow: open the engine's results page for the terms (a challenge is handed to the operator; an outright
refusal fails the run as Blocked) → capture
it as evidence → parse the ranked results from that same HTML. In read mode, the first N result
pages are then opened one by one and the text each shows is kept as text evidence, so it is
searchable and can go to entity extraction; a page that can't be read is reported and skipped.

The terms go to a third party, so every run is noisy (06 §4) and the geolocation agent treats it as
an outside tool. Result links and everything a read page loads are checked against the platform's
own network (06 §8): internal addresses are never opened.
"""

from __future__ import annotations

import asyncio
import contextlib
from collections.abc import AsyncIterator
from typing import Any
from urllib.parse import urlsplit

from playwright.async_api import Error as PlaywrightError
from playwright.async_api import Page, Route
from playwright.async_api import TimeoutError as PlaywrightTimeout
from pydantic import BaseModel, Field, field_validator

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.browser_kit import capture_page, first_match, load_selectors, pause, wait_for_ready
from heimdall.adapters.web_search.parse import (
    WebPageText,
    WebSearchHit,
    page_text,
    parse_results,
    search_url,
)
from heimdall.core.egress import check_public_url
from heimdall.core.errors import Blocked, InvalidInput
from heimdall.core.timeutil import utcnow
from heimdall.evidence.types import EvidenceRef
from heimdall.fusion.fuse import domain_of

SEL = load_selectors(__file__)
MAX_RESULTS = 30  # one results page
MAX_READ = 5
_INNER_TEXT = "() => (document.body ? document.body.innerText : '')"


class WebSearchInput(BaseModel):
    query: str = Field(
        min_length=1,
        max_length=300,
        title="Search terms",
        description="A name, a phrase or the text of a sign; quote a phrase to match it exactly",
    )
    max_results: int = Field(default=10, ge=1, le=MAX_RESULTS, title="Max results")
    region: str | None = Field(
        default=None,
        pattern=r"^[a-z]{2}-[a-z]{2,3}$",
        title="Region",
        description='The engine\'s region code, e.g. "de-de" or "ru-ru"; empty for no region',
    )
    read: int = Field(
        default=0,
        ge=0,
        le=MAX_READ,
        title="Read the first N pages",
        description="Open the first N result pages and keep the text each shows as text evidence",
    )

    @field_validator("query")
    @classmethod
    def _terms(cls, query: str) -> str:
        query = " ".join(query.split())
        if not query:
            raise ValueError("the search terms are empty")
        return query


class WebSearch(Adapter):
    meta = load_meta(__file__)
    Input = WebSearchInput
    Result = WebSearchHit

    def noisy(self, inp: WebSearchInput) -> bool:
        return True  # the terms leave for a third party

    async def run(self, ctx: RunContext, inp: WebSearchInput) -> RunSummary:
        page = ctx.browser.page
        url = search_url(str(ctx.config["search_url"]), inp.query, inp.region)
        await ctx.rate.acquire()  # one search
        await ctx.progress(5, "Searching the web")
        await page.goto(url, wait_until="domcontentloaded")
        await wait_for_ready(ctx, SEL, SEL.at("results.ready"))
        if await first_match(page, [SEL.at("results.blocked")]) is not None:
            raise Blocked("the search engine refused this exit; try another egress route or profile")
        await pause()

        await ctx.progress(40, "Capturing the results page")
        capture = await capture_page(ctx)
        hits = parse_results(
            capture.html,
            SEL,
            query=inp.query,
            base_url=page.url,
            evidence_sha256=capture.html_ref.sha256,
            max_results=inp.max_results,
        )
        for hit in hits:
            await ctx.result(hit)
        evidence = 2
        message = f"{len(hits)} results for {inp.query!r}"
        results = len(hits)

        to_read = hits[: inp.read]
        if to_read:
            read = 0
            async with _public_only(page) as refused:
                for n, hit in enumerate(to_read):
                    if ctx.cancelled.is_set():
                        raise asyncio.CancelledError
                    await ctx.progress(50 + 45 * n / len(to_read), f"Reading {hit.site_name or hit.url}")
                    if n:
                        await pause()
                    outcome = await _read(ctx, page, hit, refused)
                    await ctx.result(outcome)
                    read += outcome.text_sha256 is not None
            with contextlib.suppress(PlaywrightError):
                await page.goto("about:blank")
            evidence += read
            results += len(to_read)
            message += f"; read {read} of {len(to_read)} pages"
        await ctx.progress(100, message)
        return RunSummary(message=message, results=results, evidence=evidence)


@contextlib.asynccontextmanager
async def _public_only(page: Page) -> AsyncIterator[list[str]]:
    """While reading result pages, fail every request to the platform's own network (06 §8) before
    it is sent: a page's own address, a sub-resource, a script's navigation and each hop of a
    redirect. Yields the refused URLs.

    Two hooks, because neither sees everything: Playwright's routing covers every frame but not
    redirect hops; the page's own DevTools session pauses those too."""
    refused: list[str] = []
    pending: set[asyncio.Task[None]] = set()

    async def guard(route: Route) -> None:
        url = route.request.url
        if _internal(url, web_only=False) is not None:
            refused.append(url)
            await route.abort("blockedbyclient")
            return
        await route.fallback()

    async def decide(event: dict[str, Any]) -> None:
        url = str(event["request"]["url"])
        with contextlib.suppress(PlaywrightError):
            if _internal(url, web_only=False) is not None:
                refused.append(url)
                await cdp.send(
                    "Fetch.failRequest", {"requestId": event["requestId"], "errorReason": "BlockedByClient"}
                )
            else:
                await cdp.send("Fetch.continueRequest", {"requestId": event["requestId"]})

    def on_paused(event: dict[str, Any]) -> None:
        task = asyncio.get_running_loop().create_task(decide(event))
        pending.add(task)
        task.add_done_callback(pending.discard)

    cdp = await page.context.new_cdp_session(page)
    cdp.on("Fetch.requestPaused", on_paused)
    await cdp.send("Fetch.enable", {"patterns": [{"urlPattern": "*", "requestStage": "Request"}]})
    await page.route("**/*", guard)
    try:
        yield refused
    finally:
        with contextlib.suppress(PlaywrightError):
            await page.unroute("**/*", guard)
        with contextlib.suppress(PlaywrightError):
            await cdp.send("Fetch.disable")
            await cdp.detach()


def _internal(url: str, *, web_only: bool = True) -> str | None:
    """Why `url` may not be opened, or None for a public http(s) address. With `web_only` off,
    other schemes (data:, blob:, about:) pass: they make no request."""
    if not url.startswith(("http://", "https://", "ws://", "wss://")):
        return "not a web address" if web_only else None
    try:
        check_public_url(url)
    except InvalidInput as exc:
        return exc.message
    return None


async def _read(ctx: RunContext, page: Page, hit: WebSearchHit, refused: list[str]) -> WebPageText:
    """Open one result page and keep its visible text. Never raises for a page that can't be read."""
    url = str(hit.url)
    timeout_s = float(ctx.config["read_timeout_s"])

    def skipped(error: str, final_url: str | None = None) -> WebPageText:
        ctx.log.info("web_search.read_skipped", url=url, error=error)
        return WebPageText(rank=hit.rank, url=url, final_url=final_url, error=error)

    why = _internal(url)
    if why is not None:
        return skipped(why)
    refused.clear()
    try:
        response = await page.goto(url, wait_until="domcontentloaded", timeout=timeout_s * 1000)
    except PlaywrightTimeout:
        return skipped(f"did not load within {timeout_s:g}s")
    except PlaywrightError as exc:
        first = str(exc).splitlines()[0]
        if refused:
            return skipped(f"led to an internal address ({urlsplit(refused[0]).hostname}); not opened")
        if "Download is starting" in first:
            return skipped("a file download, not a page")
        return skipped(f"could not open: {first[:200]}")
    final_url = page.url
    why = _internal(final_url)
    if why is not None:  # a redirect the request guard didn't see
        with contextlib.suppress(PlaywrightError):
            await page.goto("about:blank")
        return skipped(f"led to an internal address; not read ({why})")
    if response is not None and response.status >= 400:
        return skipped(f"HTTP {response.status}", final_url)
    with contextlib.suppress(PlaywrightError):
        await page.wait_for_load_state("load", timeout=5000)
    try:
        if await first_match(page, SEL.at("read.challenge")) is not None:
            return skipped("a challenge page; capture it by hand with Page capture", final_url)
        title = (await page.title()) or None
        body = str(await page.evaluate(_INNER_TEXT))
    except PlaywrightError as exc:
        return skipped(f"could not read: {str(exc).splitlines()[0][:200]}", final_url)
    final_url = page.url
    if _internal(final_url) is not None:  # a script moved the page on while it was being read
        return skipped("led to an internal address; not read")
    text, truncated = page_text(title, body, int(float(ctx.config["read_max_chars"])))
    if not text:
        return skipped("the page shows no text", final_url)
    host = (urlsplit(final_url).hostname or "page").lower()
    ref = await ctx.capture(
        text.encode(),
        mime="text/plain",
        source_url=final_url,
        original_name=f"{hit.rank:02d}-{host}.txt",
    )
    await _emit(ctx, hit, final_url, title, ref)
    return WebPageText(
        rank=hit.rank,
        url=url,
        final_url=final_url,
        title=title,
        text_sha256=ref.sha256,
        chars=len(text),
        truncated=truncated,
    )


async def _emit(
    ctx: RunContext, hit: WebSearchHit, final_url: str, title: str | None, text: EvidenceRef
) -> None:
    """The text read and the web result it documents, as capture_page writes a captured page
    (GRAPH-001). Results that were only listed stay out of the graph, like reverse image hits."""
    url = str(hit.url)
    page_id = await ctx.emit_entity(
        "HyperText",
        {
            "title": title or hit.title or [],
            "sourceUrl": final_url,
            "retrievedAt": utcnow().isoformat(),
            "mimeType": "text/plain",
            "contentHash": text.sha256,
        },
        evidence=text,
    )
    await ctx.emit_entity(
        "HdWebResult",
        {
            "canonicalUrl": hit.canonical_url,
            "url": list(dict.fromkeys([url, final_url])),
            "title": title or hit.title or [],
            "domain": domain_of(url) or [],
            "engines": hit.engine,
            "proof": page_id,
        },
        evidence=text,
    )
