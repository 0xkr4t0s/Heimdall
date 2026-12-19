"""Parity fixtures for the `heimdall-adapter-revimg-yandex` crate (card A24, ADR-0043), written by the
Python reference adapter `heimdall/adapters/revimg_yandex/`.

The Rust tests in `adapters/heimdall-adapter-revimg-yandex/tests/parity.rs` read what this writes
and must agree with it. Run it from the repository root on Python 3.12:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/revimg_yandex_fixtures.py

or `cd backend && uv run python ../scripts/rust_parity/revimg_yandex_fixtures.py`. Importing the
adapter pulls `heimdall.fusion` and the graph (`pyicu` builds against ICU: `apt-get install
libicu-dev pkg-config`).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `REVIMG_YANDEX_PARITY_DIR`
at DIR to run the Rust tests on them). Without it every value is made up and the seed is fixed, so
a rerun writes the same files. Sizes stay within 64 bits (the SDK's `parse_size` reads a bigger
number as none; Python's ints have no bound).

The runs themselves need a browser; the crate's contract tests (in `heimdall-adapters`, which may
use `heimdall-browser`) redo the Python contract tests on headless Chromium instead.

What it writes:
- `inputs.json`: `RevImgInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `parse.json`: `parse_sites` on the four recorded pages (named by file) with several limits, base
  URLs and evidence hashes, and on made-up "Sites" lists (inline HTML): the hits as
  `model_dump(mode="json")` writes them, or the exception Python raises.
- `sites_url.json`: `sites_url` on made-up results URLs: the URL, None, or the exception.
"""

from __future__ import annotations

import argparse
import json
import random
import sys
from pathlib import Path
from typing import Any

from pydantic import ValidationError

from heimdall.adapters.revimg_kit import RevImgInput
from heimdall.adapters.revimg_yandex.adapter import SEL
from heimdall.adapters.revimg_yandex.parse import parse_sites, sites_url

ROOT = Path(__file__).resolve().parents[2]
CRATE = ROOT / "adapters" / "heimdall-adapter-revimg-yandex"
OUT = CRATE / "tests" / "fixtures" / "parity"
PAGES = CRATE / "tests" / "fixtures"
RECORDED = [
    "2026-10-04_sites_eiffel.html",
    "2026-10-04_sites_noise.html",
    "2026-10-04_sites_still_loading.html",
    "2026-10-04_results_eiffel.html",
]
SHA = "ab" * 32


def error_of(exc: BaseException) -> dict[str, str]:
    return {"type": type(exc).__name__, "message": str(exc)}


# ---------- inputs ----------


def inputs(rng: random.Random, n: int) -> dict[str, Any]:
    raw: list[Any] = [
        {"image_sha256": SHA},
        {"image_sha256": SHA, "max_results": 1},
        {"image_sha256": SHA, "max_results": 200},
        {"image_sha256": SHA, "max_results": 201},
        {"image_sha256": SHA, "max_results": "7"},
        {"image_sha256": SHA.upper()},
        {"max_results": 0},
        [],
        "x",
    ]
    for _ in range(n):
        case: dict[str, Any] = {}
        if rng.random() < 0.85:
            case["image_sha256"] = rng.choice([SHA, "0" * 64, "a" * 63, "g" * 64, 5, None])
        if rng.random() < 0.6:
            case["max_results"] = rng.choice([1, 50, 200, 0, -3, 201, 12.0, 3.5, "9", True, None, "x"])
        raw.append(dict(sorted(case.items())))
    out = []
    for value in raw:
        try:
            out.append({"input": value, "ok": RevImgInput.model_validate(value).model_dump(mode="json")})
        except ValidationError as e:
            out.append({"input": value, "errors": [[list(err["loc"]), err["msg"]] for err in e.errors()]})
    return {"schema": RevImgInput.model_json_schema(), "cases": out}


# ---------- made-up Sites lists ----------

HOSTS = [
    "example.com",
    "www.pinterest.com",
    "Ex.COM",
    "xn--bcher-kva.example",
    "bücher.example",
    "127.0.0.1",
    "[::1]",
    "a.b.c.d.example.org",
    "host:8080",
    "EXAMPLE.org:443",
]
PATHS = [
    "",
    "/",
    "/a/b/",
    "/p?utm_source=x&b=2&a=1",
    "/x^y",
    "/%7Euser",
    "/a b",
    "/é",
    "/q?z=1#frag",
    "/" + "a" * 2100,
]
SCHEMES = ["https://", "http://", "//", "ftp://", "javascript:", "", "HTTPS://", "/", "mailto:"]
TEXTS = ["Eiffel Tower", "  spaced   out  ", "", "Tour Eiffel — Paris", "a<b>&amp;</b>", "\u00a0nbsp\u00a0"]
SIZES = [
    "474\u00d7877",
    "474x877",
    "1 079 \u00d7 1 438",
    "12 X 3",
    "no size",
    "",
    "\u0664\u0667\u0664x\u0668\u0667\u0667",  # Arabic-Indic digits
    "18446744073709551615x2",
]


def url(rng: random.Random) -> str:
    scheme = rng.choice(SCHEMES)
    if scheme in ("javascript:", "mailto:"):
        return scheme + "void(0)"
    if scheme in ("", "/"):
        return scheme + rng.choice(PATHS).lstrip("/")
    return scheme + rng.choice(HOSTS) + rng.choice(PATHS)


def attr(value: str) -> str:
    return value.replace("&", "&amp;").replace('"', "&quot;")


