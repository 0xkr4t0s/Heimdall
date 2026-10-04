"""Shared helpers for browser adapters (04 §5). Not an adapter itself.

- `load_selectors`: the adapter's `selectors.yaml` (04 §5.2), checked against its `selectors.lock`
  so a selector change can't ship without a version bump (08 §3 Browser adapters).
- `wait_for_ready`: waits for the results while dismissing consent screens; a challenge hands the
  page to the operator (`ctx.needs_human`, UI-003) and the page is re-checked after resume.
- `pause`, `first_match`, `dismiss_consent`, `capture_page`.
"""

from __future__ import annotations

import asyncio
import hashlib
import json
import random
import time
from datetime import date
from pathlib import Path
from typing import Any

import yaml
from playwright.async_api import Page
from pydantic import BaseModel, ConfigDict

from heimdall.adapters.base import RunContext
from heimdall.core.errors import ChallengeRequired, NotConfigured, Timeout
from heimdall.evidence.types import EvidenceRef

SELECTORS_FILE = "selectors.yaml"
LOCK_FILE = "selectors.lock"
_UNHASHED = ("version", "verified_at")  # metadata; everything else is DOM knowledge


class Selectors(BaseModel):
    """`selectors.yaml`. Engine-specific sections (upload, results, ...) are kept as extra fields."""

    model_config = ConfigDict(extra="allow", frozen=True)

    version: int
    verified_at: date
    consent: list[str] = []
    challenge: list[str] = []

    def at(self, path: str) -> Any:
        """A nested value by dotted path, e.g. `sel.at("results.ready")`."""
        node: Any = self.model_dump()
        for part in path.split("."):
            if not isinstance(node, dict) or part not in node:
                raise NotConfigured(f"{SELECTORS_FILE} has no {path!r}")
            node = node[part]  # pyright: ignore[reportUnknownVariableType]
        return node  # pyright: ignore[reportUnknownVariableType]


def _read(directory: Path) -> dict[str, Any]:
    data = yaml.safe_load((directory / SELECTORS_FILE).read_text())
    if not isinstance(data, dict):
        raise NotConfigured(f"{directory / SELECTORS_FILE} is not a mapping")
    return data  # pyright: ignore[reportUnknownVariableType]


def fingerprint(data: dict[str, Any]) -> str:
    content = {k: v for k, v in data.items() if k not in _UNHASHED}
    return hashlib.sha256(json.dumps(content, sort_keys=True, default=str).encode()).hexdigest()


def check_lock(directory: Path) -> str | None:
    """None when selectors.lock matches selectors.yaml, else what is wrong."""
    data = _read(directory)
    try:
        lock = json.loads((directory / LOCK_FILE).read_text())
    except FileNotFoundError:
        return f"{directory.name}: no {LOCK_FILE}; run `heimdall selectors-lock {directory.name}`"
    if fingerprint(data) == lock.get("sha256") and data.get("version") == lock.get("version"):
        return None
    if data.get("version") == lock.get("version"):
        return f"{directory.name}: selectors changed without a version bump"
    return f"{directory.name}: version bumped; run `heimdall selectors-lock {directory.name}`"


def write_lock(directory: Path) -> dict[str, Any]:
    """Record the current selectors. Refuses when they changed but the version did not."""
    data = _read(directory)
    lock_path = directory / LOCK_FILE
    new = {"version": data.get("version"), "sha256": fingerprint(data)}
    if lock_path.exists():
        old = json.loads(lock_path.read_text())
        if old.get("sha256") != new["sha256"] and old.get("version") == new["version"]:
            raise ValueError(f"{directory.name}: bump `version` in {SELECTORS_FILE} first")
    lock_path.write_text(json.dumps(new, indent=2) + "\n")
    return new


def load_selectors(package_file: str) -> Selectors:
    """The adapter's selectors; call with `__file__` from the adapter module."""
    return Selectors.model_validate(_read(Path(package_file).parent))


async def pause(low_s: float = 0.5, high_s: float = 2.5) -> None:
    """A human-paced gap between UI actions (04 §5.1)."""
    await asyncio.sleep(random.uniform(low_s, high_s))  # noqa: S311 - pacing, not security


async def first_match(page: Page, selectors: list[str]) -> str | None:
    """The first selector with a visible match on the page right now, without waiting."""
    for selector in selectors:
        if await page.locator(selector).first.is_visible():
            return selector
    return None


async def dismiss_consent(page: Page, selectors: list[str]) -> bool:
    selector = await first_match(page, selectors)
    if selector is None:
        return False
    await page.locator(selector).first.click()
    return True


async def wait_for_ready(
    ctx: RunContext,
    sel: Selectors,
    ready: str,
    *,
    timeout_s: float = 60,
    max_handoffs: int = 2,
    poll_s: float = 0.5,
    settle_s: float = 10,
) -> None:
    """Wait until `ready` is visible (04 §5.3 step 3).

    Consent screens are dismissed. A challenge pauses the run for the operator; after they resume,
    the page gets up to `settle_s` to leave the challenge (a solved CAPTCHA usually redirects), then
    the wait starts over. More than `max_handoffs` challenges in one wait raise ChallengeRequired.
    """
    page = ctx.browser.page
    handoffs = 0
    deadline = time.monotonic() + timeout_s
    settle_until = 0.0  # after a resume: don't count a challenge that is still going away
    while True:
        if ctx.cancelled.is_set():
            raise asyncio.CancelledError
        if await page.locator(ready).first.is_visible():
            return
        if await dismiss_consent(page, sel.consent):
            ctx.log.info("browser.consent_dismissed", url=page.url)
            await pause()
            continue
        challenge = await first_match(page, sel.challenge)
        if challenge is not None and time.monotonic() < settle_until:
            await asyncio.sleep(poll_s)
            continue
        if challenge is not None:
            if handoffs >= max_handoffs:
                raise ChallengeRequired(f"challenge still shown after {handoffs} hand-offs: {challenge}")
            handoffs += 1
            ctx.log.info("browser.challenge", url=page.url, selector=challenge)
            await ctx.needs_human(f"Challenge on {page.url}. Solve it in the live view, then resume.")
            settle_until = time.monotonic() + settle_s
            deadline = settle_until + timeout_s
            continue
        if time.monotonic() > deadline:
            raise Timeout(f"{ready!r} did not appear within {timeout_s:g}s")
        await asyncio.sleep(poll_s)


async def capture_page(ctx: RunContext) -> tuple[EvidenceRef, EvidenceRef]:
    """Screenshot (full page, PNG) and rendered HTML of the current page as evidence (04 §5.3 step 5)."""
    page = ctx.browser.page
    url = page.url
    png = await page.screenshot(full_page=True, type="png")
    html = (await page.content()).encode()
    shot = await ctx.capture(png, mime="image/png", source_url=url, original_name="page.png")
    dom = await ctx.capture(html, mime="text/html", source_url=url, original_name="page.html")
    return shot, dom
