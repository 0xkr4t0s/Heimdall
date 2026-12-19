"""Parity fixtures for the `heimdall-adapter-inv-username` crate (card A17, ADR-0043), written by the
Python reference adapter `heimdall/adapters/inv_username/` and its test kit (`FakeContext`).

The Rust tests in `adapters/heimdall-adapter-inv-username/tests/parity.rs` read what this writes and
must agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/inv_username_fixtures.py

The test kit imports most of the backend (`apt-get install libicu-dev pkg-config` for `pyicu`;
`python-magic` needs libmagic). The runs start `tests/fixtures/fake_tool_scenario.py` as Maigret and
Sherlock, so `python3` must be on `PATH`.

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (point `INV_USERNAME_PARITY_DIR` at DIR to run the
Rust tests on them). Without it the seed is fixed, so a rerun writes the same files.

What it writes:
- `inputs.json`: `UsernameInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `parse.json`: `check_username`, `clean_line` + `site_line` over line sequences, `maigret_hits` on
  report bytes (the recorded reports, mutations with odd types, and made-up ones), `sherlock_hits`
  on CSV texts (quotes, newlines, short and long rows), `merge` on hit lists, `_safe` and `_flag`.
  An exception the reference doesn't catch is recorded by its type name.
- `runs_scenarios.json`: what the scripted tools do in each run (read by the fake itself).
- `runs.json`: runs of the adapter on `FakeContext` against the scripted tools: summary or error,
  results, progress, captures, emits, entities, log lines, the tools' calls (paths masked) and the
  rate tokens taken.

Strings with lone surrogates are left out (a Rust string can't hold them; the README says so), and
so are ints beyond 64 bits in inputs.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import json
import random
import sys
import tempfile
from pathlib import Path
from typing import Any

from pydantic import ValidationError

from heimdall.adapters.inv_username import ADAPTER
from heimdall.adapters.inv_username.adapter import (
    InvUsername,
    UsernameInput,
    _flag,  # pyright: ignore[reportPrivateUsage]
    _safe,  # pyright: ignore[reportPrivateUsage]
)
from heimdall.adapters.inv_username.parse import (
    AccountHit,
    SiteLines,
    check_username,
    clean_line,
    maigret_hits,
    merge,
    sherlock_hits,
    site_line,
)
from heimdall.adapters.testing import FakeContext
from heimdall.core.egress import ResolvedRoute
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
CRATE = ROOT / "adapters" / "heimdall-adapter-inv-username"
OUT = CRATE / "tests" / "fixtures"
FAKE = OUT / "fake_tool_scenario.py"
REPORTS = ["alice_example", "alice-dev", "bob_example", "a_b"]
CSVS = ["alice_example", "alice-dev"]


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode()


def report_bytes(name: str) -> bytes:
    return (OUT / f"2026-10-12_maigret_{name}.json").read_bytes()


def csv_text(name: str) -> str:
    return (OUT / f"2026-10-12_sherlock_{name}.csv").read_text()


def error_of(exc: BaseException) -> dict[str, Any]:
    if isinstance(exc, AdapterError):
        return {"class": exc.error_class, "message": exc.message}
    return {"uncaught": type(exc).__name__}


# ---------- inputs ----------

USERNAMES: list[Any] = [
    "alice",
    " @Alice.B ",
    "a:b",
    "",
    "@",
    "@@x",
    "a b",
    "#tag",
    "a{?}",
    "a/b",
    "a\\b",
    "a\x00b",
    "a\x1bb",
    "a\x7fb",
    "x" * 100,
    "x" * 101,
    "x" * 102,
    " " + "x" * 100 + " ",
    "\u00e9t\u00e9",
    "\U0001f525fire",
    "a\u3000b",
    "\u3000alice\u3000",
    "a\x85b",
    "a\u200bb",
    "\u00a0x",
    5,
    None,
    True,
    ["a"],
]
DEPTHS: list[Any] = [0, 1, 3, 4, -1, "2", "2.0", " 3 ", 2.0, 2.5, True, False, None, "x", 2**63, 1e30, [1]]
BOOLS: list[Any] = [True, False, 0, 1, 2, "yes", "no", "on", "off", "t", "f", "1", "0", "", None, 1.0, 1.5, "x"]


def input_cases(rng: random.Random, n: int) -> list[Any]:
    cases: list[Any] = [{}, [], "x", None, 1, {"username": "a", "extra": 1}]
    for u in USERNAMES:
        cases.append({"username": u})
    for d in DEPTHS:
        cases.append({"username": "a", "depth": d})
    for b in BOOLS:
        cases.append({"username": "a", "sherlock": b})
    for _ in range(n):
        raw: dict[str, Any] = {}
        if rng.random() < 0.9:
            raw["username"] = rng.choice(USERNAMES)
        if rng.random() < 0.5:
            raw["depth"] = rng.choice(DEPTHS)
        if rng.random() < 0.5:
            raw["sherlock"] = rng.choice(BOOLS)
        cases.append(raw)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        return {"raw": raw, "ok": UsernameInput.model_validate(raw).model_dump(mode="json")}
    except ValidationError as e:
        return {"raw": raw, "errors": [{"loc": list(x["loc"]), "msg": x["msg"]} for x in e.errors()]}


# ---------- parse ----------

LINES = [
    "[-] Starting a search on top 4 sites from the Maigret database...",
    "[-] Starting a search on top 0 sites from the Maigret database...",
    "[-] Starting a search on top 007 sites",
    "Starting a search on top \u0661\u0662 sites",
    "[*] Checking username alice on:",
    "\x1b[1K\r\x1b[1m\x1b[32m[+] GitHubGist [GitHub]: https://gist.github.com/alice",
    " \u251c\u2500fullname: Alice",
    "[-] Reddit: Not found!",
    "[-] Reddit: NOT FOUND!!!",
    "[-] Reddit: not found ! ",
    "[-] Site: Illegal username format for this site",
    "[?] Twitter: Unexpected error: 403, message='Forbidden'",
    "[-] Codeberg: Proxy Error ",
    "[-] JSON simple report for alice saved in /tmp/x",
    '[!] Too many errors of type "Unexpected" (50.0%)',
    "[+] Site: https://x",
    "[++] Site: found",
    "[-] Site: https://x/y",
    "[-] Site [tag]: Not Found!",
    "[-] Site [a] [b]: Not found!",
    "[-] Si:te: Not found!",
    "[-] : Not found!",
    "[-] Site:Not found!",
    "[?] Site: " + "e" * 300,
    "[-] \u00c9t\u00e9: Erreur \u00e9trange",
    "\x1b]0;title\x07[-] X: Not found!",
    "\x1b]8;;http://x\x1b\\[-] Y: timeout",
    "a\rb\r[-] Z: Not found!",
    "[-] Site: Not found!\r",
    "[+]  Spaces : http://z",
    "[x] Site: Not found!",
    "",
    "   ",
    "\u212a: Not found",
    "[-] K: \u212aot found",
]


def lines_case(lines: list[str]) -> dict[str, Any]:
    counted = SiteLines()
    try:
        for raw in lines:
            site_line(clean_line(raw), counted)
    except Exception as e:
        return {"lines": lines, "uncaught": type(e).__name__}
    return {
        "lines": lines,
        "clean": [clean_line(raw) for raw in lines],
        "total": None if counted.total is None else str(counted.total),
        "checked": counted.checked,
        "errors": counted.errors,
        "found": counted.found,
        "samples": counted.error_samples,
    }


VALUES: list[Any] = [
    "",
    "x",
    "Claimed",
    "https://a.example/x",
    "http://b.example/",
    "https://bad url/",
    "ftp://x",
    0,
    1,
    -1.5,
    2**70,
    True,
    False,
    None,
    [],
    ["https://c.example/", "x", 3, None, "https://c.example/"],
    {},
    {"k": "v"},
    "\u00e9t\u00e9",
    "\U0001f525",
    float("nan"),
]
ID_KEYS = [
    "uid",
    "username",
    "fullname",
    "name",
    "full_name",
    "display_name",
    "bio",
    "description",
    "about",
    "location",
    "city",
    "image",
    "avatar",
    "image_url",
    "avatar_url",
    "photo",
    "created_at",
    "registered_at",
    "website",
    "email",
    "country",
    "_extractor",
]


def random_ids(rng: random.Random) -> Any:
    if rng.random() < 0.1:
        return rng.choice([None, [], "x", 5, ["a"]])
    return {rng.choice(ID_KEYS): rng.choice(VALUES) for _ in range(rng.randint(0, 6))}


def random_site(rng: random.Random) -> Any:
    if rng.random() < 0.05:
        return rng.choice([None, "x", 3, []])
    site: dict[str, Any] = {}
    if rng.random() < 0.8:
        site["url_user"] = rng.choice(["https://s.example/u", "http://s.example/u", "", "nope", None, 7])
    if rng.random() < 0.2:
        site["is_similar"] = rng.choice([True, False, 1, 0, "", "x", None])
    if rng.random() < 0.5:
        site["username"] = rng.choice(["Other", "", None, 5, "alice"])
    if rng.random() < 0.4:
        site["ids_links"] = rng.choice(VALUES)
    if rng.random() < 0.4:
        site["ids_usernames"] = rng.choice(
            [
                {"alice-dev": "username", "12": "vk_id", "x": 1},
                {},
                None,
                ["a"],
                "x",
                {"a b": "username", "#t": "username", "ok": "gaia_id"},
            ]
        )
    r = rng.random()
    if r < 0.85:
        status: Any = {}
        if rng.random() < 0.9:
            status["status"] = rng.choice(["Claimed", "Claimed", "Available", "Unknown", "claimed", None, 1])
        if rng.random() < 0.4:
            status["url"] = rng.choice(["https://t.example/u", "", None, 0, "x"])
        if rng.random() < 0.6:
            status["ids"] = random_ids(rng)
        if rng.random() < 0.4:
            status["tags"] = rng.choice([["coding", "us", "coding"], [], "ab", None, [1, None], {"t": 1}, 5])
        site["status"] = status
    elif r < 0.95:
        site["status"] = rng.choice([None, {}, "", 0, [], "Claimed", ["Claimed"], 3])
    return site


def report_case(raw: bytes, searched: str, id_type: str, depth: int) -> dict[str, Any]:
    case: dict[str, Any] = {"raw": b64(raw), "searched": searched, "id_type": id_type, "depth": depth}
    try:
        report = json.loads(raw)
    except Exception as e:
        case["load_error"] = type(e).__name__
        return case
    if not isinstance(report, dict):
        case["not_object"] = True
        return case
    try:
        case["hits"] = [h.model_dump(mode="json") for h in maigret_hits(report, searched=searched, id_type=id_type, depth=depth)]  # pyright: ignore[reportUnknownArgumentType]
    except Exception as e:
        case["uncaught"] = type(e).__name__
    return case


def report_cases(rng: random.Random, n: int) -> list[dict[str, Any]]:
    cases = [report_case(report_bytes(name), name, "username", 0) for name in REPORTS]
    cases += [
        report_case(raw, "x", "username", 0)
        for raw in [b"{}", b"[]", b"null", b'{"a": 1, "a": {"status": {"status": "Claimed"}, "url_user": "http://z"}}']
    ]
    for _ in range(n):
        if rng.random() < 0.4:
            report = json.loads(report_bytes(rng.choice(REPORTS)))
            for _ in range(rng.randint(1, 3)):
                site = rng.choice(list(report)) if report else "X"
                if isinstance(report.get(site), dict) and rng.random() < 0.7:
                    data = report[site]
                    key = rng.choice(["status", "url_user", "username", "ids_links", "ids_usernames", "is_similar"])
                    donor = random_site(rng)
                    data[key] = donor.get(key, rng.choice(VALUES)) if isinstance(donor, dict) else donor
                else:
                    report[site] = random_site(rng)
        else:
            report = {f"Site{i}": random_site(rng) for i in range(rng.randint(0, 5))}
        raw = json.dumps(report, ensure_ascii=rng.random() < 0.5).encode()
        cases.append(report_case(raw, rng.choice(["alice", "Bob"]), rng.choice(["username", "vk_id"]), rng.randint(0, 3)))
    return cases


CSV_HEADER = "username,name,url_main,url_user,exists,http_status,response_time_s"
CSV_CELLS = [
    "alice",
    "",
    " ",
    "GitHub",
    "Hugging Face",
    "Codeberg",
    "Chaos",
    "Unknown",
    "Platform",
    "https://u.example/x",
    " https://u.example/y ",
    "http://v.example/",
    "ftp://w",
    "Claimed",
    " Claimed ",
    "Available",
    "Unknown",
    "WAF",
    "claimed",
    '"quoted, cell"',
    '"with ""quotes"""',
    '"multi\nline"',
    '"open',
    'mid"quote',
    "\u00e9t\u00e9",
]


