"""browser_warmup contract tests (04 §8): offline, against a fixture page in headless Chromium."""

from __future__ import annotations

from pathlib import Path

import pytest
from pydantic import ValidationError

from heimdall.adapters.browser_warmup import ADAPTER
from heimdall.adapters.browser_warmup.adapter import WarmupInput, WarmupResult
from heimdall.adapters.testing import FakeContext, fixture_browser, live_browser, serve_fixtures

FIXTURES = Path(__file__).parents[3] / "tests" / "fixtures" / "browser"


def test_borrows_the_target_adapters_browser() -> None:
    assert ADAPTER.browser_of(WarmupInput(adapter="revimg_yandex")) == "revimg_yandex"
    assert ADAPTER.meta.kind == "browser"


def test_adapter_name_is_validated() -> None:
    with pytest.raises(ValidationError):
        WarmupInput(adapter="../etc")


async def test_opens_the_start_page_and_waits_for_the_operator() -> None:
    with serve_fixtures(FIXTURES) as base:
        async with fixture_browser() as browser:
            seen: list[str] = []

            async def operator(_reason: str) -> None:
                seen.append(browser.page.url)

            ctx = FakeContext(ADAPTER, browser=browser, on_handoff=operator)
            inp = WarmupInput.model_validate(
                {"adapter": "revimg_yandex", "start_url": f"{base}/consent.html"}
            )
            summary = await ADAPTER.run(ctx, inp)
    assert seen == [f"{base}/consent.html"]
    assert "revimg_yandex" in ctx.handoffs[0]
    assert ctx.results == [WarmupResult(profile="fixture/0")] and summary.results == 1


# ---- live canary (08 §5): run by hand or nightly, never in CI ----


@pytest.mark.live
async def test_canary_opens_a_public_page(tmp_path: Path) -> None:
    """The real browser, launched with the worker's options, opens a stable public page and hands
    it over; the stand-in operator resumes at once."""
    async with live_browser(tmp_path / "profile", headless=True) as browser:
        titles: list[str] = []

        async def operator(_reason: str) -> None:
            titles.append(await browser.page.title())

        ctx = FakeContext(ADAPTER, browser=browser, on_handoff=operator)
        inp = WarmupInput.model_validate({"adapter": "revimg_yandex", "start_url": "https://example.com/"})
        summary = await ADAPTER.run(ctx, inp)
    assert titles == ["Example Domain"] and summary.results == 1
