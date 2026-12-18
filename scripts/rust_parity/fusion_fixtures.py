"""Parity fixtures for the `heimdall-fusion` crate (card R16), written by the Python reference code.

Files in `crates/heimdall-fusion/tests/fixtures/`:

- `hits.json`: stored `RevImgHit` payloads read as `promote.job_hits` reads them
  (`RevImgHit.model_validate`): the hit as pydantic dumps it in JSON mode, or `null` when it doesn't
  validate (the hit is skipped). Hand-written edge cases and seeded random mutations.
- `fuse.json`: `fuse(hits, thumbs, weights)` on payloads (read as above): the groups as pydantic
  dumps them in JSON mode, or the Python exception's type when it raises. The golden set
  (`backend/tests/unit/fusion_golden.json`), the unit-test cases and seeded random ones. Also
  `domain_of` on URLs.
- `scenarios.json`: the three routes on a database. Each scenario inserts rows (cases, jobs, runs,
  their results, evidence items) with the SQL given, writes blobs, then runs operations:
  `GET /api/fusion/{job}` (`fusion`), `POST /api/fusion/{job}/graph` (`graph`), `GET /api/thumbs`
  (`thumb`) and a tombstone of an evidence item (`tombstone`). Each answer is recorded (status and
  body; `computed_at` left out; for a thumbnail the headers but `last-modified` and `etag`, and the
  body's SHA-256), and after each write the graph and audit state, read by the `state_sql` queries,
  which return JSON text from Postgres so both implementations compare the database's own words.

The route functions are called directly with a session (one transaction per operation, rolled back
on a problem, as `DbSession` does); request validation is covered by the API recording (R7).

Needs the Postgres of `deploy/docker-compose.test.yml`; it works in a scratch database it creates
and drops. From the repository root:

    PYTHONPATH=backend backend/.venv/bin/python scripts/rust_parity/fusion_fixtures.py

`--random N` and `--seed S` set the random cases (default 60 and 40 scenarios' worth, seed 1);
`--out DIR` writes elsewhere (`FUSION_PARITY_DIR=DIR cargo test -p heimdall-fusion --test parity`
replays such a set). `--check` writes nothing and fails when the committed files differ.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import difflib
import hashlib
import json
import os
import random
import sys
import tempfile
from datetime import UTC, datetime, timedelta, timezone
from pathlib import Path
from types import SimpleNamespace
from typing import Any

from alembic.config import Config
from pydantic import ValidationError
from sqlalchemy import text
from sqlalchemy.engine import make_url
from sqlalchemy.ext.asyncio import async_sessionmaker, create_async_engine

from alembic import command
from heimdall.api.problems import Problem
from heimdall.api.routes import fusion as routes
from heimdall.core.config import FusionSettings
from heimdall.evidence.blobstore import FilesystemBlobStore
from heimdall.fusion.fuse import Thumb, domain_of, fuse
from heimdall.fusion.hits import RevImgHit
from heimdall.graph.normalize import canonical_url

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates" / "heimdall-fusion" / "tests" / "fixtures"
GOLDEN = ROOT / "backend" / "tests" / "unit" / "fusion_golden.json"
ALEMBIC_INI = ROOT / "backend" / "alembic.ini"
SCRATCH = "heimdall_parity_fusion"

SUPER_URL = os.environ.get(
    "HEIMDALL_TEST_SUPER_URL", "postgresql+asyncpg://postgres:test-superuser@127.0.0.1:55432/heimdall"
)
OWNER_URL = os.environ.get(
    "HEIMDALL_TEST_OWNER_URL", "postgresql+asyncpg://heimdall:test-owner@127.0.0.1:55432/heimdall"
)
APP_URL = os.environ.get(
    "HEIMDALL_TEST_APP_URL", "postgresql+asyncpg://heimdall_app:test-app@127.0.0.1:55432/heimdall"
)

F1, F2, F3 = "a" * 64, "b" * 64, "c" * 64


def dump(value: Any) -> str:
    return json.dumps(value, indent=1, ensure_ascii=False, sort_keys=False) + "\n"


def hit_or_none(payload: Any) -> dict[str, Any] | None:
    try:
        return RevImgHit.model_validate(payload).model_dump(mode="json")
    except ValidationError:
        return None


def payload(**fields: Any) -> dict[str, Any]:
    """A hit as an engine stores it: built with `make`, dumped in JSON mode."""
    return RevImgHit.make(**{"engine": "yandex", "frame_sha256": F1, "rank": 1, **fields}).model_dump(
        mode="json"
    )


# ---- hits -----------------------------------------------------------------------------------

BASE = {
    "engine": "yandex",
    "frame_sha256": F1,
    "rank": 1,
    "page_url": "https://example.com/a",
    "canonical_url": "https://example.com/a",
}

HIT_EDGES: list[tuple[str, Any]] = [
    ("rank", True),
    ("rank", False),
    ("rank", 0),
    ("rank", -1),
    ("rank", "2"),
    ("rank", " 3 "),
    ("rank", "1_0"),
    ("rank", "4.0"),
    ("rank", "4.5"),
    ("rank", 2.0),
    ("rank", 2.5),
    ("rank", None),
    ("rank", [1]),
    ("rank", 9223372036854775807),
    ("rank", 1e300),
    ("engine", 5),
    ("engine", None),
    ("engine", ""),
    ("frame_sha256", ["x"]),
    ("canonical_url", 1),
    ("page_url", "HTTPS://EXAMPLE.com:443/a b"),
    ("page_url", "  https://x.com  "),
    ("page_url", "\thttps://x.com/\n"),
    ("page_url", "https://x.com/a\tb"),
    ("page_url", "ftp://x.com/"),
    ("page_url", "mailto:a@b.c"),
    ("page_url", "/relative"),
    ("page_url", "example.com"),
    ("page_url", "http://"),
    ("page_url", "http:///x"),
    ("page_url", "https://"),
    ("page_url", "https://user:pw@x.com:8080/p?q=1#f"),
    ("page_url", "http://[::1]:80/"),
    ("page_url", "http://[::1"),
    ("page_url", "http://192.168.0.1:8080"),
    ("page_url", "http://0x7f.1/"),
    ("page_url", "https://xn--bcher-kva.de"),
    ("page_url", "https://bücher.de/ä?q=ü#ö"),
    ("page_url", "https://EXAMPLE.com./"),
    ("page_url", "https://exa mple.com/"),
    ("page_url", "https://x.com/" + "a" * 2069),
    ("page_url", "https://x.com/" + "a" * 2070),
    ("page_url", "https://x.com/" + " " * 2060),
    ("page_url", "https://x.com/" + "é" * 1100),
    ("page_url", "  https://x.com/" + "a" * 2068),
    ("page_url", 5),
    ("page_url", None),
    ("image_url", None),
    ("image_url", "https://img.example.com/p.jpg"),
    ("image_url", "data:image/png;base64,AAAA"),
    ("image_url", ""),
    ("thumb_url", "https://t.example.net/i?id=1&n=2"),
    ("thumb_url", "javascript:alert(1)"),
    ("thumb_phash", "0f0f"),
    ("thumb_phash", 15),
    ("match_type", "exact"),
    ("match_type", "visually_similar"),
    ("match_type", "entity"),
    ("match_type", "unknown"),
    ("match_type", "Exact"),
    ("match_type", None),
    ("first_seen", "2024-01-01T00:00:00Z"),
    ("first_seen", "2024-01-01T00:00:00.5+02:00"),
    ("first_seen", "2024-01-01T00:00:00.123456789-05:30"),
    ("first_seen", "2024-01-01"),
    ("first_seen", "2024-01-01 10:20"),
    ("first_seen", "2024-01-01T10:20:30"),
    ("first_seen", 1700000000),
    ("first_seen", 1700000000.25),
    ("first_seen", "1700000000"),
    ("first_seen", 1700000000000),
    ("first_seen", "yesterday"),
    ("first_seen", True),
    ("first_seen", None),
    ("width", False),
    ("width", "640"),
    ("width", 0),
    ("width", -3),
    ("height", 480.0),
    ("height", "x"),
    ("extra", {"description": " x ", "n": 1, "nested": {"a": [1, 2.5, None]}}),
    ("extra", []),
    ("extra", None),
    ("extra", "x"),
    ("page_title", ""),
    ("page_title", 5),
    ("site_name", None),
    ("unknown_field", "ignored"),
]


URL_PARTS = [
    "http",
    "https",
    "HTTP",
    "ftp",
    ":",
    "//",
    "/",
    "///",
    "@",
    "user",
    ":pw",
    "[",
    "]",
    "::1",
    "1.2.3.4",
    "256.1.1.1",
    "0x10",
    "example.com",
    "EXAMPLE",
    "bücher",
    ".de",
    "xn--",
    "..",
    ".",
    "%",
    "%41",
    "%zz",
    "?",
    "#",
    "&",
    "=",
    " ",
    "\t",
    "\n",
    "\\",
    "é",
    "😀",
    "~",
    "-",
    "_",
    ":80",
    ":443",
    ":99999",
    ":0",
    "a" * 30,
    "localhost",
    "%2e",
    "ß",
    "Ⅷ",
    "\u200b",
    "|",
    "^",
    "`",
    "{",
    "}",
    "<",
    ">",
    '"',
    "'",
    "v1.x",
    "%25",
]


def random_url(rng: random.Random) -> str:
    start = rng.choice(["http://", "https://", "", "HTTPS://", "  https://"])
    return start + "".join(rng.choice(URL_PARTS) for _ in range(rng.randint(1, 8)))


def hit_cases(rng: random.Random, n: int) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []
    for field, value in HIT_EDGES:
        p = {**BASE, field: value}
        cases.append({"payload": p, "hit": hit_or_none(p)})
    for field in ["engine", "frame_sha256", "rank", "page_url", "canonical_url"]:
        p = dict(BASE)
        del p[field]
        cases.append({"payload": p, "hit": hit_or_none(p)})
    for p in [None, [], "x", 1, {}]:
        cases.append({"payload": p, "hit": hit_or_none(p)})
    for _ in range(n * 3):  # URLs built from awkward parts: the WHATWG parser's corners
        p = {**BASE, rng.choice(["page_url", "thumb_url", "image_url"]): random_url(rng)}
        cases.append({"payload": p, "hit": hit_or_none(p)})
    values = [v for _, v in HIT_EDGES]
    fields = sorted({f for f, _ in HIT_EDGES})
    for _ in range(n):
        p = dict(BASE)
        for _ in range(rng.randint(1, 4)):
            p[rng.choice(fields)] = rng.choice(values)
        cases.append({"payload": p, "hit": hit_or_none(p)})
    return cases


# ---- fuse -----------------------------------------------------------------------------------


def run_fuse(payloads: list[Any], thumbs: dict[str, Any], weights: dict[str, Any] | None) -> Any:
    hits = [RevImgHit.model_validate(p) for p in payloads if hit_or_none(p) is not None]
    try:
        groups = fuse(
            hits,
            {u: Thumb(**t) for u, t in thumbs.items()},
            FusionSettings(**weights) if weights is not None else None,
        )
    except Exception as exc:
        return {"error": type(exc).__name__}
    return [g.model_dump(mode="json") for g in groups]


def fuse_case(name: str, payloads: list[Any], thumbs: dict[str, Any], weights: dict[str, Any] | None = None):
    return {
        "name": name,
        "hits": payloads,
        "thumbs": thumbs,
        "weights": weights,
        "groups": run_fuse(payloads, thumbs, weights),
    }


def golden_case() -> dict[str, Any]:
    golden = json.loads(GOLDEN.read_text())
    payloads = [RevImgHit.make(**h).model_dump(mode="json") for h in golden["hits"]]
    return fuse_case("golden", payloads, golden["thumbs"], golden["weights"])


def unit_cases() -> list[dict[str, Any]]:
    out = [golden_case()]
    out.append(
        fuse_case(
            "url-variants",
            [
                payload(page_url="https://Example.com/a/?utm_source=x#frag", engine="yandex"),
                payload(page_url="https://example.com/a", engine="google_lens", frame_sha256=F2),
            ],
            {},
        )
    )
    base = 0x0F0F0F0F0F0F0F0F
    hits = [
        payload(page_url="https://a.example.com/", thumb_url="https://t.example.net/a"),
        payload(page_url="https://b.example.com/", thumb_url="https://t.example.net/b", rank=2),
    ]
    for bits, dist in [(6, None), (7, None), (7, 7), (0, None), (64, None), (64, 64), (1, 0)]:
        thumbs = {
            "https://t.example.net/a": {"sha256": "1" * 64, "phash": f"{base:016x}"},
            "https://t.example.net/b": {"sha256": "2" * 64, "phash": f"{base ^ ((1 << bits) - 1):016x}"},
        }
        weights = None if dist is None else {"phash_max_distance": dist}
        out.append(fuse_case(f"threshold-{bits}-{dist}", hits, thumbs, weights))
    hashes = {"a": 0, "b": 0b111111, "c": 0b111111 | (0b111111 << 6)}
    out.append(
        fuse_case(
            "transitive",
            [
                payload(
                    page_url=f"https://{k}.example.com/", thumb_url=f"https://t.example.net/{k}", rank=i + 1
                )
                for i, k in enumerate(hashes)
            ],
            {
                f"https://t.example.net/{k}": {"sha256": k * 64, "phash": f"{v:016x}"}
                for k, v in hashes.items()
            },
        )
    )
    same_thumb = [
        payload(page_url="https://a.example.com/", thumb_url="https://t.example.net/a"),
        payload(page_url="https://b.example.com/", thumb_url="https://t.example.net/a", rank=2),
    ]
    out.append(fuse_case("same-thumb-unfetched", same_thumb, {}))
    out.append(
        fuse_case("same-thumb-unhashable", same_thumb, {"https://t.example.net/a": {"sha256": "1" * 64}})
    )
    out.append(
        fuse_case(
            "same-thumb-hashed",
            same_thumb,
            {"https://t.example.net/a": {"sha256": "1" * 64, "phash": "00000000000000ff", "run_id": "R1"}},
        )
    )
    out.append(
        fuse_case(
            "weights",
            [payload(page_url="https://a.example.com/", match_type="exact")],
            {},
            {"engine_weight": 5, "frame_weight": 0, "exact_match_bonus": 10},
        )
    )
    out.append(
        fuse_case(
            "float-weights",
            [
                payload(page_url="https://a.example.com/", match_type="exact", engine=e, frame_sha256=f)
                for e in ["x", "y", "z"]
                for f in [F1, F2, F3]
            ],
            {},
            {"engine_weight": 0.1, "frame_weight": 0.2, "exact_match_bonus": 0.7},
        )
    )
    ties = [
        payload(page_url="https://b.example.com/", rank=3, first_seen=datetime(2020, 1, 1, tzinfo=UTC)),
        payload(page_url="https://a.example.com/", rank=3, first_seen=datetime(2018, 1, 1, tzinfo=UTC)),
        payload(page_url="https://c.example.com/", rank=3),
        payload(page_url="https://d.example.com/", rank=3),
    ]
    out.append(fuse_case("ties", ties, {}))
    out.append(fuse_case("ties-reversed", list(reversed(ties)), {}))
    out.append(fuse_case("empty", [], {}))
    tz2 = timezone(timedelta(hours=2))
    out.append(
        fuse_case(
            "same-instant-two-offsets",
            [
                payload(page_url="https://a.example.com/", first_seen=datetime(2020, 1, 1, 2, tzinfo=tz2)),
                payload(
                    page_url="https://a.example.com/", rank=2, first_seen=datetime(2020, 1, 1, tzinfo=UTC)
                ),
            ],
            {},
        )
    )
    out.append(
        fuse_case(
            "naive-dates",
            [
                payload(page_url="https://a.example.com/", first_seen="2020-01-01T00:00:00"),
                payload(page_url="https://b.example.com/", first_seen="2019-01-01"),
            ],
            {},
        )
    )
    out.append(
        fuse_case(
            "naive-and-aware",
            [
                payload(page_url="https://a.example.com/", first_seen="2020-01-01T00:00:00"),
                payload(page_url="https://a.example.com/", rank=2, first_seen="2019-01-01T00:00:00Z"),
            ],
            {},
        )
    )
    out.append(
        fuse_case(
            "hints",
            [
                payload(
                    page_url="https://a.example.com/",
                    engine="google_lens",
                    extra={
                        "labels": [" Eiffel Tower ", "Paris", "", 5, None, "Paris", ["x"]],
                        "text": "\u00a0Paris\u2003",
                        "entity": {"name": "x"},
                        "description": "  ",
                        "other": "skipped",
                    },
                ),
                payload(
                    page_url="https://a.example.com/",
                    rank=2,
                    engine="yandex",
                    extra={"description": "A story", "entities": ["A story", "B"]},
                ),
                payload(
                    page_url="https://a.example.com/", rank=3, engine="google_lens", extra={"text": "Paris"}
                ),
            ],
            {},
        )
    )
    out.append(
        fuse_case(
            "fields-first-truthy",
            [
                payload(page_url="https://a.example.com/", rank=1, page_title="", width=0, height=10),
                payload(
                    page_url="https://a.example.com/",
                    rank=2,
                    page_title="Second",
                    site_name="Site",
                    width=5,
                    height=6,
                    image_url="https://img.example.com/2.jpg",
                ),
                payload(
                    page_url="https://a.example.com/",
                    rank=3,
                    page_title="Third",
                    width=7,
                    height=8,
                    image_url="https://img.example.com/3.jpg",
                    thumb_url="https://t.example.net/3",
                ),
                payload(page_url="https://a.example.com/", rank=4, thumb_url="https://t.example.net/4"),
            ],
            {"https://t.example.net/4": {"sha256": "4" * 64, "phash": "0000000000000004", "run_id": "R4"}},
        )
    )
    out.append(
        fuse_case(
            "domains",
            [
                payload(page_url=u, rank=i + 1)
                for i, u in enumerate(
                    [
                        "https://news.example.co.uk/x",
                        "http://192.168.0.1:8080/",
                        "http://[::1]/",
                        "http://localhost/",
                        "https://bücher.de/",
                        "https://a.b.c.github.io/",
                        "https://com/",
                        "https://EXAMPLE.com./",
                    ]
                )
            ],
            {},
        )
    )
    out.append(
        fuse_case(
            "bad-phash",
            [payload(page_url="https://a.example.com/", thumb_url="https://t.example.net/a")],
            {"https://t.example.net/a": {"sha256": "1" * 64, "phash": "not-hex"}},
        )
    )
    out.append(
        fuse_case(
            "invalid-hits-skipped",
            [
                payload(page_url="https://a.example.com/"),
                {**payload(page_url="https://b.example.com/"), "rank": 0},
                {"engine": "x"},
            ],
            {},
        )
    )
    return out


HOSTS = ["a.example.com", "A.Example.com", "b.example.org", "news.example.co.uk", "bücher.de", "192.168.0.1"]
PATHS = ["/", "/p", "/p/", "/p?utm_source=x", "/p#f", "/q?b=2&a=1", "/Q"]
ENGINES = ["google_lens", "yandex", "tineye", "bing"]
FRAMES = [F1, F2, F3]
MATCH = ["exact", "visually_similar", "entity", "unknown"]
HINT_VALUES = ["Paris", " Paris ", "Tower", "", "  ", 5, None, ["Paris", "Rome", 1], "Rome"]


def random_date(rng: random.Random, naive: bool) -> str | None:
    if rng.random() < 0.4:
        return None
    at = datetime(2015, 1, 1, tzinfo=UTC) + timedelta(seconds=rng.randint(0, 3) * 86400 * 365)
    at += timedelta(microseconds=rng.choice([0, 0, 500000, 1]))
    if naive:
        return at.replace(tzinfo=None).isoformat()
    tz = timezone(timedelta(hours=rng.choice([0, 0, 2, -5])))
    return at.astimezone(tz).isoformat()


def random_hits(rng: random.Random, n: int, naive: bool, thumb_pool: list[str]) -> list[Any]:
    out: list[Any] = []
    for _ in range(n):
        fields: dict[str, Any] = {
            "engine": rng.choice(ENGINES),
            "frame_sha256": rng.choice(FRAMES),
            "rank": rng.randint(1, 5),
            "page_url": "https://" + rng.choice(HOSTS) + rng.choice(PATHS),
            "match_type": rng.choice(MATCH),
        }
        if rng.random() < 0.7:
            fields["thumb_url"] = rng.choice(thumb_pool)
        if rng.random() < 0.3:
            fields["page_title"] = rng.choice(["Title", "", "Other"])
        if rng.random() < 0.3:
            fields["site_name"] = rng.choice(["Site", ""])
        if rng.random() < 0.3:
            fields["image_url"] = "https://img.example.com/" + str(rng.randint(1, 3))
        if rng.random() < 0.3:
            fields["width"], fields["height"] = rng.choice([0, 10, 20]), rng.choice([0, 30])
        date = random_date(rng, naive)
        if date:
            fields["first_seen"] = date
        if rng.random() < 0.4:
            fields["extra"] = {
                rng.choice(["description", "entity", "entities", "labels", "text", "other"]): rng.choice(
                    HINT_VALUES
                )
                for _ in range(rng.randint(1, 3))
            }
        p = {**fields, "canonical_url": canonical_url(str(fields["page_url"]))}
        if rng.random() < 0.05:
            p["rank"] = 0  # doesn't validate: skipped
        out.append(p)
    return out


def random_thumbs(rng: random.Random, pool: list[str]) -> dict[str, Any]:
    base = rng.getrandbits(64)
    out: dict[str, Any] = {}
    for i, url in enumerate(pool):
        if rng.random() < 0.2:
            continue
        flips = rng.choice([0, 1, 3, 5, 6, 7, 9, 20])
        value = base
        for bit in rng.sample(range(64), flips):
            value ^= 1 << bit
        thumb: dict[str, Any] = {"sha256": f"{i:x}" * 64}
        if rng.random() < 0.85:
            thumb["phash"] = f"{value:016x}"
        if rng.random() < 0.5:
            thumb["run_id"] = f"01JTHUMBRUN{i:015d}"
        out[url] = thumb
    return out


def random_fuse_cases(rng: random.Random, n: int) -> list[dict[str, Any]]:
    out = []
    for k in range(n):
        pool = [f"https://t.example.net/{i}" for i in range(rng.randint(1, 8))]
        hits = random_hits(rng, rng.randint(1, 25), naive=rng.random() < 0.15, thumb_pool=pool)
        weights = None
        if rng.random() < 0.3:
            weights = {
                "engine_weight": rng.choice([0, 1, 2.5, 0.1, 3]),
                "frame_weight": rng.choice([0, 1, 0.3, 2]),
                "exact_match_bonus": rng.choice([0, 2, 0.7, 10]),
                "phash_max_distance": rng.choice([0, 3, 6, 10, 64]),
            }
        out.append(fuse_case(f"random-{k}", hits, random_thumbs(rng, pool), weights))
    return out


DOMAIN_URLS = [
    "https://news.example.co.uk/x",
    "https://Example.COM/",
    "http://192.168.0.1:8080/",
    "http://[::1]/",
    "http://[::1",
    "http://localhost/",
    "https://xn--bcher-kva.de/",
    "https://a.b.c.github.io/",
    "https://com/",
    "https://example.com./",
    "https://user:pw@sub.example.org:8443/p",
    "not a url",
    "",
    "https:///nohost",
    "//example.com/x",
    "https://ex%41mple.com/",
    "https://xn--zz.example/",
    "https://..example.com/",
]


def domain_or_error(url: str) -> Any:
    try:
        return domain_of(url)
    except ValueError as exc:
        return {"error": type(exc).__name__}


def fuse_fixture(rng: random.Random, n: int, hits: list[dict[str, Any]]) -> dict[str, Any]:
    """`domain_of` also runs on every page URL `HttpUrl` wrote in `hits.json` (the only URLs it
    meets; how `urlsplit` treats malformed ones changes between Python patch releases)."""
    urls = list(DOMAIN_URLS)
    for case in hits:
        url = case["hit"].get("page_url") if isinstance(case["hit"], dict) else None
        if isinstance(url, str) and url not in urls:
            urls.append(url)
    return {
        "cases": unit_cases() + random_fuse_cases(rng, n),
        "domain_of": [[u, domain_or_error(u)] for u in urls],
    }


# ---- scenarios ------------------------------------------------------------------------------

CASES = {"A": "01JCASEA000000000000000000", "B": "01JCASEB000000000000000000"}
KINDS = {
    "revimg_yandex": "browser",
    "revimg_google_lens": "browser",
    "revimg_fake": "api",
    "media_thumbs": "media",
}

STATE_SQL = {
    "entities": (
        "SELECT coalesce(json_agg(t ORDER BY t.id), '[]')::text FROM ("
        "SELECT id, case_id, schema, base_schema, caption, fingerprint, merged_into FROM graph.entity) t"
    ),
    "statements": (
        "SELECT coalesce(json_agg(t ORDER BY t.id), '[]')::text FROM ("
        "SELECT id, key, entity_id, case_id, prop, prop_type, value, value_norm, origin, adapter, run_id, "
        "evidence_sha256, confidence, ai_status, retracted_at IS NOT NULL AS retracted, "
        "last_seen > first_seen AS seen_again FROM graph.statement) t"
    ),
    "edges": (
        "SELECT coalesce(json_agg(t ORDER BY t.id), '[]')::text FROM ("
        "SELECT id, case_id, source_id, target_id, schema, prop FROM graph.edge) t"
    ),
    "audit": (
        "SELECT coalesce(json_agg(to_jsonb(t) - 'id' ORDER BY t.id), '[]')::text FROM ("
        "SELECT id, actor, action, case_id, subject_type, subject_id, details FROM core.audit_log "
        "WHERE id > {after}) t"
    ),
}


def q(value: Any) -> str:
    """A SQL literal."""
    if value is None:
        return "NULL"
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, (dict, list)):
        return q(json.dumps(value, ensure_ascii=False)) + "::jsonb"
    return "'" + str(value).replace("'", "''") + "'"


class Builder:
    """The rows of one scenario, as SQL both implementations run."""

    def __init__(self) -> None:
        self.sql: list[str] = [
            "INSERT INTO core.case (id, title) VALUES "  # noqa: S608 (literals quoted by q)
            f"({q(CASES['A'])}, 'Case A'), ({q(CASES['B'])}, 'Case B')"
        ]
        self.blobs: dict[str, str] = {}
        self.n = 0
        self.jobs: list[str] = []
        self.runs: dict[str, str] = {}  # run id → job id

    def next_id(self, prefix: str) -> str:
        self.n += 1
        return f"01J{prefix}{self.n:0{23 - len(prefix)}d}"

    def job(self, case: str = "A", status: str = "running") -> str:
        jid = self.next_id("JOB")
        self.sql.append(
            "INSERT INTO jobs.job (id, case_id, recipe, input, status) VALUES "  # noqa: S608
            f"({q(jid)}, {q(CASES[case])}, 'reverse_video_search', '{{}}', {q(status)})"
        )
        self.jobs.append(jid)
        return jid

    def run(self, job: str, adapter: str, status: str = "succeeded") -> str:
        rid = self.next_id("RUN")
        self.sql.append(
            "INSERT INTO jobs.adapter_run "  # noqa: S608
            "(id, job_id, adapter, adapter_version, config_hash, input, queue, status) "
            f"VALUES ({q(rid)}, {q(job)}, {q(adapter)}, '1', 'x', '{{}}', 'default', {q(status)})"
        )
        self.runs[rid] = job
        return rid

    def result(self, run: str, kind: str, body: Any) -> None:
        self.sql.append(
            "INSERT INTO jobs.run_result (id, run_id, kind, payload) VALUES "  # noqa: S608
            f"({q(self.next_id('RES'))}, {q(run)}, {q(kind)}, {q(body)})"
        )

    def evidence(
        self,
        case: str,
        data: bytes,
        mime: str,
        phash: str | None = None,
        deleted: bool = False,
        blob: bool = True,
        run: str | None = None,
        name: str | None = None,
    ) -> str:
        sha = hashlib.sha256(data).hexdigest()
        bits = None if phash is None else f"{int(phash, 16):064b}"
        self.sql.append(
            "INSERT INTO evidence.item "  # noqa: S608
            "(sha256, case_id, size, mime, captured_at, origin, run_id, original_name, "
            f"phash, deleted_at) VALUES ({q(sha)}, {q(CASES[case])}, {len(data)}, {q(mime)}, "
            f"'2024-01-01T00:00:00Z', 'capture', {q(run)}, {q(name)}, "
            f"{'NULL' if bits is None else q(bits) + '::bit(64)'}, {'now()' if deleted else 'NULL'})"
        )
        if blob:
            self.blobs[sha] = base64.b64encode(data).decode()
        return sha

    def thumbnail(self, thumbs_run: str, url: str, sha: str) -> None:
        self.result(thumbs_run, "Thumbnail", {"url": url, "sha256": sha})


def png(seed: int) -> bytes:
    return b"\x89PNG\r\n\x1a\n" + hashlib.sha256(str(seed).encode()).digest()


CDN = "https://avatars.example-cdn.net/i?id="


def scenario_end_to_end() -> tuple[Builder, list[dict[str, Any]]]:
    """The integration test's search: one engine, two frames, three thumbnails (two one picture)."""
    b = Builder()
    job = b.job(status="succeeded")
    r1, r2 = b.run(job, "revimg_fake"), b.run(job, "revimg_fake")
    page1 = b.evidence("A", b"<html>results 1</html>", "text/html", run=r1, name="results.html")
    page2 = b.evidence("A", b"<html>results 2</html>", "text/html", run=r2, name="results.html")
    for run, frame, page in [(r1, F1, page1), (r2, F2, page2)]:
        rows = [
            ("https://news.example.com/story?utm_source=x", "left"),
            ("https://mirror.example.net/copy", "left-small"),
        ]
        if frame == F1:
            rows.append(("https://other.example.org/", "right"))
        for rank, (url, thumb) in enumerate(rows, start=1):
            b.result(
                run,
                "RevImgHit",
                payload(
                    engine="fake",
                    frame_sha256=frame,
                    rank=rank,
                    page_url=url,
                    thumb_url=CDN + thumb,
                    extra={"evidence_sha256": page},
                ),
            )
    t = b.run(job, "media_thumbs")
    left = b.evidence("A", png(1), "image/png", phash="8f3c3c3c3c3c3c3c", run=t)
    small = b.evidence("A", png(2), "image/png", phash="8f3c3c3c3c3c3c3d", run=t)
    right = b.evidence("A", png(3), "image/png", phash="70c3c3c3c3c3c3c3", run=t)
    for url, sha in [(CDN + "left", left), (CDN + "left-small", small), (CDN + "right", right)]:
        b.thumbnail(t, url, sha)
    ops = [
        {"op": "fusion", "job": job},
        {"op": "thumb", "case": CASES["A"], "url": CDN + "left"},
        {"op": "thumb", "case": CASES["A"], "url": CDN + "never"},
        {"op": "thumb", "case": CASES["B"], "url": CDN + "left"},
        {"op": "fusion", "job": "01NOTAJOB0000000000000000"},
        {"op": "graph", "job": job, "key": "https://news.example.com/story"},
        {"op": "fusion", "job": job},
        {"op": "graph", "job": job, "key": "https://news.example.com/story"},
        {"op": "graph", "job": job, "key": "https://nowhere.example/"},
        {"op": "graph", "job": "01NOTAJOB0000000000000000", "key": "x"},
        {"op": "tombstone", "sha256": page1},
        {"op": "graph", "job": job, "key": "https://other.example.org/"},
        {"op": "tombstone", "sha256": left},
        {"op": "fusion", "job": job},
        {"op": "thumb", "case": CASES["A"], "url": CDN + "left"},
    ]
    return b, ops


