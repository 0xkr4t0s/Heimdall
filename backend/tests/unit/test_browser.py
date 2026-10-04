"""Browser runtime pieces without Postgres/Redis (M1.4a; 04 §5, 06 §2, 08 §3 Browser adapters).

The browser_kit tests drive a real headless Chromium against local fixture pages.
"""

from __future__ import annotations

import asyncio
from datetime import date
from pathlib import Path

import pytest
import yaml

import heimdall.adapters
from heimdall.adapters.browser_kit import (
    SELECTORS_FILE,
    Selectors,
    capture_page,
    check_lock,
    wait_for_ready,
    write_lock,
)
from heimdall.adapters.demo_echo import ADAPTER as DEMO
from heimdall.adapters.testing import FakeContext, fixture_browser, serve_fixtures
from heimdall.browser.profiles import ProfileStore
from heimdall.core.config import BrowserSettings
from heimdall.core.egress import BROWSER_ARGS, ResolvedRoute, browser_launch_options
from heimdall.core.errors import ChallengeRequired, NotConfigured, Timeout

FIXTURES = Path(__file__).parents[1] / "fixtures" / "browser"
SEL = Selectors(
    version=1,
    verified_at=date(2026, 10, 4),
    consent=['button:has-text("Accept all")'],
    challenge=["form#captcha", "text=/unusual traffic/i"],
)


# ---- egress → Playwright (06 §2) ----


def test_nfr009_direct_route_has_no_proxy_and_blocks_webrtc_leaks() -> None:
    opts = browser_launch_options(ResolvedRoute("direct", None), BrowserSettings())
    assert "proxy" not in opts
    assert "--force-webrtc-ip-handling-policy=disable_non_proxied_udp" in BROWSER_ARGS
    assert "--disable-blink-features=AutomationControlled" in BROWSER_ARGS  # ADR-0014
    assert opts["args"] == list(BROWSER_ARGS)
    assert opts["locale"] == "en-US" and opts["timezone_id"] == "UTC"
    assert opts["chromium_sandbox"] is True and opts["headless"] is False


def test_nfr009_proxy_routes_and_exit_locale() -> None:
    vpn = ResolvedRoute("vpn", "http://user:pw@gluetun:8888", locale="de-DE", timezone="Europe/Berlin")
    opts = browser_launch_options(vpn, BrowserSettings())
    assert opts["proxy"] == {
        "server": "http://gluetun:8888",
        "bypass": "",
        "username": "user",
        "password": "pw",
    }
    assert opts["locale"] == "de-DE" and opts["timezone_id"] == "Europe/Berlin"
    tor = browser_launch_options(ResolvedRoute("tor", "socks5h://tor:9050"), BrowserSettings())
    assert tor["proxy"] == {"server": "socks5://tor:9050", "bypass": ""}


@pytest.mark.parametrize("proxy", ["socks5://u:p@host:1080", "ftp://host:21", "http://hostonly"])
def test_unusable_browser_proxies_are_refused(proxy: str) -> None:
    with pytest.raises(NotConfigured):
        browser_launch_options(ResolvedRoute("x", proxy), BrowserSettings())


# ---- selectors as data (04 §5.2) ----


def _selectors_dir(tmp_path: Path, version: int, ready: str) -> Path:
    d = tmp_path / "revimg_test"
    d.mkdir(exist_ok=True)
    (d / SELECTORS_FILE).write_text(
        f"version: {version}\nverified_at: 2026-10-04\n"
        f"results:\n  ready: '{ready}'\nchallenge: ['form#captcha']\n"
    )
    return d


def test_selector_change_without_version_bump_fails_lint(tmp_path: Path) -> None:
    d = _selectors_dir(tmp_path, 1, "#results")
    assert "no selectors.lock" in (check_lock(d) or "")
    write_lock(d)
    assert check_lock(d) is None
    _selectors_dir(tmp_path, 1, "#new-results")
    assert "without a version bump" in (check_lock(d) or "")
    with pytest.raises(ValueError, match="bump"):
        write_lock(d)
    _selectors_dir(tmp_path, 2, "#new-results")
    assert "version bumped" in (check_lock(d) or "")
    assert write_lock(d)["version"] == 2 and check_lock(d) is None


def test_comment_and_date_changes_need_no_bump(tmp_path: Path) -> None:
    d = _selectors_dir(tmp_path, 1, "#results")
    write_lock(d)
    text = (d / SELECTORS_FILE).read_text().replace("2026-10-04", "2026-11-01")
    (d / SELECTORS_FILE).write_text("# re-verified\n" + text)
    assert check_lock(d) is None


def test_every_adapter_selectors_file_is_valid_and_locked() -> None:
    for path in Path(heimdall.adapters.__file__).parent.glob(f"*/{SELECTORS_FILE}"):
        Selectors.model_validate(yaml.safe_load(path.read_text()))
        assert check_lock(path.parent) is None


def test_selectors_lookup_by_path() -> None:
    sel = Selectors.model_validate({"version": 1, "verified_at": "2026-10-04", "results": {"ready": "#r"}})
    assert sel.at("results.ready") == "#r"
    with pytest.raises(NotConfigured):
        sel.at("results.item")