def item(rng: random.Random) -> str:
    parts = ['<li class="CbirSites-Item">']
    if rng.random() < 0.9:
        href = f' href="{attr(url(rng))}"' if rng.random() < 0.92 else ""
        parts.append(f'<div class="CbirSites-ItemTitle"><a{href}>{rng.choice(TEXTS)}</a></div>')
    if rng.random() < 0.8:
        parts.append(f'<div class="CbirSites-ItemDomain">{rng.choice([*TEXTS, "pinterest.com"])}</div>')
    if rng.random() < 0.7:
        parts.append(f'<div class="CbirSites-ItemDescription">{rng.choice(TEXTS)}</div>')
    if rng.random() < 0.8:
        thumb = f'<img src="{attr(url(rng))}">' if rng.random() < 0.8 else "<img>"
        parts.append(f'<div class="CbirSites-ItemThumb"><a href="{attr(url(rng))}">{thumb}</a>')
        if rng.random() < 0.7:
            parts.append(f'<span class="Thumb-Mark">{rng.choice(SIZES)}</span>')
        parts.append("</div>")
    parts.append("</li>")
    return "".join(parts)


def made_up_page(rng: random.Random) -> str:
    items = "".join(item(rng) for _ in range(rng.randint(0, 8)))
    return (
        f'<html><body><div class="CbirSitesPage"><ul class="CbirSites-Items">{items}</ul></div></body></html>'
    )


BASES = [
    "https://yandex.com/images/search?cbir_id=1&cbir_page=sites",
    "https://yandex.ru/images/search/sub/?cbir_page=sites",
    "http://127.0.0.1:8080/x",
]


def parse_case(html: str | None, file: str | None, base: str, evidence: str | None, max_results: int) -> dict:
    text = html if html is not None else (PAGES / str(file)).read_text()
    case: dict[str, Any] = {
        "html": html,
        "file": file,
        "frame_sha256": SHA,
        "base_url": base,
        "evidence_sha256": evidence,
        "max_results": max_results,
    }
    try:
        hits = parse_sites(
            text, SEL, frame_sha256=SHA, base_url=base, evidence_sha256=evidence, max_results=max_results
        )
        case["hits"] = [h.model_dump(mode="json") for h in hits]
    except Exception as e:  # the exception is the expected value
        case["error"] = error_of(e)
    return case


def parse(rng: random.Random, n: int) -> list[dict]:
    cases = []
    for file in RECORDED:
        for max_results, evidence in ((1, None), (5, ""), (50, None), (50, "e" * 64)):
            cases.append(parse_case(None, file, BASES[0], evidence, max_results))
        cases.append(parse_case(None, file, BASES[1], None, 50))
    for _ in range(n):
        cases.append(
            parse_case(
                made_up_page(rng),
                None,
                rng.choice(BASES),
                rng.choice([None, "e" * 64]),
                rng.choice([1, 2, 5, 50]),
            )
        )
    return cases


# ---------- sites_url ----------

QUERIES = [
    "cbir_id=4716859%2Fabc",
    "cbir_id=",
    "cbir_id",
    "rpt=imageview",
    "cbir_page=search-by-image",
    "cbir_id=1&cbir_id=",
    "cbir_id=&cbir_id=2",
    "a=%E2%82%AC+b",
    "a=%ff",
    "x=1;y=2",
    "q=a+b%20c",
    "cbir_page=x&cbir_id=9",
    "&&",
    "k=v=w",
    "%41=1",
    "url=https%3A%2F%2Fa.b%2F",
    "é=ü",
    "cbir_id=a~b_c.d-e",
]


def made_up_results_url(rng: random.Random) -> str:
    scheme = rng.choice(["https", "http", "HTTPS", "about", "data"])
    host = rng.choice(["yandex.com", "yandex.ru", "Yandex.COM", "[::1]:8080", "[::1", "a@b.c", "x:1", ""])
    path = rng.choice(["/images/search", "/", "", "/a/../b", "/images/search/"])
    query = "&".join(rng.choice(QUERIES) for _ in range(rng.randint(0, 4)))
    frag = rng.choice(["", "", "#top", "#a?b"])
    return f"{scheme}://{host}{path}{'?' + query if query else ''}{frag}"


def sites(rng: random.Random, n: int) -> list[dict]:
    urls = [
        "https://yandex.com/images/search?rpt=imageview&cbir_id=4716859%2Fabc&cbir_page=search-by-image",
        "https://yandex.com/images/",
        "https://yandex.com/images/search?cbir_id=1%2Fx&cbir_page=search-by-image",
        "about:blank",
        "",
    ]
    urls += [made_up_results_url(rng) for _ in range(n)]
    out = []
    for u in urls:
        try:
            out.append({"url": u, "out": sites_url(u)})
        except Exception as e:
            out.append({"url": u, "error": error_of(e)})
    return out


def build(fuzz: int, seed: int) -> dict[str, Any]:
    rng = random.Random(seed)  # noqa: S311 - made-up cases, fixed seed
    return {
        "inputs.json": inputs(rng, 40 * fuzz),
        "parse.json": parse(rng, 60 * fuzz),
        "sites_url.json": sites(rng, 120 * fuzz),
    }


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--fuzz", type=int, default=1)
    ap.add_argument("--seed", type=int, default=24)
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()
    files = build(args.fuzz, args.seed)
    stale = []
    args.out.mkdir(parents=True, exist_ok=True)
    for name, data in files.items():
        text = json.dumps(data, indent=1, ensure_ascii=False, sort_keys=False) + "\n"
        path = args.out / name
        if args.check:
            if not path.exists() or path.read_text() != text:
                stale.append(name)
        else:
            path.write_text(text)
    if stale:
        print(  # noqa: T201
            f"stale fixtures: {', '.join(stale)}; rerun scripts/rust_parity/revimg_yandex_fixtures.py",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