def random_csv(rng: random.Random) -> str:
    header = CSV_HEADER
    r = rng.random()
    if r < 0.1:
        header = "username,name,exists,exists,url_user"
    elif r < 0.15:
        header = ""
    elif r < 0.2:
        header = "name,url_user"
    rows = [header]
    for _ in range(rng.randint(0, 6)):
        k = rng.random()
        if k < 0.6:
            cells = [
                rng.choice(["alice", "", "Bob "]),
                rng.choice(CSV_CELLS),
                "https://m.example/",
                rng.choice(CSV_CELLS),
                rng.choice(["Claimed", "Claimed", "Available", "Unknown", "WAF", " Claimed ", ""]),
                "200",
                "0.1",
            ]
        else:
            cells = [rng.choice(CSV_CELLS) for _ in range(rng.randint(0, 9))]
        rows.append(",".join(cells))
    sep = rng.choice(["\n", "\n", "\r\n", "\r", "\n\n"])
    text = sep.join(rows)
    if rng.random() < 0.7:
        text += "\n"
    return text


def csv_case(text: str, searched: str, depth: int) -> dict[str, Any]:
    case: dict[str, Any] = {"text": text, "searched": searched, "depth": depth}
    try:
        hits, counts = sherlock_hits(text, searched=searched, depth=depth)
    except Exception as e:
        case["uncaught"] = type(e).__name__
        return case
    case["hits"] = [h.model_dump(mode="json") for h in hits]
    case["counts"] = [counts.checked, counts.found, counts.errors]
    return case


