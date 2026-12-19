"""Parity fixtures for the `heimdall-adapter-web-search` crate (card A27, ADR-0043), written by the
Python reference adapter `heimdall/adapters/web_search/`.

The Rust tests in `adapters/heimdall-adapter-web-search/tests/parity.rs` read what this writes and
must agree with it. Run it from the repository root on Python 3.12:

    cd backend && uv run python ../scripts/rust_parity/web_search_fixtures.py

Importing the adapter pulls `heimdall.fusion` and the graph (`pyicu` builds against ICU:
`apt-get install libicu-dev pkg-config`).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `WEB_SEARCH_PARITY_DIR` at
DIR to run the Rust tests on them). Without it every value is made up and the seed is fixed, so a
rerun writes the same files.

The runs themselves need a browser; the crate's contract tests (in `heimdall-adapters`, which may
use `heimdall-browser`) redo the Python contract tests on headless Chromium instead.

What it writes:
- `inputs.json`: `WebSearchInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `parse.json`: `parse_results` on the saved pages (named by file) with several limits, base URLs
  and evidence hashes, and on made-up results pages (inline HTML): the hits as
  `model_dump(mode="json")` writes them, or the exception Python raises.
- `target_url.json`: `target_url` on made-up links: the URL, None, or the exception.
- `search_url.json`: `search_url` on made-up bases, terms and regions.
- `page_text.json`: `page_text` on made-up titles, bodies and limits.
- `internal.json`: `_internal(url, web_only=…)`: why a URL may not be opened, or None.
"""

from __future__ import annotations

import argparse
import json
import random
import sys
from pathlib import Path
from typing import Any
from urllib.parse import quote

from pydantic import ValidationError

from heimdall.adapters.web_search.adapter import SEL, WebSearchInput, _internal
from heimdall.adapters.web_search.parse import page_text, parse_results, search_url, target_url

ROOT = Path(__file__).resolve().parents[2]
CRATE = ROOT / "adapters" / "heimdall-adapter-web-search"
OUT = CRATE / "tests" / "fixtures" / "parity"
PAGES = CRATE / "tests" / "fixtures"
SAVED = [
    "2026-12-18_results_cafe_sperl.html",
    "2026-12-18_no_results.html",
    "2026-12-18_anomaly.html",
    "2026-12-18_refused.html",
    "page_cafe_sperl.html",
]


def error_of(exc: BaseException) -> dict[str, str]:
    return {"type": type(exc).__name__, "message": str(exc)}


# ---------- inputs ----------

QUERIES: list[Any] = [
    "Café Sperl",
    "  Café \n Sperl ",
    "   ",
    "",
    "\u00a0\u2003",
    "\x1c x \x1f",
    "x" * 300,
    "x" * 301,
    " " + "x" * 299,
    "é" * 300,
    '"Eiffel Tower" Paris',
    5,
    None,
    ["a"],
    True,
]


def inputs(rng: random.Random, n: int) -> dict[str, Any]:
    raw: list[Any] = [
        {"query": "x"},
        {"query": "x", "max_results": 30, "read": 5, "region": "de-de"},
        {"query": "x", "max_results": 31},
        {"query": "x", "read": 6},
        {"query": "x", "region": "Germany"},
        {"query": "x", "region": None},
        {"query": "x", "region": "de-deu"},
        {"query": "x", "region": "de-de\n"},
        {},
        [],
        "x",
    ]
    for _ in range(n):
        case: dict[str, Any] = {}
        if rng.random() < 0.9:
            case["query"] = rng.choice(QUERIES)
        if rng.random() < 0.5:
            case["max_results"] = rng.choice([1, 10, 30, 0, 31, -1, "7", 7.0, 7.5, True, None, "x", "1e1"])
        if rng.random() < 0.5:
            case["region"] = rng.choice(
                [
                    "de-de",
                    "ru-ru",
                    "us-en",
                    "wt-wt",
                    "xa-ara",
                    "DE-DE",
                    "de_de",
                    "",
                    "d-de",
                    3,
                    None,
                    "de-dddd",
                ]
            )
        if rng.random() < 0.5:
            case["read"] = rng.choice([0, 1, 5, 6, -1, "2", 2.0, False, None, "two"])
        raw.append(dict(sorted(case.items())))
    out = []
    for value in raw:
        try:
            out.append({"input": value, "ok": WebSearchInput.model_validate(value).model_dump(mode="json")})
        except ValidationError as e:
            out.append({"input": value, "errors": [[list(err["loc"]), err["msg"]] for err in e.errors()]})
    return {"schema": WebSearchInput.model_json_schema(), "cases": out}


# ---------- links and made-up results pages ----------

