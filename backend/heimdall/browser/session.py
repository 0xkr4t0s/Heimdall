"""Browser sessions for browser adapters (04 §5, 06 §2-3).

One Chromium per run, launched on the run's leased profile with the run's egress route, so cookies
and consent state persist between runs while a crash or a hang never outlives its run (NFR-003).
"""

from __future__ import annotations

import contextlib
from dataclasses import dataclass, field

from playwright.async_api import BrowserContext, Page, Playwright, async_playwright
from playwright.async_api import Error as PlaywrightError

from heimdall.browser.profiles import Profile
from heimdall.core.config import BrowserSettings
from heimdall.core.egress import ResolvedRoute, browser_launch_options
from heimdall.core.errors import SourceUnavailable


@dataclass
class PlaywrightSession:
    """What a browser adapter gets as `ctx.browser`."""

    page: Page
    context: BrowserContext
    profile: str  # "<source_key>/<n>", for logs and the hand-off view
    browser_version: str | None
    _playwright: Playwright = field(repr=False)

    async def close(self) -> None:
        with contextlib.suppress(PlaywrightError):
            await self.context.close()
        with contextlib.suppress(PlaywrightError):
            await self._playwright.stop()


async def open_session(
    profile: Profile, route: ResolvedRoute, settings: BrowserSettings
) -> PlaywrightSession:
    pw = await async_playwright().start()
    try:
        context = await pw.chromium.launch_persistent_context(
            str(profile.path),
            **browser_launch_options(route, settings),  # pyright: ignore[reportArgumentType]
        )
    except PlaywrightError as exc:
        await pw.stop()
        raise SourceUnavailable(f"browser failed to start: {str(exc).splitlines()[0]}") from exc
    try:
        page = context.pages[0] if context.pages else await context.new_page()
        version = await _version(context, page)
    except PlaywrightError as exc:
        with contextlib.suppress(PlaywrightError):
            await context.close()
        await pw.stop()
        raise SourceUnavailable(f"browser failed to start: {str(exc).splitlines()[0]}") from exc
    return PlaywrightSession(
        page=page, context=context, profile=profile.label, browser_version=version, _playwright=pw
    )


async def _version(context: BrowserContext, page: Page) -> str | None:
    """e.g. "chromium 153.0.8010.12" (NFR-012). A persistent context has no Browser object, so ask CDP."""
    cdp = await context.new_cdp_session(page)
    try:
        product = str((await cdp.send("Browser.getVersion")).get("product", ""))
    finally:
        await cdp.detach()
    _, _, number = product.partition("/")
    return f"chromium {number}" if number else None