def merge_cases(rng: random.Random, n: int) -> list[dict[str, Any]]:
    pool: list[AccountHit] = []
    for name in REPORTS:
        pool += maigret_hits(json.loads(report_bytes(name)), searched=name, id_type="username", depth=0)
    for name in CSVS:
        pool += sherlock_hits(csv_text(name), searched=name, depth=0)[0]
    extra: list[AccountHit] = []
    for h in pool[:6]:
        extra.append(
            h.model_copy(
                update={
                    "platform": h.platform.upper(),
                    "username": f" {h.username.title()} ",
                    "tags": ["x", *h.tags],
                    "profile_url": h.profile_url + "/alt",
                    "profile_urls": {t: u + "/alt" for t, u in h.profile_urls.items()},
                }
            )
        )
    pool += extra
    cases = []
    for _ in range(n):
        hits = [rng.choice(pool) for _ in range(rng.randint(0, 8))]
        cases.append(
            {"hits": [h.model_dump(mode="json") for h in hits], "merged": [h.model_dump(mode="json") for h in merge(hits)]}
        )
    return cases


SAFE = ["alice", "a+b", "a b/c", "\u00e9t\u00e9", "\u0661\u0662", "x" * 100, "", "a.b_c-d", "\U0001f525", "\u2167", "a\u0301b"]
FLAGS: list[Any] = [True, False, 1, 0, "1", "true", " TRUE ", "yes", "on", "off", "", None, 1.0, "y"]