def scenario_thumbs_edges() -> tuple[Builder, list[dict[str, Any]]]:
    """Thumbnail lookups: newest fetch wins, same bytes at two URLs, svg and non-image copies,
    a missing blob, a pending thumbnail run, hits that don't validate, an adapter not registered."""
    b = Builder()
    job = b.job(status="running")
    engine = b.run(job, "revimg_gone")
    for rank, (url, thumb) in enumerate(
        [
            ("https://a.example.com/", "same1"),
            ("https://b.example.com/", "same2"),
            ("https://c.example.com/", "svg"),
            ("https://d.example.com/", "text"),
            ("https://e.example.com/", "noblob"),
            ("https://f.example.com/", "refetched"),
        ],
        start=1,
    ):
        b.result(
            engine, "RevImgHit", payload(page_url=url, rank=rank, thumb_url=CDN + thumb, match_type="exact")
        )
    b.result(engine, "RevImgHit", {"engine": "yandex", "rank": 0})
    b.result(engine, "OtherKind", payload(page_url="https://z.example.com/"))
    t1 = b.run(job, "media_thumbs", status="succeeded")
    t2 = b.run(job, "media_thumbs", status="running")
    same = b.evidence("A", png(10), "image/png", phash="0000000000000000", run=t1)
    svg = b.evidence("A", b"<svg/>", "image/svg+xml", run=t1)
    txt = b.evidence("A", b"hello", "text/plain", run=t1)
    noblob = b.evidence("A", png(11), "image/jpeg", phash="ffffffffffffffff", run=t1, blob=False)
    old = b.evidence("A", png(12), "image/webp", phash="0000000000000003", run=t1)
    new = b.evidence("A", png(13), "image/gif", phash="f000000000000000", run=t2)
    other_case = b.evidence("B", png(14), "image/png", phash="0000000000000000")
    b.thumbnail(t1, CDN + "same1", same)
    b.thumbnail(t1, CDN + "same2", same)
    b.thumbnail(t1, CDN + "svg", svg)
    b.thumbnail(t1, CDN + "text", txt)
    b.thumbnail(t1, CDN + "noblob", noblob)
    b.thumbnail(t1, CDN + "refetched", old)
    b.thumbnail(t2, CDN + "refetched", new)
    b.thumbnail(t1, CDN + "otherb", other_case)
    ops: list[dict[str, Any]] = [{"op": "fusion", "job": job}]
    for name in ["same1", "same2", "svg", "text", "noblob", "refetched", "otherb", "nope"]:
        ops.append({"op": "thumb", "case": CASES["A"], "url": CDN + name})
    ops += [
        {"op": "graph", "job": job, "key": "https://a.example.com/"},
        {"op": "graph", "job": job, "key": "https://f.example.com/"},
        {"op": "tombstone", "sha256": new},
        {"op": "fusion", "job": job},
        {"op": "thumb", "case": CASES["A"], "url": CDN + "refetched"},
        {"op": "graph", "job": job, "key": "https://f.example.com/"},
    ]
    return b, ops


