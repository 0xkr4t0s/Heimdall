"""Parity fixtures for the `heimdall-adapter-browser-warmup` crate (card A22, ADR-0043), written by
the Python reference adapter `heimdall/adapters/browser_warmup/` run on its own test kit
(`FakeContext`).

The Rust tests in `adapters/heimdall-adapter-browser-warmup/tests/parity.rs` read what this writes
and must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/browser_warmup_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `BROWSER_WARMUP_PARITY_DIR`
at DIR to run the Rust tests on them). The seed is fixed, so a rerun writes the same files.

What it writes:
- `inputs.json`: `WarmupInput.model_json_schema()`, and raw job inputs with pydantic's verdict:
  `model_dump(mode="json")` and `browser_of` when accepted, the errors' `loc` and `msg` when refused.
- `runs.json`: runs of the adapter on `FakeContext` with a stand-in page (which records the URLs it
  is sent to, and can fail) and a stand-in operator (which can cancel the run): the pages opened,
  the page's URL when the operator gets it, the hand-offs with their timeout, results, and the
  summary or the error's class and message.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import random
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from pydantic import ValidationError

from heimdall.adapters.browser_warmup import ADAPTER
from heimdall.adapters.browser_warmup.adapter import WarmupInput
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import ERROR_CLASSES, AdapterError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters" / "heimdall-adapter-browser-warmup" / "tests" / "fixtures"


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


# ---------- inputs ----------

NAMES: list[Any] = [
    "revimg_yandex",
    "revimg_google_lens",
    "geo_streetview",
    "web_search",
    "a",
    "0",
    "_",
    "a" * 80,
    "a" * 81,
    "",
    "../etc",
    "Revimg",
    "revimg-yandex",
    "revimg yandex",
    "revimg_yandex\n",
    "\nrevimg_yandex",
    " revimg_yandex",
    "revimg.yandex",
    "réveil",
    "\u0661",
    "\uff41",
    1,
    1.5,
    True,
    None,
    [],
    {},
    ["revimg_yandex"],
]

URLS: list[Any] = [
    "https://yandex.com/images/",
    "https://lens.google.com/",
    "http://example.com",
    "https://example.com",
    "HTTP://EXAMPLE.COM/A/B",
    "http://example.com:80/x",
    "https://example.com:443/x",
    "https://example.com:8443/x",
    "http://b\u00fccher.example/caf\u00e9",
    "http://example.com/a b?c d#e f",
    "http://example.com/a^b?c^d#^",
    "http://user:pw@example.com/x",
    "http://[::1]/x",
    "http://127.0.0.1/x.png",
    "http://api:8000/x",
    "http://example.com/./a/../b",
    "http://example.com/%7Euser",
    "http://example.com/%zz",
    "http://example.com?",
    "http://example.com#",
    "http:example.com/x",
    "http:/example.com/x",
    "http:\\\\example.com\\x",
    "  http://example.com/trim  ",
    "http://example.com/\ttab\n",
    "http://EXAMPLE.com.",
    "http://xn--bcher-kva.example/",
    "http://example.com:65535/",
    "http://example.com:65536/",
    "http://example.com:/",
    "ftp://example.com/x",
    "ws://example.com/x",
    "mailto:a@example.com",
    "file:///etc/passwd",
    "data:text/html,hi",
    "javascript:alert(1)",
    "//example.com/x",
    "example.com/x",
    "",
    " ",
    "\t\n",
    "http://",
    "https://",
    "http:///x",
    "http://exa mple.com/",
    "http://256.256.256.256/",
    "http://0x7f.1/",
    "http://[::1/",
    "https://" + "a" * 2070 + ".com/",
    "https://example.com/" + "a" * 2063,
    "https://example.com/" + "a" * 2064,
    "https://example.com/" + "\u00e9" * 1100,
    1,
    1.5,
    True,
    [],
    {},
    ["http://example.com"],
]


def input_cases(rng: random.Random, k: int) -> list[Any]:
    cases: list[Any] = [None, [], "revimg_yandex", 1, True, {}, {"other": 1}]
    cases.append({"adapter": "revimg_yandex", "start_url": None, "extra": "ignored"})
    cases.append({"start_url": "http://example.com"})
    cases.append({"start_url": 3})
    for name in NAMES:
        cases.append({"adapter": name})
    for url in URLS:
        cases.append({"adapter": "revimg_yandex", "start_url": url})
    for _ in range(150 * k):
        case: dict[str, Any] = {}
        if rng.random() < 0.95:
            case["adapter"] = rng.choice(NAMES)
        if rng.random() < 0.8:
            case["start_url"] = rng.choice([*URLS, None])
        cases.append(case)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = WarmupInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "browser_of": None, "errors": errors}
    return {
        "raw": raw,
        "ok": model.model_dump(mode="json"),
        "browser_of": ADAPTER.browser_of(model),
        "errors": [],
    }


# ---------- runs ----------


@dataclass
class StandInPage:
    """The two things the warm-up uses of Playwright's `Page`."""

    url: str = "about:blank"
    fail: list[str] | None = None  # [error class, message] for `goto`
    visited: list[str] = field(default_factory=list[str])

    async def goto(self, url: str) -> None:
        self.visited.append(url)
        if self.fail is not None:
            raise ERROR_CLASSES[self.fail[0]](self.fail[1])
        self.url = url