# ---------- runs ----------

PROXIES = [None, None, "http://gluetun:8888", "http://user:s3cret@gluetun:8888"]


def site_lines(rng: random.Random, report: dict[str, Any], proxy: str | None) -> list[str]:
    sites = list(report) + rng.sample(["Reddit", "Twitter", "Codeberg", "Gitlab"], rng.randint(0, 4))
    out: list[str] = []
    if rng.random() < 0.9:
        out.append(f"[-] Starting a search on top {rng.choice([len(sites), len(sites) + 3, 0])} sites from the Maigret database...")
    out.append("[*] Checking username x on:")
    mode = rng.random()
    for site in sites:
        if mode < 0.1:
            out.append(f"{site} -> checked")
        elif site in report and isinstance(report[site], dict):
            out.append(f"\x1b[1K\r[+] {site}: {report[site].get('url_user')}")
        elif mode < 0.35:
            via = proxy or "none"
            out.append(f"[?] {site}: Unexpected error: Cannot connect to host via {via}")
        else:
            out.append(rng.choice([f"[-] {site}: Not found!", f"[-] {site}: Proxy Error"]))
    return out


def maigret_step(rng: random.Random, value: str, proxy: str | None) -> dict[str, Any]:
    r = rng.random()
    if value in ("alice_example", "alice-dev", "bob_example", "a_b") and r < 0.7:
        raw = report_bytes(value)
        report = json.loads(raw)
    elif r < 0.93:
        report = {f"Site{i}": random_site(rng) for i in range(rng.randint(0, 3))}
        for data in report.values():
            if isinstance(data, dict) and rng.random() < 0.5:
                data["status"] = {"status": "Claimed", "ids": random_ids(rng)}
                data["url_user"] = "https://r.example/" + value
                data["ids_usernames"] = rng.choice(
                    [{"alice-dev": "username"}, {"a_b": "username", "12": "vk_id"}, {"bob_example": "username"}, {}]
                )
        raw = json.dumps(report).encode()
    else:
        report = {}
        raw = rng.choice([b"{}", b"[]", b"not json", b"\xff", b'{"a": 1'])
    step: dict[str, Any] = {"stdout": site_lines(rng, report, proxy), "stderr": "", "exit": 0, "report": b64(raw), "sleep": 0}
    k = rng.random()
    if k < 0.08:
        step["exit"] = rng.choice([1, 2])
        step["stderr"] = rng.choice(["", f"Traceback: cannot connect to proxy {proxy}\n", "  \n"])
        if rng.random() < 0.5:
            step["report"] = None
    elif k < 0.13:
        step["report"] = None
    elif k < 0.16:
        step["report_name"] = "report_other_simple.json"
    return step