# ---- profiles on disk (10-runbook §6) ----


def test_profiles_are_created_added_and_recycled(tmp_path: Path) -> None:
    store = ProfileStore(tmp_path)
    assert [p.label for p in store.ensure("yandex", 2)] == ["yandex/0", "yandex/1"]
    assert store.add("yandex").label == "yandex/2"
    profile = store.get("yandex", 0)
    (profile.path / "Cookies").write_text("old")
    (profile.path / "SingletonLock").write_text("other-host")
    store.clear_locks(profile)
    assert not (profile.path / "SingletonLock").exists()
    archived = store.recycle(profile)
    assert archived is not None and (archived / "Cookies").read_text() == "old"
    assert profile.path.is_dir() and not (profile.path / "Cookies").exists()
    assert store.info(profile)["source_key"] == "yandex"


def test_profile_source_keys_are_validated(tmp_path: Path) -> None:
    from heimdall.core.errors import InvalidInput

    with pytest.raises(InvalidInput):
        ProfileStore(tmp_path).add("../etc")


# ---- browser_kit against real Chromium (08 §3 Browser adapters) ----


async def test_results_ready_and_page_captured() -> None:
    with serve_fixtures(FIXTURES) as base:
        async with fixture_browser() as browser:
            ctx = FakeContext(DEMO, browser=browser)
            await browser.page.goto(f"{base}/results.html")
            await wait_for_ready(ctx, SEL, "#results")
            capture = await capture_page(ctx)
    assert capture.screenshot.mime == "image/png" and capture.html_ref.mime == "text/html"
    assert b"https://example.org/b" in ctx.blobs[capture.html_ref.sha256]
    assert capture.html.encode() == ctx.blobs[capture.html_ref.sha256]
    assert {c["source_url"] for c in ctx.captures} == {f"{base}/results.html"}
    assert ctx.handoffs == []


async def test_consent_is_dismissed() -> None:
    with serve_fixtures(FIXTURES) as base:
        async with fixture_browser() as browser:
            ctx = FakeContext(DEMO, browser=browser)
            await browser.page.goto(f"{base}/consent.html")
            await wait_for_ready(ctx, SEL, "#results")
    assert any(event == "browser.consent_dismissed" for _, event, _ in ctx.log.lines)


async def test_ui003_challenge_hands_off_then_resumes_on_the_solved_page() -> None:
    with serve_fixtures(FIXTURES) as base:
        async with fixture_browser() as browser:

            async def operator_solves(_reason: str) -> None:
                await browser.page.evaluate("solve()")

            ctx = FakeContext(DEMO, browser=browser, on_handoff=operator_solves)
            await browser.page.goto(f"{base}/challenge.html")
            await wait_for_ready(ctx, SEL, "#results")
    assert len(ctx.handoffs) == 1 and "challenge.html" in ctx.handoffs[0]


async def test_unsolved_challenge_raises_after_max_handoffs() -> None:
    async def operator_gives_up(_reason: str) -> None:
        return None

    with serve_fixtures(FIXTURES) as base:
        async with fixture_browser() as browser:
            ctx = FakeContext(DEMO, browser=browser, on_handoff=operator_gives_up)
            await browser.page.goto(f"{base}/challenge.html")
            with pytest.raises(ChallengeRequired):
                await wait_for_ready(ctx, SEL, "#results", max_handoffs=2, settle_s=0.5, poll_s=0.1)
    assert len(ctx.handoffs) == 2


async def test_results_that_never_appear_time_out() -> None:
    with serve_fixtures(FIXTURES) as base:
        async with fixture_browser() as browser:
            ctx = FakeContext(DEMO, browser=browser)
            await browser.page.goto(f"{base}/blank.html")
            with pytest.raises(Timeout):
                await wait_for_ready(ctx, SEL, "#results", timeout_s=1, poll_s=0.1)


async def test_core005_wait_stops_on_cancellation() -> None:
    with serve_fixtures(FIXTURES) as base:
        async with fixture_browser() as browser:
            ctx = FakeContext(DEMO, browser=browser)
            await browser.page.goto(f"{base}/blank.html")
            ctx.cancelled.set()
            with pytest.raises(asyncio.CancelledError):
                await wait_for_ready(ctx, SEL, "#results")


async def test_ui003_a_challenge_that_clears_after_resume_is_not_handed_off_again() -> None:
    """The operator solves the CAPTCHA and resumes; the page takes a moment to leave the challenge."""
    with serve_fixtures(FIXTURES) as base:
        async with fixture_browser() as browser:

            async def operator_solves_slowly(_reason: str) -> None:
                await browser.page.evaluate("setTimeout(solve, 1500)")

            ctx = FakeContext(DEMO, browser=browser, on_handoff=operator_solves_slowly)
            await browser.page.goto(f"{base}/challenge.html")
            await wait_for_ready(ctx, SEL, "#results", poll_s=0.1)
    assert len(ctx.handoffs) == 1
