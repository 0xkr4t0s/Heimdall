"""Parity fixtures for the `heimdall-adapter-ti-crtsh` crate (card A4, ADR-0043), written by the Python
reference adapter `heimdall/adapters/ti_crtsh/` run on its own test kit (`FakeContext`) behind an
`httpx.MockTransport` that plays crt.sh.

The Rust tests in `adapters/heimdall-adapter-ti-crtsh/tests/parity.rs` read what this writes and must
agree with it. Run it from the repository root, on Python 3.12.15 as the backend image runs (it
refuses to write on another release; `uv python install 3.12.15`):

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12.15 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/ti_crtsh_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `TI_CRTSH_PARITY_DIR` at DIR
to run the Rust tests on them). Without it every value is made up and the seed is fixed, so a rerun
writes the same files. Bytes are written as base64.

What it writes:
- `inputs.json`: `CrtShInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `parse.json`: `parse_entries` on made-up and broken crt.sh answers (the entries, or the
  `ParseError`'s message), `host_name` on identities, `der_of` on made-up certificate downloads, and
  `subdomains`/`newest` on made-up entries.
- `runs.json`: runs of the adapter under made-up crt.sh answers, inputs and configs: the requests it
  sent, captures, results, emitted entities, the entities as stored, progress calls, and the summary
  or the error's class, message and `retry_after`.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import json
import random
import sys
from pathlib import Path
from typing import Any

import httpx
from pydantic import ValidationError

from heimdall.adapters.testing import FakeContext
from heimdall.adapters.ti_crtsh import ADAPTER
from heimdall.adapters.ti_crtsh.adapter import CrtShInput
from heimdall.adapters.ti_crtsh.parse import (
    CT_POISON,
    CtEntry,
    der_of,
    host_name,
    newest,
    parse_entries,
    subdomains,
)
from heimdall.core.errors import AdapterError, ParseError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters" / "heimdall-adapter-ti-crtsh" / "tests" / "fixtures" / "parity"

I64_MAX = 2**63 - 1


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


def b64(raw: bytes) -> str:
    return base64.b64encode(raw).decode()


# ---------- made-up crt.sh data ----------

ROOTS = ["example.com", "dev.example.com", "example.co.uk", "user.github.io"]
IDENTITIES = [
    "example.com",
    "www.example.com",
    "*.example.com",
    "*.dev.example.com",
    "dev.example.com",
    "api.dev.example.com",
    "Mail.Example.COM.",
    "mail.example.com",
    " api.example.com ",
    "admin@example.com",
    "hostmaster@example.co.uk",
    "192.0.2.10",
    "10.0.0.1",
    "other-customer.net",
    "sni.cdn.example-hosting.net",
    "foo.*.example.com",
    "*.*.example.com",
    "localhost",
    "*",
    "*.com",
    "com",
    "example.com.",
    "EXAMPLE.COM",
    "notexample.com",
    "deep.a.b.example.com",
    "xn--bcher-kva.example.com",
    "b\u00fccher.example.com",
    "a_b.example.com",
    "-bad.example.com",
    "x..example.com",
    "www.example.co.uk",
    "example.co.uk",
    "*.example.co.uk",
    "co.uk",
    "user.github.io",
    "www.user.github.io",
    "github.io",
    "123.example.com",
    "example.123",
    "",
    "   ",
]
SEPARATORS = ["\n", "\n", "\n", "\r\n", "\r", "\u2028", "\x85", "\x0b"]
ISSUERS = [
    "C=US, O=Let's Encrypt, CN=R11",
    "C=US, O=DigiCert Inc, CN=DigiCert TLS RSA SHA256 2020 CA1",
    "",
    None,
]


def made_time(rng: random.Random) -> Any:
    year = rng.randint(2015, 2030)
    month, day = rng.randint(1, 12), rng.randint(1, 28)
    h, m, s = rng.randint(0, 23), rng.randint(0, 59), rng.randint(0, 59)
    base = f"{year:04d}-{month:02d}-{day:02d}"
    pick = rng.random()
    if pick < 0.55:
        return f"{base}T{h:02d}:{m:02d}:{s:02d}"
    if pick < 0.62:
        return f"{base}T{h:02d}:{m:02d}:{s:02d}.{rng.randint(0, 999999):06d}"
    if pick < 0.67:
        return f"{base} {h:02d}:{m:02d}:{s:02d}"
    if pick < 0.72:
        return f"{base}T{h:02d}:{m:02d}:{s:02d}Z"
    if pick < 0.77:
        return f"{base}T{h:02d}:{m:02d}:{s:02d}+0{rng.randint(0, 9)}:30"
    if pick < 0.80:
        return f"{base}T{h:02d}:{m:02d}:{s:02d}-05:00"
    if pick < 0.83:
        return base
    if pick < 0.87:
        return rng.randint(1_400_000_000, 1_900_000_000)
    if pick < 0.89:
        return rng.randint(1_400_000_000, 1_900_000_000) + 0.5
    if pick < 0.91:
        return str(rng.randint(1_400_000_000, 1_900_000_000))
    if pick < 0.93:
        return rng.randint(1_400_000_000_000, 1_900_000_000_000)
    return None


def made_entry(rng: random.Random, ids: list[int], chaos: float = 0.0) -> dict[str, Any]:
    names = rng.sample(IDENTITIES, rng.randint(0, 6))
    entry: dict[str, Any] = {
        "id": rng.choice(ids),
        "issuer_name": rng.choice(ISSUERS),
        "common_name": rng.choice([*names[:1], None, "example.com", "admin@example.com"]),
        "name_value": rng.choice(SEPARATORS).join(names) if names or rng.random() < 0.5 else None,
        "serial_number": rng.choice([f"{rng.getrandbits(64):x}", None, ""]),
        "not_before": made_time(rng),
        "not_after": made_time(rng),
        "entry_timestamp": made_time(rng),
    }
    if rng.random() < 0.1:
        entry["id"] = rng.choice([str(entry["id"]), float(entry["id"]), f" {entry['id']} "])
    for key in list(entry):
        if key != "id" and rng.random() < 0.08:
            del entry[key]
    if rng.random() < 0.1:
        entry["extra"] = "ignored"
    if rng.random() < chaos:
        key = rng.choice(list(entry) or ["id"])
        entry[key] = rng.choice(
            [
                True,
                False,
                1.5,
                -3,
                [],
                {},
                "garbage",
                "2026-13-01T00:00:00",
                "2026-01-01T25:00:00",
                "",
                12,
                "1e3",
                I64_MAX,
                -1,
                1e300,
                "0x10",
                "2026-01-01T00:00:00+24:00",
            ]
        )
    if rng.random() < chaos / 2:
        del entry["id"]
    return entry


def answer_doc(rng: random.Random, ids: list[int], chaos: float) -> bytes:
    entries = [made_entry(rng, ids, chaos) for _ in range(rng.randint(0, 12))]
    if rng.random() < chaos:
        entries.insert(rng.randint(0, len(entries)), rng.choice([1, "x", None, [], [{"id": 1}]]))
    return json.dumps(entries, ensure_ascii=rng.random() < 0.5).encode()


BROKEN_DOCS: list[bytes] = [
    b"",
    b" ",
    b"<html><body>Sorry, something went wrong</body></html>",
    b"\n\n<html>",
    b"[",
    b"[1,",
    b"[1,]",
    b'{"id": 1}',
    b"null",
    b"1",
    b'"x"',
    b"[{]",
    b'[{"id":1,}]',
    b'[{"id": 1} {"id": 2}]',
    b'[{"id": 1}] x',
    b'["abc',
    b'["\\x"]',
    b'["\\u12"]',
    b'["\\u12"',
    b'["\\u12zz"]',
    b'["\\ud800\\udc00"]',
    b'["\\ud800\\u0041"]',
    b"[NaN]",
    b"[Infinity, -Infinity]",
    b"[-]",
    b"[-x]",
    b"[1e5]",
    b"[1.5e]",
    b"[1.5e+]",
    b"[01]",
    b"[1.]",
    b"[.5]",
    b"[1E2, 2e-1]",
    b"[tru]",
    b"[nul]",
    b'["a\x01b"]',
    b'["a\tb"]',
    b"\xff",
    b"[\xc3\x28]",
    b"[\xe2\x82]",
    b"[\xe2\x82\x28]",
    b'["\xe2\x82',
    b'["\xf0\x9f\x98',
    b'["\xf0\x28\x8c\xbc"]',
    b'["\xed\xa0\x80"]',
    b'["\xed\xa0"]',
    b'["\xe0\x80\x80"]',
    b'["\xf4\x90\x80\x80"]',
    b"[\x80]",
    b"[\xc0\xaf]",
    b"\xef\xbb\xbf[]",
    b"\xef\xbb\xbf\xef\xbb\xbf[]",
    "[]".encode("utf-16-le"),
    "[]".encode("utf-16-be"),
    "[]".encode("utf-16"),
    '[{"id": 5}]'.encode("utf-32-le"),
    '[{"id": 5}]'.encode("utf-32"),
    b'\n[\n  {\n    "id": 1,\n    "not_before": "x"\n  }\n]',
    b'[{"id": 1, "id": 2}]',
    b'[{"id": 1, "not_before": null, "common_name": "a\\u2028b"}]',
    b'[{"id": 1, "not_before": 1e400}]',
    b'[{"id": 1, "not_before": -Infinity}]',
    b'[{"id": 1, "not_before": NaN}]',
    b'[{"id": 1, "not_before": 99999999999999999999999}]',
    b'[{"id": 1, "not_before": -99999999999999}]',
    b'[{"id": 1, "not_before": 1e16}]',
    b'[{"id": 1, "not_before": -1.25}]',
    b'[{"id": 1, "not_before": 20000000000.5}]',
    b'[{"id": 1, "not_before": "-1.5"}]',
    b'[{"id": 1, "not_before": "2026-09-20T07:32:51.1234567"}]',
    b'[{"id": 1, "not_before": "2026-02-30"}]',
    b'[{"id": 1, "not_before": "2026-09-20T07:32"}]',
    b'[{"id": 1, "not_before": " 2026-09-20"}]',
    b'[{"id": NaN}]',
    b'[{"id": true, "name_value": "x.example.com"}]',
    b'[{"id": 1, "not_after": "2026-09-20T07:32:51.5+05:30"}]',
    b'[{"id": 1, "not_after": "0001-01-01T00:00:00"}]',
    b'[{"id": 1, "issuer_name": 5}]',
    b"[{}]",
    b"[[]]",
    b"[1]",
    b'[{"id": 1}, {"id": 1, "common_name": "second"}]',
]


def broken_variants(rng: random.Random, k: int) -> list[bytes]:
    docs = list(BROKEN_DOCS)
    for _ in range(80 * k):
        doc = answer_doc(rng, list(range(1, 20)), 0.1)
        if rng.random() < 0.5 and doc:
            doc = doc[: rng.randint(0, len(doc) - 1)]
        else:
            at = rng.randint(0, max(0, len(doc) - 1))
            doc = doc[:at] + bytes([rng.choice(b'[]{},:"\\ \n0aE.-\xff\x80')]) + doc[at + 1 :]
        docs.append(doc)
    return docs


def made_der(rng: random.Random, precert: bool) -> bytes:
    body = bytes(rng.getrandbits(8) for _ in range(rng.randint(20, 200)))
    if precert:
        at = rng.randint(0, len(body))
        body = body[:at] + CT_POISON + body[at:]
    return b"\x30\x82" + len(body).to_bytes(2, "big") + body


def pem_of(der: bytes, crlf: bool = False) -> bytes:
    text = base64.b64encode(der)
    lines = [text[i : i + 64] for i in range(0, len(text), 64)]
    nl = b"\r\n" if crlf else b"\n"
    return b"-----BEGIN CERTIFICATE-----" + nl + nl.join(lines) + nl + b"-----END CERTIFICATE-----" + nl


def made_download(rng: random.Random) -> bytes:
    der = made_der(rng, rng.random() < 0.25)
    pick = rng.random()
    if pick < 0.6:
        return pem_of(der, rng.random() < 0.2)
    if pick < 0.67:
        return der
    if pick < 0.72:
        return b"junk before\n" + pem_of(der) + pem_of(made_der(rng, False))
    if pick < 0.76:
        return b"<html>not found</html>"
    if pick < 0.79:
        return b"-----BEGIN CERTIFICATE-----\n-----END CERTIFICATE-----\n"
    if pick < 0.82:
        return b"-----BEGIN CERTIFICATE-----" + base64.b64encode(b"\x31nope") + b"-----END CERTIFICATE-----"
    if pick < 0.86:
        pem = pem_of(der)
        at = rng.randint(28, len(pem) - 27)
        return pem[:at] + bytes([rng.choice(b"=!-A_\x00")]) + pem[at:]
    if pick < 0.9:
        text = base64.b64encode(der).rstrip(b"=")
        return b"-----BEGIN CERTIFICATE-----" + text + b"-----END CERTIFICATE-----"
    if pick < 0.93:
        return b"-----BEGIN CERTIFICATE-----" + base64.b64encode(der)
    if pick < 0.96:
        return b""
    return b"-----BEGIN CERTIFICATE-----x-----END CERTIFICATE----------END CERTIFICATE-----"


B64_CASES = [
    b"QQ",
    b"QQ=",
    b"QQ==",
    b"QUJD=",
    b"QUI",
    b"QUI=",
    b"QUI==",
    b"Q",
    b"QUJDR",
    b"QQ==QQ==",
    b"=QQ=",
    b"QUJD==",
    b"QQ=A",
    b"QUJD=QUJD",
    b"QU JD",
    b"QU-JD",
    b"MA==",
    b"MAA=",
    b"MAAA",
    b"MA",
    b"MA===",
    b"",
]


# ---------- inputs ----------

DOMAINS: list[Any] = [
    "example.com",
    "Example.COM.",
    "*.example.com",
    "*.Example.COM.",
    "com",
    "github.io",
    "user.github.io",
    "admin@example.com",
    "192.0.2.10",
    "not a domain",
    "",
    " ",
    "a" * 254,
    "a" * 253,
    ("abcdefghi." * 25) + "com",
    "b\u00fccher.de",
    "xn--bcher-kva.de",
    "co.uk",
    "example.co.uk",
    "localhost",
    "*.com",
    "exa mple.com",
    "-x.com",
    "a..com",
    "example.com\n",
    " example.com ",
    "example.com..",
    "foo.*.example.com",
    "1.2.3.4",
    "example.123",
    "\u00e9t\u00e9.fr",
    "*",
    "*.",
    "x.y",
    "a_b.example.com",
    1,
    1.5,
    None,
    True,
    [],
    {},
]
INTS: list[Any] = [
    0,
    1,
    20,
    99,
    100,
    101,
    -1,
    10000,
    10001,
    1000,
    3.0,
    3.5,
    "5",
    " 7 ",
    "1_0",
    "abc",
    "",
    True,
    False,
    None,
    [],
    I64_MAX,
    1e20,
    "0x10",
]
BOOLS: list[Any] = [True, False, 0, 1, 2, 1.0, 1.5, "true", "False", "yes", "off", "maybe", "", None, [], {}]
FIELDS: dict[str, list[Any]] = {
    "domain": DOMAINS,
    "include_expired": BOOLS,
    "max_certificates": INTS,
    "max_subdomains": INTS,
}


def input_cases(rng: random.Random, k: int) -> list[Any]:
    cases: list[Any] = [None, [], "example.com", 1, {}, {"domain": "example.com", "extra": 1}]
    for name, values in FIELDS.items():
        for value in values:
            base: dict[str, Any] = {"domain": "example.com"}
            base[name] = value
            cases.append(base)
    for _ in range(150 * k):
        raw: dict[str, Any] = {}
        for name, values in FIELDS.items():
            if rng.random() < 0.8:
                raw[name] = rng.choice(values)
        cases.append(raw)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = CrtShInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": model.model_dump(mode="json"), "errors": []}


# ---------- parse ----------


def entry_dump(e: CtEntry) -> dict[str, Any]:
    return {**e.model_dump(mode="json"), "identities": e.identities}


def parse_case(raw: bytes) -> dict[str, Any]:
    try:
        return {"raw": b64(raw), "ok": [entry_dump(e) for e in parse_entries(raw)]}
    except ParseError as e:
        return {"raw": b64(raw), "error": e.message}


def der_case(raw: bytes) -> dict[str, Any]:
    try:
        return {"raw": b64(raw), "der": der_of(raw).hex()}
    except ParseError as e:
        return {"raw": b64(raw), "error": e.message}


def parse_cases(rng: random.Random, k: int) -> dict[str, Any]:
    docs = [answer_doc(rng, list(range(1, 30)), 0.15) for _ in range(60 * k)]
    docs += broken_variants(rng, k)
    identities = [
        *IDENTITIES,
        *[d for d in DOMAINS if isinstance(d, str)],
        "\u212a.example.com",
        "WWW.\u0130.com",
    ]
    downloads = [made_download(rng) for _ in range(60 * k)]
    downloads += [b"-----BEGIN CERTIFICATE-----" + c + b"-----END CERTIFICATE-----" for c in B64_CASES]
    lists = []
    for _ in range(40 * k):
        raw = answer_doc(rng, list(range(1, 15)), 0.0)
        try:
            entries = parse_entries(raw)
        except ParseError:
            continue
        root = rng.choice(ROOTS)
        limit = rng.randint(0, 8)
        lists.append(
            {
                "raw": b64(raw),
                "root": root,
                "limit": limit,
                "subdomains": [s.model_dump(mode="json") for s in subdomains(entries, root)],
                "newest": [e.id for e in newest(entries, limit)],
            }
        )
    return {
        "entries": [parse_case(d) for d in docs],
        "host_names": [{"identity": i, "parsed": host_name(i)} for i in identities],
        "der": [der_case(d) for d in downloads],
        "lists": lists,
    }


# ---------- runs ----------


def response(spec: dict[str, Any]) -> httpx.Response:
    return httpx.Response(
        spec["status"], headers=spec.get("headers", {}), content=base64.b64decode(spec["body"])
    )


def made_answer(rng: random.Random, ids: list[int], chaos: float) -> dict[str, Any]:
    pick = rng.random()
    if pick < chaos:
        status, headers, body = rng.choice(
            [
                (503, {}, b""),
                (502, {}, b"Bad gateway"),
                (429, {"Retry-After": "30"}, b""),
                (429, {}, b""),
                (429, {"Retry-After": "soon"}, b""),
                (404, {}, b"not found"),
                (418, {}, b""),
                (200, {}, rng.choice(BROKEN_DOCS)),
                (200, {}, answer_doc(rng, ids, 0.5)),
            ]
        )
        return {"status": status, "headers": headers, "body": b64(body)}
    return {"status": 200, "body": b64(answer_doc(rng, ids, 0.0))}


def made_cert(rng: random.Random) -> dict[str, Any]:
    pick = rng.random()
    if pick < 0.75:
        return {"status": 200, "body": b64(made_download(rng))}
    status = rng.choice([404, 503, 502, 500, 418, 429])
    headers = {"Retry-After": "7"} if status == 429 and rng.random() < 0.5 else {}
    return {"status": status, "headers": headers, "body": b64(b"")}


CONFIGS: list[dict[str, Any] | None] = [
    None,
    None,
    None,
    {"download_budget_s": 0},
    {"max_json_mb": 0},
    {"query_timeout_s": "60", "cert_timeout_s": 15.5, "download_budget_s": "480"},
    {"max_json_mb": "64"},
]


def scenario(rng: random.Random) -> dict[str, Any]:
    root = rng.choice(ROOTS)
    ids = rng.sample(range(1, 40), rng.randint(1, 15))
    chaos = 0.12
    inp: dict[str, Any] = {"domain": rng.choice([root, root.upper() + ".", "*." + root])}
    if rng.random() < 0.3:
        inp["include_expired"] = False
    inp["max_certificates"] = rng.choice([0, 1, 2, 3, 5, 8, 20, 100])
    if rng.random() < 0.5:
        inp["max_subdomains"] = rng.choice([0, 1, 2, 5, 1000])
    answers = {root: made_answer(rng, ids, chaos), f"%.{root}": made_answer(rng, ids, chaos)}
    certs = {str(i): made_cert(rng) for i in ids if rng.random() < 0.9}
    return {
        "input": inp,
        "config": rng.choice(CONFIGS),
        "cancelled": rng.random() < 0.04,
        "answers": answers,
        "certs": certs,
    }


def fixed_scenarios() -> list[dict[str, Any]]:
    fixtures = ROOT / "backend" / "heimdall" / "adapters" / "ti_crtsh" / "fixtures"
    apex = b64((fixtures / "2026-10-12_q_example.com.json").read_bytes())
    wild = b64((fixtures / "2026-10-12_q_wildcard.example.com.json").read_bytes())
    pem = b64((fixtures / "2026-10-12_cert_9001.pem").read_bytes())
    pre = b64((fixtures / "2026-10-12_precert_9002.pem").read_bytes())
    ok = {"example.com": {"status": 200, "body": apex}, "%.example.com": {"status": 200, "body": wild}}
    certs = {
        "9001": {"status": 200, "body": pem},
        "9002": {"status": 200, "body": pre},
        "9003": {"status": 503, "body": ""},
        "8001": {"status": 404, "body": ""},
    }
    every = {d: {"status": 200, "body": pem} for d in ("9001", "9002", "9003", "8001")}
    fails = {d: {"status": 502, "body": ""} for d in ("9001", "9002", "9003", "8001")}
    empty = {"status": 200, "body": b64(b"[]")}
    base = {"input": {"domain": "example.com"}, "config": None, "cancelled": False, "answers": ok}
    return [
        {**base, "certs": certs},
        {**base, "certs": every},
        {**base, "certs": fails},
        {**base, "certs": every, "cancelled": True},
        {**base, "certs": every, "config": {"download_budget_s": 0}},
        {
            **base,
            "input": {
                "domain": "example.com",
                "include_expired": False,
                "max_certificates": 0,
                "max_subdomains": 2,
            },
            "certs": every,
        },
        {**base, "answers": {"example.com": empty, "%.example.com": empty}, "certs": every},
    ]


async def run_one(case: dict[str, Any]) -> dict[str, Any]:
    seen: list[list[list[str]]] = []

    def handler(request: httpx.Request) -> httpx.Response:
        seen.append([list(p) for p in request.url.params.multi_items()])
        q, d = request.url.params.get("q"), request.url.params.get("d")
        spec = case["answers"].get(q) if q is not None else case["certs"].get(d or "")
        return response(spec) if spec else httpx.Response(404)

    config = None if case["config"] is None else {**ADAPTER.meta.config, **case["config"]}
    client = httpx.AsyncClient(transport=httpx.MockTransport(handler))
    ctx = FakeContext(ADAPTER, config=config, http=client)
    if case["cancelled"]:
        ctx.cancelled.set()
    inp = CrtShInput.model_validate(case["input"])
    out: dict[str, Any] = dict(case)
    try:
        summary = await ADAPTER.run(ctx, inp)  # type: ignore[arg-type]
        out["summary"] = summary.model_dump(mode="json")
        out["error"] = None
    except AdapterError as e:
        out["summary"] = None
        retry = getattr(e, "retry_after", None)
        out["error"] = {"class": type(e).__name__, "message": str(e), "retry_after": retry}
    out["requests"] = seen
    out["captures"] = [
        {"sha256": c["sha256"], "mime": c.get("mime"), "source_url": c.get("source_url")}
        for c in ctx.captures
    ]
    out["results"] = [r.model_dump(mode="json") for r in ctx.results]
    out["emits"] = [
        {
            "id": e["id"],
            "schema": e["schema"],
            "props": {
                k: [str(x) for x in v] if isinstance(v, list) else [str(v)]
                for k, v in e["props"].items()
                if v is not None
            },
            "evidence": e["evidence"].sha256 if e["evidence"] is not None else None,
        }
        for e in ctx.emits
    ]
    out["entities"] = {i: {"schema": ent.schema, "props": ent.props} for i, ent in ctx.entities.items()}
    out["progress"] = [[pct, msg] for pct, msg in ctx.progress_calls]
    return out


def run_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cases = fixed_scenarios() + [scenario(rng) for _ in range(120 * k)]
    return [asyncio.run(run_one(c)) for c in cases]


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    inputs = [verdict(raw) for raw in input_cases(rng, k)]
    return {
        "inputs.json": dump({"schema": CrtShInput.model_json_schema(), "cases": inputs}),
        "parse.json": dump(parse_cases(rng, k)),
        "runs.json": dump(run_cases(rng, k)),
    }


# The Python of the backend image. `binascii.a2b_base64(strict_mode=True)` (PEM downloads) changed in
# 3.12.14 ("Excess padding not allowed"), so the files below are written and checked only on this one.
REFERENCE_PYTHON = (3, 12, 15)
PYTHON_BOUND = ("parse.json",)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true", help="compare with the committed files")
    ap.add_argument("--fuzz", type=int, default=1, help="N times more random cases")
    ap.add_argument("--seed", type=int, default=20261219)
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()
    files = build(args.fuzz, args.seed)
    on_reference = sys.version_info[:3] == REFERENCE_PYTHON
    if args.check:
        if not on_reference:
            sys.stderr.write(
                f"Python {sys.version.split()[0]} is not the reference "
                f"{'.'.join(map(str, REFERENCE_PYTHON))}: {', '.join(PYTHON_BOUND)} not checked\n"
            )
            files = {n: text for n, text in files.items() if n not in PYTHON_BOUND}
        stale = [
            n
            for n, text in files.items()
            if not (args.out / n).is_file() or (args.out / n).read_text() != text
        ]
        if stale:
            sys.stderr.write(f"stale ti_crtsh fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    if not on_reference:
        sys.stderr.write(f"run this on Python {'.'.join(map(str, REFERENCE_PYTHON))}, the backend image's\n")
        return 1
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