def sherlock_step(rng: random.Random, value: str) -> dict[str, Any]:
    r = rng.random()
    text = csv_text(value) if value in CSVS and r < 0.6 else random_csv(rng)
    step: dict[str, Any] = {"stdout": ["[+] x: y"], "stderr": "", "exit": 0, "report": b64(text.encode()), "sleep": 0}
    k = rng.random()
    if k < 0.1:
        step["exit"] = 1
        step["stderr"] = rng.choice(["ERROR:  Problem while attempting to access data file\n", ""])
        if rng.random() < 0.5:
            step["report"] = None
    elif k < 0.15:
        step["report"] = None
    elif k < 0.18:
        step["report"] = b64(b"username,exists\nx,\xff\xfeClaimed\n")
    return step


IDENTIFIERS = ["alice_example", "alice-dev", "bob_example", "a_b", "alice3", "12", "12345678", "crash", "noreport"]


def scenario(rng: random.Random, proxy: str | None) -> dict[str, Any]:
    version = {
        "maigret": rng.choice([[["maigret 0.6.6", "Socid-extractor:  0.1.1"], 0]] * 6 + [[[], 0], [["v1.2"], 0], [["x"], 1]]),
        "sherlock": rng.choice([[["Sherlock v0.16.2"], 0]] * 5 + [[["boom"], 3], [[" "], 0]]),
    }
    return {
        "version": version,
        "maigret": {v: maigret_step(rng, v, proxy) for v in IDENTIFIERS},
        "sherlock": {v: sherlock_step(rng, v) for v in IDENTIFIERS if rng.random() < 0.9},
    }