def scenario_cross_case() -> tuple[Builder, list[dict[str, Any]]]:
    """Two jobs in two cases with the same pages; an empty job; a job without thumbnail runs."""
    b = Builder()
    ja, jb, empty = b.job("A", "succeeded"), b.job("B", "partial"), b.job("A", "queued")
    for job, adapter in [(ja, "revimg_yandex"), (jb, "revimg_google_lens")]:
        run = b.run(job, adapter)
        for rank in range(1, 4):
            b.result(
                run,
                "RevImgHit",
                payload(
                    engine=adapter.removeprefix("revimg_"),
                    rank=rank,
                    page_url=f"https://site{rank}.example.com/page",
                    page_title=f"Page {rank}",
                    first_seen=f"202{rank}-01-01T00:00:00+02:00",
                    extra={"evidence_sha256": "e" * 64, "description": f"About {rank}"},
                ),
            )
    ops = [
        {"op": "fusion", "job": ja},
        {"op": "fusion", "job": jb},
        {"op": "fusion", "job": empty},
        {"op": "graph", "job": ja, "key": "https://site1.example.com/page"},
        {"op": "graph", "job": jb, "key": "https://site1.example.com/page"},
        {"op": "fusion", "job": ja},
        {"op": "fusion", "job": jb},
        {"op": "graph", "job": empty, "key": "https://site1.example.com/page"},
    ]
    return b, ops


