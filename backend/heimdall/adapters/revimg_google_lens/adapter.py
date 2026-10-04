"""revimg_google_lens: reverse image search on Google Lens through its web UI (MV-003, 04 §5.3).

Flow: open Google Images → camera button → "upload a file" → wait for the Lens results (a
reCAPTCHA is handed to the operator) → open "Exact matches" → capture the page as evidence →
parse the matches from that HTML → resolve each match's `/goto` link to the page it names.

Resolving reads only the redirect's Location header (no redirects followed), through the browser
context's request client, so it uses the run's egress route and cookies and never touches the
destination sites themselves.
"""

from __future__ import annotations

import contextlib

from playwright.async_api import Page
from playwright.async_api import TimeoutError as PlaywrightTimeout

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.browser_kit import capture_page, load_selectors, pause, wait_for_ready
from heimdall.adapters.revimg_google_lens.parse import parse_exact, to_hit
from heimdall.adapters.revimg_kit import RevImgInput, query_image
from heimdall.fusion.hits import RevImgHit

SEL = load_selectors(__file__)
EXACT_TAB_WAIT_S = 15  # the Lens page adds its tabs after the first paint
REDIRECTS = frozenset({301, 302, 303, 307, 308})


class RevImgGoogleLens(Adapter):
    meta = load_meta(__file__)
    Input = RevImgInput
    Result = RevImgHit

    async def run(self, ctx: RunContext, inp: RevImgInput) -> RunSummary:
        image = await query_image(ctx, inp)
        page = ctx.browser.page
        await ctx.rate.acquire()  # one search
        await ctx.progress(5, "Opening Google Images")
        await page.goto(str(ctx.config["start_url"]), wait_until="domcontentloaded")
        await wait_for_ready(ctx, SEL, SEL.at("start.ready"))
        await pause()

        await ctx.progress(15, "Uploading the image")
        await page.locator(SEL.at("start.camera_button")).first.click()
        await pause(0.5, 1.5)
        async with page.expect_file_chooser(timeout=15_000) as chooser:
            await page.locator(SEL.at("start.upload_link")).first.click()
        await (await chooser.value).set_files(str(image.path))
        await wait_for_ready(ctx, SEL, SEL.at("results.ready"), timeout_s=90)

        exact = page.locator(SEL.at("results.exact_tab")).first
        with contextlib.suppress(PlaywrightTimeout):
            await exact.wait_for(timeout=EXACT_TAB_WAIT_S * 1000)
        if not await exact.count():
            await capture_page(ctx)
            return RunSummary(message="Google showed no exact matches", results=0, evidence=2)
        await pause()
        await ctx.progress(35, "Opening the exact matches")
        await exact.click()
        await page.wait_for_load_state("domcontentloaded")
        await wait_for_ready(ctx, SEL, SEL.at("results.item"), timeout_s=60)

        capture = await capture_page(ctx)
        matches = parse_exact(capture.html, SEL, base_url=page.url, max_results=inp.max_results)
        await ctx.progress(50, f"Found {len(matches)} exact matches; resolving their pages")
        hits = 0
        for i, match in enumerate(matches, start=1):
            if ctx.cancelled.is_set():
                break
            url = await resolve(page, match.goto)
            if url is None:
                ctx.log.warning("google_lens.unresolved", position=i)
            elif "google." in url and "/sorry/" in url:
                ctx.log.warning("google_lens.challenge_while_resolving", resolved=hits)
                break  # keep what we have; the next run will meet the challenge up front
            else:
                hits += 1
                await ctx.result(
                    to_hit(
                        match,
                        page_url=url,
                        rank=hits,
                        frame_sha256=inp.image_sha256,
                        evidence_sha256=capture.html_ref.sha256,
                    )
                )
                await ctx.progress(50 + 50 * i / len(matches), f"{hits} pages")
            await pause(0.3, 0.9)
        return RunSummary(message=f"{hits} pages contain the image", results=hits, evidence=2)


async def resolve(page: Page, goto: str) -> str | None:
    """The page a Google `/goto` link points to, from its redirect, without following it."""
    response = await page.context.request.get(goto, max_redirects=0, timeout=15_000)
    location = response.headers.get("location", "")
    return location if response.status in REDIRECTS and location.startswith(("http://", "https://")) else None