def run_cases(rng: random.Random, n: int) -> tuple[dict[str, Any], list[dict[str, Any]]]:
    scenarios: dict[str, Any] = {}
    cases: list[dict[str, Any]] = []
    for i in range(n):
        name = f"s{i}"
        proxy = rng.choice(PROXIES)
        scenarios[name] = scenario(rng, proxy)
        config: dict[str, Any] = {}
        for key, choices in [
            ("top_sites", [500, 0, -1, "50", 12.7]),
            ("request_timeout_s", [20, "5", 7.9, True]),
            ("retries", [1, 0, "3"]),
            ("max_connections", [50, 10]),
            ("nsfw", [False, True, "yes", "0", 1, "on"]),
            ("max_identifiers", [15, 2, 1, 0, -3, "4"]),
            ("max_error_ratio", [0.8, 0.0, 1.0, "0.5", 0.3]),
        ]:
            if rng.random() < 0.3:
                config[key] = rng.choice(choices)
        cases.append(
            {
                "name": name,
                "input": {
                    "username": rng.choice(["alice_example", "alice_example", "bob_example", "@Alice-Dev", "a_b", "nobody"]),
                    "depth": rng.choice([0, 1, 1, 2, 3]),
                    "sherlock": rng.random() < 0.7,
                },
                "proxy": proxy,
                "label": "vpn" if proxy else "direct",
                "config": config,
                "sherlock_missing": rng.random() < 0.05,
            }
        )
    return scenarios, cases


def write_bin(directory: Path, tool: str, scenarios_path: Path, scenario_name: str) -> str:
    directory.mkdir(parents=True, exist_ok=True)
    script = directory / tool
    script.write_text(
        f'#!/bin/sh\nINV_USERNAME_SCENARIOS="{scenarios_path}" INV_USERNAME_SCENARIO="{scenario_name}" '
        f'exec "{sys.executable}" "{FAKE}" {tool} "$@"\n'
    )
    script.chmod(0o755)
    return str(script)


def calls(scratch: Path, tool: str) -> list[Any]:
    path = scratch / f"{tool}-calls.jsonl"
    return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []


async def run_one(case: dict[str, Any], scenarios_path: Path) -> dict[str, Any]:
    InvUsername._versions.clear()  # pyright: ignore[reportPrivateUsage]
    out: dict[str, Any] = {"case": case}
    with tempfile.TemporaryDirectory() as tmp:
        scratch = Path(tmp) / "scratch"
        bins = {
            "maigret_bin": write_bin(Path(tmp) / "bin", "maigret", scenarios_path, case["name"]),
            "sherlock_bin": str(Path(tmp) / "bin" / "not-installed")
            if case["sherlock_missing"]
            else write_bin(Path(tmp) / "bin", "sherlock", scenarios_path, case["name"]),
        }
        config = {**ADAPTER.meta.config, **case["config"], **bins}
        route = ResolvedRoute(label=case["label"], proxy=case["proxy"])
        ctx = FakeContext(ADAPTER, scratch=scratch, config=config, route=route)
        try:
            summary = await ADAPTER.run(ctx, UsernameInput.model_validate(case["input"]))
            out["summary"] = summary.model_dump(mode="json")
        except Exception as e:
            out["error"] = error_of(e)
            if "message" in out["error"]:
                out["error"]["message"] = out["error"]["message"].replace(tmp, "<tmp>")
        out["results"] = [r.model_dump(mode="json") for r in ctx.results]
        out["progress"] = [[float(p), m] for p, m in ctx.progress_calls]
        out["captures"] = [
            {k: c.get(k) for k in ("sha256", "mime", "origin", "original_name", "source_url")} for c in ctx.captures
        ]
        out["emits"] = [
            {
                "id": e["id"],
                "schema": e["schema"],
                "props": {k: v if isinstance(v, list) else [v] for k, v in e["props"].items()},
                "evidence": None if e["evidence"] is None else e["evidence"].sha256,
                "confidence": e["confidence"],
            }
            for e in ctx.emits
        ]
        out["entities"] = {eid: {"schema": e.schema, "props": e.props} for eid, e in sorted(ctx.entities.items())}
        out["log"] = [
            [level, event, {k: v.replace(tmp, "<tmp>") if isinstance(v, str) else v for k, v in fields.items()}]
            for level, event, fields in ctx.log.lines
        ]
        tool_calls = {}
        for tool in ("maigret", "sherlock"):
            entries = calls(scratch, tool)
            for entry in entries:
                entry["argv"] = [a.replace(str(scratch), "<scratch>") for a in entry["argv"]]
                entry["env"]["HOME"] = (entry["env"]["HOME"] or "").replace(str(scratch), "<scratch>")
            tool_calls[tool] = entries
        out["calls"] = tool_calls
        out["tokens"] = ctx.tokens
    return out