def scenario_random(rng: random.Random, k: int) -> tuple[Builder, list[dict[str, Any]]]:
    b = Builder()
    jobs = [
        b.job(rng.choice("AB"), rng.choice(["queued", "running", "succeeded", "partial", "failed"]))
        for _ in range(rng.randint(1, 2))
    ]
    pool = [CDN + f"r{k}-{i}" for i in range(rng.randint(1, 6))]
    pages: list[str] = []
    for job in jobs:
        case = "A" if job == jobs[0] else rng.choice("AB")
        for _ in range(rng.randint(1, 3)):
            run = b.run(job, rng.choice([*list(KINDS)[:3], "revimg_gone"]))
            if rng.random() < 0.6:
                pages.append(
                    b.evidence(
                        case,
                        f"page {k} {len(pages)}".encode(),
                        "text/html",
                        run=run,
                        deleted=rng.random() < 0.2,
                    )
                )
            for p in random_hits(rng, rng.randint(0, 8), naive=False, thumb_pool=pool):
                if pages and rng.random() < 0.6:
                    p.setdefault("extra", {})["evidence_sha256"] = rng.choice(pages)
                b.result(run, "RevImgHit", p)
        if rng.random() < 0.8:
            t = b.run(job, "media_thumbs", rng.choice(["queued", "running", "succeeded", "failed"]))
            thumbs = random_thumbs(rng, pool)
            for url, th in thumbs.items():
                if rng.random() < 0.3:
                    continue
                data = png(rng.randint(0, 10_000))
                sha = b.evidence(
                    rng.choice("AAB"),
                    data,
                    rng.choice(["image/png", "image/jpeg", "text/plain"]),
                    phash=th.get("phash"),
                    run=t,
                    deleted=rng.random() < 0.1,
                    blob=rng.random() < 0.9,
                )
                b.thumbnail(t, url, sha)
    ops: list[dict[str, Any]] = []
    for _ in range(rng.randint(3, 8)):
        kind = rng.choice(["fusion", "fusion", "graph", "graph", "thumb", "tombstone"])
        job = rng.choice(jobs)
        if kind == "fusion":
            ops.append({"op": "fusion", "job": job})
        elif kind == "graph":
            ops.append({"op": "graph", "job": job, "key": None})  # filled from Python's own fusion
        elif kind == "thumb":
            ops.append({"op": "thumb", "case": CASES[rng.choice("AAB")], "url": rng.choice(pool)})
        elif pages or b.blobs:
            ops.append({"op": "tombstone", "sha256": rng.choice(pages + list(b.blobs))})
    return b, ops