HOSTS = [
    "example.com",
    "Ex.COM",
    "www.cafesperl.at",
    "xn--bcher-kva.example",
    "bücher.example",
    "127.0.0.1",
    "[::1]",
    "[::1",
    "host:8080",
    "a@b.example",
    "duckduckgo.com",
    "html.duckduckgo.com",
    "notduckduckgo.com",
    "DuckDuckGo.COM",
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


def url(rng: random.Random, depth: int = 0) -> str:
    scheme = rng.choice(SCHEMES)
    if scheme in ("javascript:", "mailto:"):
        return scheme + "void(0)"
    if scheme in ("", "/"):
        return scheme + rng.choice(PATHS).lstrip("/")
    host = rng.choice(HOSTS)
    if depth == 0 and "duckduckgo" in host.lower() and rng.random() < 0.7:
        path = rng.choice(["/l/", "/l", "/l//", "/y.js", "/lx/", "/L/"])
        pairs = []
        for _ in range(rng.randint(0, 3)):
            key = rng.choice(["uddg", "rut", "udd%67", "uddg", ""])
            value = rng.choice([quote(url(rng, 1), safe=""), url(rng, 1), "", "%", "a+b", "%ff"])
            pairs.append(f"{key}={value}" if rng.random() < 0.9 else key)
        return f"{scheme}{host}{path}?{'&'.join(pairs)}"
    return scheme + host + rng.choice(PATHS)


def links(rng: random.Random, n: int) -> list[dict]:
    hrefs: list[str | None] = [
        "https://duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2Fa%3Fb%3D1%26c%3D2&rut=abc",
        "https://example.org/page",
        "https://duckduckgo.com/y.js?ad_domain=example.com",
        "https://duckduckgo.com/l/?uddg=javascript%3Aalert(1)",
        "https://duckduckgo.com/l/?rut=abc",
        "https://duckduckgo.com/l/?uddg=&uddg=https%3A%2F%2Fa.b%2F",
        "https://duckduckgo.com/l/?uddg=http%3A%2F%2F%5B%3A%3A1",
        "javascript:void(0)",
        "http://[abc/",
        "",
        None,
    ]
    hrefs += [url(rng) for _ in range(n)]
    out = []
    for href in hrefs:
        try:
            out.append({"href": href, "out": target_url(href)})
        except Exception as e:  # the exception is the expected value
            out.append({"href": href, "error": error_of(e)})
    return out


TEXTS = ["Café Sperl", "  spaced   out  ", "", "Tour Eiffel — Paris", "a<b>&amp;</b>", "\u00a0nbsp\u00a0"]


def attr(value: str) -> str:
    return value.replace("&", "&amp;").replace('"', "&quot;")


def result(rng: random.Random) -> str:
    kind = rng.choice(["result", "result", "result", "result result--ad", "result result--no-result"])
    parts = [f'<div class="{kind}">']
    if rng.random() < 0.9:
        href = f' href="{attr(url(rng))}"' if rng.random() < 0.92 else ""
        parts.append(f'<h2><a class="result__a"{href}>{rng.choice(TEXTS)}</a></h2>')
    if rng.random() < 0.7:
        parts.append(f'<a class="result__snippet">{rng.choice(TEXTS)}</a>')
    if rng.random() < 0.5:
        parts.append(f'<a class="result__url">{rng.choice(TEXTS)}</a>')
    parts.append("</div>")
    return "".join(parts)


def made_up_page(rng: random.Random) -> str:
    items = "".join(result(rng) for _ in range(rng.randint(0, 10)))
    outside = result(rng) if rng.random() < 0.2 else ""
    return f'<html><body>{outside}<div id="links" class="results">{items}</div></body></html>'


BASES = [
    "https://html.duckduckgo.com/html/?q=x",
    "https://html.duckduckgo.com/html/",
    "http://127.0.0.1:8080/x",
]


def parse_case(html: str | None, file: str | None, base: str, evidence: str | None, max_results: int) -> dict:
    text = html if html is not None else (PAGES / str(file)).read_text()
    case: dict[str, Any] = {
        "html": html,
        "file": file,
        "query": '"Café Sperl" Gumpendorfer',
        "base_url": base,
        "evidence_sha256": evidence,
        "max_results": max_results,
    }
    try:
        hits = parse_results(
            text,
            SEL,
            query=case["query"],
            base_url=base,
            evidence_sha256=evidence,
            max_results=max_results,
        )
        case["hits"] = [h.model_dump(mode="json") for h in hits]
    except Exception as e:  # the exception is the expected value
        case["error"] = error_of(e)
    return case


def parse(rng: random.Random, n: int) -> list[dict]:
    cases = []
    for file in SAVED:
        for max_results, evidence in ((1, None), (2, ""), (10, None), (30, "e" * 64)):
            cases.append(parse_case(None, file, BASES[0], evidence, max_results))
        cases.append(parse_case(None, file, BASES[2], None, 30))
    for _ in range(n):
        cases.append(
            parse_case(
                made_up_page(rng),
                None,
                rng.choice(BASES),
                rng.choice([None, "e" * 64]),
                rng.choice([1, 3, 10, 30]),
            )
        )
    return cases


# ---------- search_url, page_text, _internal ----------


def searches(rng: random.Random, n: int) -> list[dict]:
    bases = [
        "https://html.duckduckgo.com/html/",
        "https://html.duckduckgo.com/html/?kp=-1",
        "https://h/x?y=1?z",
        "",
        "?",
    ]
    terms = ["a b&c", "Café Sperl", '"quoted" +plus', "~_.-", "é/?#=&", "x" * 5, "\u2603 snow", "%41"]
    regions = [None, "", "de-de", "ru-ru", "a b"]
    out = []
    for i in range(20 + n):
        base, query, region = (
            (bases[0], terms[0], regions[2])
            if i == 0
            else (rng.choice(bases), rng.choice(terms), rng.choice(regions))
        )
        out.append({"base": base, "query": query, "region": region, "out": search_url(base, query, region)})
    return out


TITLES = [None, "", "A  title", "Same", "  Café\tSperl | Wien  ", "\u2003", "T", "line\nbreak"]
LINES = [
    "line one   ",
    "",
    "Same",
    "\u00a0\u00a0",
    "  indented",
    "tab\t",
    "Café Sperl | Wien",
    "x" * 30,
    "\u2003wide space\u2003",
    "trailing nbsp\u00a0",
    "\x1c",
]


def texts(rng: random.Random, n: int) -> list[dict]:
    out = []
    fixed = [
        ("A  title", "line one   \r\n\n\n\n\nline two\n", 1000),
        ("Same", "Same\nbody", 1000),
        ("T", "  \n ", 1000),
        (None, "x" * 50, 10),
        (None, "abcdef", -2),
        ("T", "abc", 0),
    ]
    for title, body, limit in fixed:
        text, cut = page_text(title, body, limit)
        out.append({"title": title, "body": body, "max_chars": limit, "text": text, "cut": cut})
    for _ in range(n):
        sep = rng.choice(["\n", "\r\n", "\n\n\n", " \n", "\r"])
        body = sep.join(rng.choice(LINES) for _ in range(rng.randint(0, 8)))
        title = rng.choice(TITLES)
        limit = rng.choice([1, 5, 20, 40, 200000, 0, -3])
        text, cut = page_text(title, body, limit)
        out.append({"title": title, "body": body, "max_chars": limit, "text": text, "cut": cut})
    return out


INTERNAL_HOSTS = [
    "example.com",
    "127.0.0.1",
    "10.1.2.3",
    "192.168.0.1",
    "100.64.0.1",
    "8.8.8.8",
    "[::1]",
    "[2001:4860::8888]",
    "[::ffff:10.0.0.1]",
    "redis",
    "redis:6379",
    "tiles.internal",
    "printer.local",
    "x.localhost",
    "Example.COM.",
    "",
    "u:p@169.254.1.1",
    "0.0.0.0",  # noqa: S104 - a URL host to refuse, nothing binds
]


def internals(rng: random.Random, n: int) -> list[dict]:
    urls = [
        "about:blank",
        "data:text/html,x",
        "blob:https://a/b",
        "ws://redis/",
        "wss://example.com/",
        "file:///x",
    ]
    for _ in range(n):
        scheme = rng.choice(["http://", "https://", "ws://", "HTTP://", "ftp://", "//"])
        urls.append(scheme + rng.choice(INTERNAL_HOSTS) + rng.choice(["", "/", "/admin?x=1"]))
    out = []
    for u in urls:
        for web_only in (True, False):
            try:
                out.append({"url": u, "web_only": web_only, "out": _internal(u, web_only=web_only)})
            except Exception as e:  # the exception is the expected value
                out.append({"url": u, "web_only": web_only, "error": error_of(e)})
    return out


def build(fuzz: int, seed: int) -> dict[str, Any]:
    rng = random.Random(seed)  # noqa: S311 - made-up cases, fixed seed
    return {
        "inputs.json": inputs(rng, 60 * fuzz),
        "parse.json": parse(rng, 80 * fuzz),
        "target_url.json": links(rng, 200 * fuzz),
        "search_url.json": searches(rng, 40 * fuzz),
        "page_text.json": texts(rng, 120 * fuzz),
        "internal.json": internals(rng, 80 * fuzz),
    }


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--fuzz", type=int, default=1)
    ap.add_argument("--seed", type=int, default=27)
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
            f"stale fixtures: {', '.join(stale)}; rerun scripts/rust_parity/web_search_fixtures.py",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