# ---------- build ----------


def build(fuzz: int, seed: int, out_dir: Path) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    files: dict[str, str] = {}
    files["inputs.json"] = dump(
        {"schema": UsernameInput.model_json_schema(), "cases": [verdict(r) for r in input_cases(rng, 100 * fuzz)]}
    )

    usernames = []
    for u in [x for x in USERNAMES if isinstance(x, str)] + ["a:b:c", "\t@\tz", "@ @x", "x\u2028", "\u3000@y"]:
        try:
            usernames.append({"raw": u, "ok": check_username(u)})
        except ValueError as e:
            usernames.append({"raw": u, "error": str(e)})

    line_cases = [lines_case([line]) for line in LINES]
    line_cases.append(lines_case(["Starting a search on top " + "9" * 4400 + " sites"]))
    line_cases.append(lines_case(["Starting a search on top " + "9" * 400 + " sites"]))
    for _ in range(60 * fuzz):
        line_cases.append(lines_case([rng.choice(LINES) for _ in range(rng.randint(1, 10))]))

    csvs = [csv_case(csv_text(name), name, 0) for name in CSVS]
    for text in [
        "",
        "\n",
        CSV_HEADER + "\n",
        CSV_HEADER + "\nx,Reddit,https://r/,https://r/x,Unknown,?,\n",
        CSV_HEADER + "\r\nx,GitHub,m,https://g/x,Claimed,200,1\r\n",
        CSV_HEADER + "\nx,GitHub,m,https://g/x\rmore,Claimed\n",
        CSV_HEADER + '\nx,"Git\nHub",m,"https://g/x",Claimed,200,1\n',
        CSV_HEADER + '\nx,GitHub,m,https://g/x,"Claimed',
        CSV_HEADER + "\n\n\nx,GitHub,m,https://g/x,Claimed\n",
        CSV_HEADER + "\nx,GitHub,m,https://g/x,Claimed,1,2,3,4\n",
        CSV_HEADER + "\nx,GitHub\n",
        CSV_HEADER + "\n,Chaos,m,https://c/,Claimed\n",
        CSV_HEADER + "\n" + "x," + "y" * 131073 + ",m,https://g/x,Claimed\n",
        CSV_HEADER + "\n" + "x," + "y" * 131072 + ",m,https://g/x,Claimed\n",
        CSV_HEADER + "\nx,A\x00B,m,https://g/x,Claimed\n",
    ]:
        csvs.append(csv_case(text, "alice", 1))
    for _ in range(100 * fuzz):
        csvs.append(csv_case(random_csv(rng), rng.choice(["alice", "x"]), rng.randint(0, 3)))

    files["parse.json"] = dump(
        {
            "usernames": usernames,
            "lines": line_cases,
            "reports": report_cases(rng, 200 * fuzz),
            "csvs": csvs,
            "merges": merge_cases(rng, 60 * fuzz),
            "safe": [[s, _safe(s)] for s in SAFE],
            "flags": [[f, _flag(f)] for f in FLAGS],
        }
    )

    scenarios, cases = run_cases(rng, 60 * fuzz)
    files["runs_scenarios.json"] = dump(scenarios)
    with tempfile.TemporaryDirectory() as tmp:
        scenarios_path = Path(tmp) / "runs_scenarios.json"
        scenarios_path.write_text(files["runs_scenarios.json"])

        async def all_runs() -> list[dict[str, Any]]:
            return [await run_one(c, scenarios_path) for c in cases]

        files["runs.json"] = dump(asyncio.run(all_runs()))
    return files


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="compare with the committed files")
    ap.add_argument("--fuzz", type=int, default=1, help="N times more random cases")
    ap.add_argument("--seed", type=int, default=20261219)
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()
    files = build(args.fuzz, args.seed, args.out)
    if args.check:
        stale = [n for n, text in files.items() if not (args.out / n).is_file() or (args.out / n).read_text() != text]
        if stale:
            sys.stderr.write(f"stale inv_username fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