class FakeRegistry:
    def get(self, name: str) -> Any:
        kind = KINDS.get(name)
        return (
            None
            if kind is None
            else SimpleNamespace(adapter=SimpleNamespace(meta=SimpleNamespace(kind=kind)))
        )


async def recreate_database() -> None:
    engine = create_async_engine(SUPER_URL, isolation_level="AUTOCOMMIT")
    async with engine.connect() as conn:
        await conn.execute(text(f'DROP DATABASE IF EXISTS "{SCRATCH}" WITH (FORCE)'))
        await conn.execute(text(f'CREATE DATABASE "{SCRATCH}" OWNER heimdall'))
    await engine.dispose()
    engine = create_async_engine(scratch(SUPER_URL), isolation_level="AUTOCOMMIT")
    async with engine.connect() as conn:
        await conn.execute(text("CREATE EXTENSION IF NOT EXISTS postgis"))
        await conn.execute(text("CREATE EXTENSION IF NOT EXISTS pg_trgm"))
        await conn.execute(text(f'REVOKE ALL ON DATABASE "{SCRATCH}" FROM PUBLIC'))
        await conn.execute(text(f'GRANT CONNECT ON DATABASE "{SCRATCH}" TO heimdall_app'))
    await engine.dispose()


async def drop_database() -> None:
    engine = create_async_engine(SUPER_URL, isolation_level="AUTOCOMMIT")
    async with engine.connect() as conn:
        await conn.execute(text(f'DROP DATABASE IF EXISTS "{SCRATCH}" WITH (FORCE)'))
    await engine.dispose()


