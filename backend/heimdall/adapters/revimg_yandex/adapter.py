"""revimg_yandex: reverse image search on Yandex Images through its web UI (MV-003, 04 §5.3).

Flow: open Yandex Images → upload the query image → wait for the search-by-image page (a CAPTCHA
is handed to the operator) → open its "Sites" page (pages that contain the image) → scroll for
more → capture the page as evidence → parse the hits from that same HTML.
"""

from __future__ import annotations

import asyncio
import time

from playwright.async_api import Page

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.browser_kit import capture_page, load_selectors, pause, wait_for_ready
from heimdall.adapters.revimg_kit import RevImgInput, query_image
from heimdall.adapters.revimg_yandex.parse import parse_sites, sites_url
from heimdall.core.errors import ParseError, SourceUnavailable
from heimdall.fusion.hits import RevImgHit

SEL = load_selectors(__file__)
MAX_SCROLLS = 10
LIST_TIMEOUT_S = 45.0  # how long the Sites list may keep showing loading placeholders, per attempt


class RevImgYandex(Adapter):
    meta = load_meta(__file__)
    Input = RevImgInput
    Result = RevImgHit

    async def run(self, ctx: RunContext, inp: RevImgInput) -> RunSummary:
        image = await query_image(ctx, inp)
        page = ctx.browser.page
        await ctx.rate.acquire()  # one search
        await ctx.progress(5, "Opening Yandex Images")
        await page.goto(str(ctx.config["start_url"]), wait_until="domcontentloaded")
        await wait_for_ready(ctx, SEL, SEL.at("start.ready"))
        await pause()

        await ctx.progress(15, "Uploading the image")
        await page.locator(SEL.at("start.file_input")).first.set_input_files(str(image.path))
        await wait_for_ready(ctx, SEL, SEL.at("results.ready"), timeout_s=90)
        target = sites_url(page.url)
        if target is None:
            raise ParseError(f"search-by-image page without a cbir_id: {page.url}")
        await pause()

        await ctx.progress(40, "Opening the pages that contain the image")
        await page.goto(target, wait_until="domcontentloaded")
        await wait_for_ready(ctx, SEL, SEL.at("results.sites_ready"))
        await _wait_for_list(ctx, page)
        found = await _load_more(ctx, page, SEL.at("results.item"), inp.max_results)
        await ctx.progress(70, f"Found {found} pages; capturing them")

        capture = await capture_page(ctx)
        hits = parse_sites(
            capture.html,
            SEL,
            frame_sha256=inp.image_sha256,
            base_url=page.url,
            evidence_sha256=capture.html_ref.sha256,
            max_results=inp.max_results,
        )
        for hit in hits:
            await ctx.result(hit)
        await ctx.progress(100, f"{len(hits)} results")
        return RunSummary(message=f"{len(hits)} pages contain the image", results=len(hits), evidence=2)


async def _wait_for_list(ctx: RunContext, page: Page) -> None:
    """Until the Sites list has items, or the page has finished loading without any.

    The page can show its frame and then re-render into loading placeholders, so neither "the page
    is there" nor "no items yet" means "no results". Placeholders that outlast LIST_TIMEOUT_S get
    one reload; if they're still there, the run fails as SourceUnavailable (retried) rather than
    reporting a false "nothing found".
    """
    item, loading, done = SEL.at("results.item"), SEL.at("results.loading"), SEL.at("results.sites_ready")
    reloaded = False
    deadline = time.monotonic() + LIST_TIMEOUT_S
    while True:
        if ctx.cancelled.is_set():
            raise asyncio.CancelledError
        if await page.locator(item).count():
            return
        if not await page.locator(loading).count() and await page.locator(done).count():
            return  # loaded, and Yandex found no pages
        if time.monotonic() > deadline:
            if reloaded:
                raise SourceUnavailable("Yandex kept showing loading placeholders instead of results")
            ctx.log.warning("yandex.results_stuck_loading", url=page.url)
            reloaded = True
            await page.reload(wait_until="domcontentloaded")
            deadline = time.monotonic() + LIST_TIMEOUT_S
        await asyncio.sleep(0.5)


async def _load_more(ctx: RunContext, page: Page, item: str, wanted: int) -> int:
    """Scroll until `wanted` items are on the page or two scrolls in a row add nothing."""
    count = await page.locator(item).count()
    still = 0
    for _ in range(MAX_SCROLLS):
        if count >= wanted or still >= 2 or ctx.cancelled.is_set():
            break
        await page.mouse.wheel(0, 4000)
        await asyncio.sleep(1.5)
        new = await page.locator(item).count()
        still = still + 1 if new == count else 0
        count = new
    return count