@dataclass
class StandInBrowser:
    page: StandInPage
    profile: str
    browser_version: str | None = None


PROFILES = ["fixture/0", "revimg_yandex/0", "revimg_google_lens/3", "geo_streetview/12", "w/1"]
FAILS = [
    ["Timeout", "the page did not load in time"],
    ["SourceUnavailable", "net::ERR_NAME_NOT_RESOLVED at https://example.com/"],
    ["Blocked", "the egress route is down"],
]


def run_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    good_urls = [u for u in URLS if verdict({"adapter": "a", "start_url": u})["ok"] is not None]
    cases: list[dict[str, Any]] = []
    for profile in PROFILES:
        for url in [None, "https://yandex.com/images/", "http://example.com"]:
            for cancel in ["never", "before", "operator"]:
                cases.append(
                    {
                        "input": {"adapter": "revimg_yandex", "start_url": url},
                        "profile": profile,
                        "cancel": cancel,
                        "goto_fails": None,
                    }
                )
    for fail in FAILS:
        for cancel in ["never", "before"]:
            cases.append(
                {
                    "input": {"adapter": "web_search", "start_url": "https://example.com/"},
                    "profile": "web_search/0",
                    "cancel": cancel,
                    "goto_fails": fail,
                }
            )
    cases.append(
        {
            "input": {"adapter": "web_search"},
            "profile": "web_search/0",
            "cancel": "never",
            "goto_fails": FAILS[0],
        }
    )
    names = [n for n in NAMES if verdict({"adapter": n})["ok"] is not None]
    for _ in range(40 * k):
        cases.append(
            {
                "input": {"adapter": rng.choice(names), "start_url": rng.choice([*good_urls, None])},
                "profile": rng.choice(PROFILES),
                "cancel": rng.choice(["never", "before", "operator"]),
                "goto_fails": rng.choice([None, None, None, *FAILS]),
            }
        )
    return cases


async def run_one(case: dict[str, Any]) -> dict[str, Any]:
    page = StandInPage(fail=case["goto_fails"])
    browser = StandInBrowser(page=page, profile=case["profile"])
    seen: list[str] = []
    timeouts: list[int] = []
    ctx: FakeContext

    async def operator(_reason: str) -> None:
        seen.append(page.url)
        if case["cancel"] == "operator":
            ctx.cancelled.set()

    ctx = FakeContext(ADAPTER, browser=browser, on_handoff=operator)  # pyright: ignore[reportArgumentType]
    plain_needs_human = ctx.needs_human

    async def needs_human(reason: str, timeout_s: int = 600) -> None:
        timeouts.append(timeout_s)
        await plain_needs_human(reason, timeout_s)

    ctx.needs_human = needs_human  # type: ignore[method-assign]
    if case["cancel"] == "before":
        ctx.cancelled.set()
    inp = WarmupInput.model_validate(case["input"])
    out: dict[str, Any] = {**case}
    try:
        summary = await ADAPTER.run(ctx, inp)
        out["summary"] = summary.model_dump(mode="json")
        out["error"] = None
    except AdapterError as e:
        out["summary"] = None
        out["error"] = {"class": type(e).__name__, "message": str(e)}
    out["visited"] = page.visited
    out["page_url_at_handoff"] = seen
    out["handoffs"] = ctx.handoffs
    out["handoff_timeouts"] = timeouts
    out["results"] = [r.model_dump(mode="json") for r in ctx.results]
    out["progress"] = [list(p) for p in ctx.progress_calls]
    return out


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    inputs = [verdict(raw) for raw in input_cases(rng, k)]
    runs = [asyncio.run(run_one(case)) for case in run_cases(rng, k)]
    return {
        "inputs.json": dump({"schema": WarmupInput.model_json_schema(), "cases": inputs}),
        "runs.json": dump(runs),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="compare with the committed files")
    ap.add_argument("--fuzz", type=int, default=1, help="N times more random cases")
    ap.add_argument("--seed", type=int, default=20261219)
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()
    files = build(args.fuzz, args.seed)
    if args.check:
        stale = [
            n
            for n, text in files.items()
            if not (args.out / n).is_file() or (args.out / n).read_text() != text
        ]
        if stale:
            sys.stderr.write(f"stale browser_warmup fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