def scratch(url: str) -> str:
    return make_url(url).set(database=SCRATCH).render_as_string(hide_password=False)


def migrate() -> None:
    cfg = Config(str(ALEMBIC_INI))
    cfg.attributes["url"] = scratch(OWNER_URL)
    command.upgrade(cfg, "head")


TABLES = (
    "graph.merge_log, graph.merge_suggestion, graph.edge, graph.statement, graph.entity, "
    "evidence.item, jobs.run_result, jobs.adapter_run, jobs.job, core.case"
)


async def file_answer(resp: Any) -> dict[str, Any]:
    messages: list[dict[str, Any]] = []

    async def receive() -> dict[str, Any]:
        return {"type": "http.request", "body": b"", "more_body": False}

    async def send(message: dict[str, Any]) -> None:
        messages.append(message)

    await resp({"type": "http", "method": "GET", "headers": [], "path": "/api/thumbs"}, receive, send)
    start = messages[0]
    body = b"".join(m.get("body", b"") for m in messages[1:])
    headers = [
        [k.decode("latin-1"), v.decode("latin-1")]
        for k, v in start["headers"]
        if k.decode("latin-1") not in ("last-modified", "etag")
    ]
    return {"status": start["status"], "headers": headers, "body_sha256": hashlib.sha256(body).hexdigest()}


async def run_scenario(name: str, b: Builder, ops: list[dict[str, Any]], about: str) -> dict[str, Any]:
    owner = create_async_engine(scratch(OWNER_URL))
    async with owner.begin() as conn:
        await conn.execute(text(f"TRUNCATE {TABLES} RESTART IDENTITY CASCADE"))
        for sql in b.sql:
            await conn.execute(text(sql.replace(":", "\\:")))
        after = int(
            (await conn.execute(text("SELECT coalesce(max(id), 0) FROM core.audit_log"))).scalar_one()
        )
    await owner.dispose()
    app = create_async_engine(scratch(APP_URL))
    sessions = async_sessionmaker(app, expire_on_commit=False)
    with tempfile.TemporaryDirectory() as tmp:
        store = FilesystemBlobStore(Path(tmp))
        for sha, data in b.blobs.items():
            path = store.path(sha)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(base64.b64decode(data))
        state = SimpleNamespace(
            settings=SimpleNamespace(fusion=FusionSettings()), registry=FakeRegistry(), store=store
        )
        answers = []
        last_keys: dict[str, list[str]] = {}
        rng = random.Random(name)  # noqa: S311 (seeded test data)
        for op in ops:
            op = dict(op)
            answer: dict[str, Any]
            async with sessions() as s:
                try:
                    async with s.begin():
                        if op["op"] == "fusion":
                            out = await routes.get_fusion(op["job"], s, state)  # type: ignore[arg-type]
                            body = out.model_dump(mode="json")
                            del body["computed_at"]
                            last_keys[op["job"]] = [g["key"] for g in body["groups"]]
                            answer = {"status": 200, "body": body}
                        elif op["op"] == "graph":
                            if op["key"] is None:
                                keys = last_keys.get(op["job"]) or ["https://none.example/"]
                                op["key"] = rng.choice(keys)
                            body_in = routes.AddToGraphIn(key=op["key"])
                            out = await routes.add_to_graph(op["job"], body_in, s, state)  # type: ignore[arg-type]
                            answer = {"status": 200, "body": out.model_dump(mode="json")}
                        elif op["op"] == "thumb":
                            resp = await routes.get_thumb(s, state, case_id=op["case"], url=op["url"])  # type: ignore[arg-type]
                            answer = await file_answer(resp)
                        else:
                            await s.execute(
                                text("UPDATE evidence.item SET deleted_at = now() WHERE sha256 = :sha"),
                                {"sha": op["sha256"]},
                            )
                            answer = {"status": 0}
                except Problem as exc:
                    answer = {"status": exc.status, "detail": exc.detail}
            if op["op"] in ("graph", "tombstone"):
                async with sessions() as s:
                    answer["state"] = {
                        k: json.loads(await s.scalar(text(v.replace("{after}", str(after)))))
                        for k, v in STATE_SQL.items()
                    }
            answers.append({**op, "answer": answer})
    await app.dispose()
    return {"name": name, "about": about, "setup": b.sql, "blobs": b.blobs, "kinds": KINDS, "ops": answers}


async def scenarios_fixture(rng: random.Random, n: int) -> dict[str, Any]:
    out = []
    for name, build in [
        ("end-to-end", scenario_end_to_end),
        ("thumbs-edges", scenario_thumbs_edges),
        ("cross-case", scenario_cross_case),
    ]:
        b, ops = build()
        out.append(await run_scenario(name, b, ops, (build.__doc__ or "").strip()))
    for k in range(n):
        b, ops = scenario_random(rng, k)
        out.append(await run_scenario(f"random-{k}", b, ops, "seeded random"))
    return {"state_sql": STATE_SQL, "scenarios": out}


def scenarios_built(rng: random.Random, n: int) -> dict[str, Any]:
    asyncio.run(recreate_database())
    try:
        migrate()
        return asyncio.run(scenarios_fixture(rng, n))
    finally:
        asyncio.run(drop_database())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--random", type=int, default=60)
    parser.add_argument("--scenarios", type=int, default=40)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--out", type=Path, default=OUT)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    hits = hit_cases(random.Random(args.seed), args.random * 4)  # noqa: S311
    files = {
        "hits.json": dump({"cases": hits}),
        "fuse.json": dump(fuse_fixture(random.Random(args.seed + 1), args.random, hits)),  # noqa: S311
        "scenarios.json": dump(
            scenarios_built(random.Random(args.seed + 2), args.scenarios)  # noqa: S311
        ),
    }
    if args.check:
        failed = False
        for name, content in files.items():
            current = (args.out / name).read_text() if (args.out / name).exists() else ""
            if current != content:
                failed = True
                sys.stdout.writelines(
                    list(
                        difflib.unified_diff(current.splitlines(True), content.splitlines(True), name, name)
                    )[:40]
                )
        return 1 if failed else 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, content in files.items():
        (args.out / name).write_text(content)
    return 0


if __name__ == "__main__":
    sys.exit(main())
