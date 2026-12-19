"""Parity fixtures for the `heimdall-adapter-ti-rdap` crate (card A3, ADR-0043), written by the
Python reference adapter `heimdall/adapters/ti_rdap/` and the `json` module it reads answers with.

The Rust tests in `adapters/heimdall-adapter-ti-rdap/tests/parity.rs` read what this writes and must
agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/ti_rdap_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `TI_RDAP_PARITY_DIR` at DIR
to run the Rust tests on them). Without it the seed is fixed, so a rerun writes the same files.

What it writes (`parity_*.json`; the other files in the directory are the reference's own fixtures):
- `parity_inputs.json`: `RdapInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `parity_json.json`: byte strings (hex) and what `json.loads` makes of them: the value, tagged with
  its Python type so that dict order, ints and floats compare exactly, or the error's type and text.
- `parity_bootstrap.json`: bootstrap documents, `bootstrap_services` on each (or its `ParseError`
  text), and `base_urls` for a few domains.
- `parity_parse.json`: RDAP documents (mutations of the fixtures), `parse_domain` on each: the record,
  the `ParseError` text, or the exception Python doesn't catch (`TypeError: ...`).
- `parity_runs.json`: scenarios of one to three runs of the adapter (sharing its bootstrap cache) on
  `FakeContext` with scripted answers: the URLs asked, the summary or error, results, captures,
  entities emitted and log lines. Answer bodies are in `bodies`, by key.
"""

from __future__ import annotations

import argparse
import asyncio
import copy
import hashlib
import json
import math
import random
import sys
from pathlib import Path
from typing import Any
from urllib.parse import urljoin

import httpx
from pydantic import ValidationError

from heimdall.adapters.testing import FakeContext
from heimdall.adapters.ti_rdap import ADAPTER
from heimdall.adapters.ti_rdap import adapter as rdap_adapter
from heimdall.adapters.ti_rdap.adapter import RdapInput
from heimdall.adapters.ti_rdap.parse import base_urls, bootstrap_services, parse_domain
from heimdall.core.errors import AdapterError, ParseError

ROOT = Path(__file__).resolve().parents[2]
REF = ROOT / "backend" / "heimdall" / "adapters" / "ti_rdap" / "fixtures"
OUT = ROOT / "adapters" / "heimdall-adapter-ti-rdap" / "tests" / "fixtures"

BOOTSTRAP = "https://data.iana.org/rdap/dns.json"
REGISTRY = "https://rdap.verisign.com/com/v1/domain/example.com"
REGISTRAR = "https://rdap.registrar.example/domain/EXAMPLE.COM"


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


def ref(name: str) -> bytes:
    return (REF / name).read_bytes()


def tag(value: Any) -> Any:
    """A Python value from `json.loads`, written so that it compares exactly."""
    if value is None:
        return ["None"]
    if isinstance(value, bool):
        return ["bool", value]
    if isinstance(value, int):
        return ["int", str(value)]
    if isinstance(value, float):
        return ["float", repr(value)]
    if isinstance(value, str):
        return ["str", value]
    if isinstance(value, list):
        return ["list", [tag(v) for v in value]]
    return ["dict", [[k, tag(v)] for k, v in value.items()]]


def has_surrogate(text: str) -> bool:
    return any(0xD800 <= ord(c) <= 0xDFFF for c in text)


def clean_value(value: Any) -> bool:
    """True when the value holds no lone surrogate (the port reads those as U+FFFD)."""
    if isinstance(value, str):
        return not has_surrogate(value)
    if isinstance(value, list):
        return all(clean_value(v) for v in value)
    if isinstance(value, dict):
        return all(not has_surrogate(k) and clean_value(v) for k, v in value.items())
    return True


# ---------- inputs ----------

DOMAINS = [
    "example.com",
    "WWW.Example.com",
    "example.com.",
    " example.com ",
    "bücher.de",
    "xn--bcher-kva.de",
    "co.uk",
    "user.github.io",
    "a_b.example",
    "-bad.com",
    "bad-.com",
    "",
    " ",
    "not a domain",
    "a..b",
    "例え.テスト",
    "EXAMPLE.ORG",
    "x" * 63 + ".com",
    "x" * 64 + ".com",
    "\u00e9.fr",
    "a.b.c.d.e.f",
    "localhost",
    "127.0.0.1",
    "[::1]",
    "http://example.com",
    "exa mple.com",
    "ex\nample.com",
    "example.com\n",
    "\u017f.com",
    "K.com",
    "İ.com",
    "\u200b.com",
    "a" * 300,
]


def long_domain(rng: random.Random, n: int) -> str:
    labels = []
    while sum(len(label) + 1 for label in labels) < n:
        labels.append("a" * rng.randint(1, 63))
    return ".".join(labels)[:n].rstrip(".")


def input_cases(rng: random.Random, n: int) -> list[Any]:
    raws: list[Any] = [{"domain": d} for d in DOMAINS]
    raws += [{"domain": long_domain(rng, k)} for k in (250, 251, 252, 253, 254, 255)]
    raws += [
        {},
        None,
        [],
        "example.com",
        1,
        {"domain": None},
        {"domain": 1},
        {"domain": ["a"]},
        {"domain": True},
        {"domain": {"a": 1}},
        {"domain": 1.5},
        {"domain": "example.com", "x": 1},
    ]
    alphabet = "abcXYZ019-_.. éüß\u0130\u0131\u017f\t\n例"
    while len(raws) < n:
        raws.append({"domain": "".join(rng.choice(alphabet) for _ in range(rng.randint(0, 30)))})
    out = []
    for raw in raws:
        try:
            out.append(
                {"raw": raw, "ok": RdapInput.model_validate(raw).model_dump(mode="json"), "errors": []}
            )
        except ValidationError as exc:
            errors = [{"loc": list(e["loc"]), "msg": e["msg"]} for e in exc.errors()]
            out.append({"raw": raw, "ok": None, "errors": errors})
    return out


# ---------- json.loads ----------

JSON_DOCS = [
    b"",
    b"9" * 4300,  # CPython's int() digit limit: 4,300 reads, 4,301 is a ValueError
    b"-" + b"9" * 4301,
    b'{"a": [1, ' + b"1" * 5000 + b"]}",
    b" ",
    b"<html>",
    b'{"a":1,}',
    b"[1 2]",
    b'"abc',
    b'"a\x01"',
    b'"\\x"',
    b'"\\u12g4"',
    b"{1:2}",
    b'{"a" 1}',
    b"1 2",
    b"\xff",
    b"\xe2\x82",
    b"\xe2(\xa1",
    b"ab\ncd",
    b"-",
    b"-a",
    b"01",
    b"1.",
    b"1e",
    b"1e+",
    b"1e+5",
    b"1E-2",
    b"-0",
    b"-0.0",
    b"\xef\xbb\xbf{}",
    b"\xef\xbb\xbf",
    b"\xed\xa0\x80",
    b'[\n  "x\n',
    b"[",
    b"[   ",
    b"[1,",
    b"[1,]",
    b"{",
    b"{ ",
    b'{"a"',
    b'{"a":',
    b'{"a":1',
    b'{"a":1 "b"',
    b"null",
    b"nul",
    b"true",
    b"tru",
    b"false",
    b"NaN",
    b"Infinity",
    b"-Infinity",
    b"-Inf",
    b"Infinit",
    b'"\\ud83d\\ude00"',
    b'"\\ud83d"',
    b'"\\ud83d\\u0041"',
    b'"\\ud83d\\uzzzz"',
    b'"\\u0041',
    b'"\\u004',
    b'"\\',
    b'"\\"',
    b'{"a":1,"a":2,"b":3}',
    b"123456789012345678901234567890",
    b"1e400",
    b"-1e400",
    b"0.1",
    b"1.5e-7",
    b"[[[[]]]]",
    b"\t\r\n [] \t",
    b"\x00[\x00]",
    b"[\x00]\x00",
    b"\xfe\xff\x00[\x00]",
    b"\xff\xfe[\x00]\x00",
    b"\x00\x00\x00[\x00\x00\x00]",
    b"[\x00\x00\x00]\x00\x00\x00",
    b"\x00[",
    b"[\x00",
    b'"caf\xc3\xa9"',
    b'"\xf0\x9f\x98\x80"',
    b'"\xf4\x90\x80\x80"',
    b'"\xc0\xaf"',
    b'"\xe0\x80\xaf"',
    b'"\xf0\x80\x80\xaf"',
    b'"\xed\xb0\x80"',
    b"\x80",
    b"\xc2",
    b"\xc2\xc2",
    b"\xf0\x9f\x98",
    b'{"\xc3\xa9": "\xe2\x82\xac"}',
    b'["a",\n"b",\n 3 4]',
    b'{"a":[1,{"b":null}],"c":"\\n\\t\\/"}',
]

TOKENS = [
    b"{",
    b"}",
    b"[",
    b"]",
    b",",
    b":",
    b'"',
    b"a",
    b"1",
    b"-",
    b".",
    b"e",
    b"\\",
    b"u",
    b"0",
    b" ",
    b"\n",
    b"null",
    b"true",
    b'"k"',
    b"\xc3\xa9",
    b"\xff",
    b"\x00",
    b"N",
    b"I",
    b"/",
]


def json_cases(rng: random.Random, n: int) -> list[Any]:
    docs = list(JSON_DOCS)
    for name in (
        "bootstrap.json",
        "registry_example.com.json",
        "registrar_example.com.json",
        "not_found.json",
    ):
        raw = ref(name)
        docs.append(raw)
        for _ in range(4):
            cut = rng.randrange(len(raw))
            docs.append(raw[:cut])
            docs.append(raw[:cut] + bytes([rng.randrange(256)]) + raw[cut + 1 :])
        docs.append(raw.decode().encode("utf-16"))
        docs.append(raw.decode().encode("utf-16-le"))
    while len(docs) < n:
        docs.append(b"".join(rng.choice(TOKENS) for _ in range(rng.randint(1, 12))))
    out = []
    for raw in docs:
        try:
            value = json.loads(raw)
            if not clean_value(value):
                continue
            out.append({"hex": raw.hex(), "ok": tag(value)})
        except json.JSONDecodeError as exc:
            out.append({"hex": raw.hex(), "error": ["json", str(exc)]})
        except UnicodeDecodeError as exc:
            if "utf-8" not in str(exc):
                continue  # UTF-16/32 decode errors: the port's texts are approximate (README)
            out.append({"hex": raw.hex(), "error": ["decode", str(exc)]})
        except RecursionError:
            out.append({"hex": raw.hex(), "error": ["recursion", ""]})
        except ValueError as exc:  # an int of more than 4,300 digits
            out.append({"hex": raw.hex(), "error": ["value", str(exc)]})
    return out


# ---------- bootstrap ----------

ODD = [None, True, False, 0, 1, 1.5, "", "x", "com", [], {}, ["com"], {"com": 1}, [[]], "https://a/", -0.0]


def bootstrap_docs(rng: random.Random, n: int) -> list[Any]:
    base = json.loads(ref("bootstrap.json"))
    docs: list[Any] = [
        base,
        {},
        [],
        "services",
        1,
        None,
        {"services": None},
        {"services": 1},
        {"services": "ab"},
        {"services": "a"},
        {"services": ["ab"]},
        {"services": [["a"]]},
        {"services": [[]]},
        {"services": [{}]},
        {"services": {"x": 1}},
        {"services": [[1, ["u"]]]},
        {"services": [[["COM."], ["http://x/", "https://y/", "https://z/", "http://w/"]]]},
        {"services": [[[None, True, 1.5, 10], [1, None]]]},
        {"services": [[["a"], "uv"]]},
        {"services": [[{"com": 1}, {"https://k/": 2}]]},
        {"services": [[["..org.."], [["l"]]]]},
    ]
    while len(docs) < n:
        doc = copy.deepcopy(base)
        services = doc["services"]
        for _ in range(rng.randint(1, 3)):
            i = rng.randrange(len(services))
            what = rng.randrange(6)
            if what == 0:
                services[i] = copy.deepcopy(rng.choice(ODD))
            elif what == 1 and isinstance(services[i], list) and services[i]:
                services[i][rng.randrange(len(services[i]))] = copy.deepcopy(rng.choice(ODD))
            elif what == 2:
                services.append(
                    [
                        [rng.choice(["COM", "Org.", "io", "co.uk", "uk", ".net."])],
                        [
                            rng.choice(["https://a.example/", "http://b.example/", "ftp://c/"])
                            for _ in range(rng.randint(0, 3))
                        ],
                    ]
                )
            elif what == 3:
                doc["services"] = copy.deepcopy(rng.choice(ODD))
                break
            elif what == 4:
                services.reverse()
            else:
                del services[i]
                if not services:
                    break
        docs.append(doc)
    return docs


QUERIES = [
    "example.com",
    "www.example.com",
    "example.org",
    "example.de",
    "a.co.uk",
    "x.io",
    "none",
    "x.true",
    "x.1.5",
    "x.none",
    "com",
    "example.net",
]


def bootstrap_cases(rng: random.Random, n: int) -> list[Any]:
    out = []
    for doc in bootstrap_docs(rng, n):
        text = json.dumps(doc)
        try:
            services = bootstrap_services(json.loads(text))
            out.append(
                {"doc": text, "services": services, "bases": {q: base_urls(services, q) for q in QUERIES}}
            )
        except ParseError as exc:
            out.append({"doc": text, "error": str(exc)})
    return out


# ---------- parse_domain ----------

WORDS = [
    "REDACTED FOR PRIVACY",
    "Data Protected",
    "  Example   Holdings\tLtd ",
    "prİvacy",
    "pr\u0131vacy",
    "\u017ftatutory",
    "ma\u017fked",
    "Please query the RDDS service",
    "GDPR masked",
    "non-public",
    "Jane Doe",
    "",
    " ",
    "x@y",
    "no-at-sign",
    "Non-Public Data",
    "Proxy Ltd",
    "\u00a0Acme\u2003Corp\u3000",
    "Widgets\x1cInc",
    "WITHHELD",
    "Not Disclosed",
    "a\u212aed",
    "Statutory Masking Enabled",
]


def odd_value(rng: random.Random) -> Any:
    return copy.deepcopy(
        rng.choice([*ODD, rng.choice(WORDS), 2, -1, 0.0, "registration", [1, "a"], {"a": [1]}])
    )


def walk(value: Any, path: list[Any]) -> list[list[Any]]:
    """Every path into the value."""
    out = [path]
    if isinstance(value, dict):
        for k, v in value.items():
            out += walk(v, [*path, k])
    elif isinstance(value, list):
        for i, v in enumerate(value):
            out += walk(v, [*path, i])
    return out


def set_at(doc: Any, path: list[Any], value: Any) -> Any:
    if not path:
        return value
    node = doc
    for p in path[:-1]:
        node = node[p]
    node[path[-1]] = value
    return doc


def mutate(rng: random.Random, doc: Any) -> Any:
    doc = copy.deepcopy(doc)
    for _ in range(rng.randint(1, 4)):
        paths = walk(doc, [])
        path = rng.choice(paths)
        what = rng.randrange(8)
        if what < 3:
            doc = set_at(doc, path, odd_value(rng))
        elif what == 3 and path:
            node = doc
            for p in path[:-1]:
                node = node[p]
            del node[path[-1]]
        elif what == 4:
            doc = set_at(doc, path, rng.choice(WORDS))
        elif what == 5 and isinstance(doc, dict):
            doc.setdefault("entities", [])
            if isinstance(doc["entities"], list):
                doc["entities"].append(
                    {
                        "roles": [rng.choice(["registrant", "registrar", "abuse", "tech"])],
                        "handle": rng.choice(WORDS),
                        "vcardArray": [
                            "vcard",
                            [
                                ["version", {}, "text", "4.0"],
                                [
                                    rng.choice(["fn", "FN", "org", "email", "adr"]),
                                    rng.choice([{}, {"cc": rng.choice(["GB", " de ", "", 1])}, []]),
                                    "text",
                                    rng.choice([*WORDS, ["a", "b", "c", "d", "e", "f", "Utopia"]]),
                                ],
                            ],
                        ],
                        "entities": rng.choice(
                            [
                                [],
                                [
                                    {
                                        "roles": ["abuse"],
                                        "vcardArray": ["vcard", [["email", {}, "text", "abuse@x.example"]]],
                                    }
                                ],
                                "ab",
                                None,
                            ]
                        ),
                    }
                )
        elif what == 6 and isinstance(doc, dict):
            doc.setdefault("links", [])
            if isinstance(doc["links"], list):
                doc["links"].append(
                    {
                        "rel": rng.choice(["related", "self"]),
                        "type": rng.choice(["application/rdap+json", "text/html"]),
                        "href": rng.choice(
                            [
                                "https://r.example/domain/x",
                                "http://r.example/domain/x",
                                "https://r.example/entity/x",
                                REGISTRY + "/",
                                5,
                            ]
                        ),
                    }
                )
        elif what == 7 and isinstance(doc, dict):
            doc.setdefault("events", [])
            if isinstance(doc["events"], list):
                doc["events"].insert(
                    0,
                    {
                        "eventAction": rng.choice(
                            [
                                "Registration",
                                "EXPIRATION",
                                "last changed",
                                "LAST CHANGED",
                                None,
                                1,
                                "transfer",
                            ]
                        ),
                        "eventDate": rng.choice(["2001-01-01T00:00:00Z", 5, None, "", "garbage"]),
                    },
                )
    return doc


def parse_cases(rng: random.Random, n: int) -> list[Any]:
    bases = [
        json.loads(ref(name))
        for name in (
            "registry_example.com.json",
            "registrar_example.com.json",
            "registry_redacted.example.org.json",
        )
    ]
    docs: list[Any] = [
        *list(bases),
        json.loads(ref("not_found.json")),
        {"objectClassName": "domain"},
        [],
        None,
        {"objectClassName": "domain", "ldhName": " Example.COM. "},
        {"objectClassName": "domain", "ldhName": "  "},
        {"objectClassName": "entity"},
    ]
    while len(docs) < n:
        docs.append(mutate(rng, rng.choice(bases)))
    out = []
    for doc in docs:
        text = json.dumps(doc, ensure_ascii=rng.random() < 0.5)
        url = rng.choice([REGISTRY, REGISTRAR, "https://r.example/domain/x", "https://rdap.example/x"])
        case: dict[str, Any] = {"doc": text, "source_url": url}
        try:
            case["ok"] = parse_domain(json.loads(text), url).model_dump(mode="json")
        except ParseError as exc:
            case["error"] = str(exc)
        except Exception as exc:  # what the reference doesn't catch
            case["crash"] = f"{type(exc).__name__}: {exc}"
        out.append(case)
    return out


# ---------- runs ----------


class Bodies:
    def __init__(self) -> None:
        self.by_key: dict[str, str] = {}

    def add(self, raw: bytes) -> str:
        key = hashlib.sha256(raw).hexdigest()[:16]
        self.by_key[key] = raw.hex()
        return key


def answer(bodies: Bodies, status: int, body: bytes = b"", **headers: str) -> dict[str, Any]:
    return {"status": status, "body": bodies.add(body), "headers": headers}


def registry_doc(rng: random.Random, name: str, registrar_link: str | None) -> bytes:
    doc = json.loads(ref("registry_example.com.json"))
    doc["ldhName"] = rng.choice([name, name.upper(), name + "."])
    doc["links"] = [link for link in doc["links"] if link.get("rel") != "related"]
    if registrar_link:
        doc["links"].append({"rel": "related", "type": "application/rdap+json", "href": registrar_link})
    if rng.random() < 0.3:
        doc = mutate(rng, doc)
        if isinstance(doc, dict):
            doc["ldhName"] = name
            doc["objectClassName"] = "domain"
    return json.dumps(doc).encode()


def registrar_doc(rng: random.Random, name: str) -> bytes:
    doc = json.loads(ref("registrar_example.com.json"))
    doc["ldhName"] = name.upper()
    if rng.random() < 0.4:
        doc = mutate(rng, doc)
        if isinstance(doc, dict):
            doc["ldhName"] = name
            doc["objectClassName"] = "domain"
    if rng.random() < 0.2 and isinstance(doc, dict):  # a registrant whose values FtM refuses
        entities = doc.get("entities")
        for e in entities if isinstance(entities, list) else []:
            if isinstance(e, dict) and isinstance(e.get("roles"), list) and "registrant" in e["roles"]:
                e["vcardArray"] = [
                    "vcard",
                    [
                        ["org", {}, "text", "Acme"],
                        ["email", {}, "text", rng.choice(["bad@", "a@b@c", "x@y"])],
                        ["adr", {"cc": rng.choice(["ZZ", "Atlantis", "gb"])}, "text", []],
                    ],
                ]
    return json.dumps(doc).encode()


def failing(rng: random.Random, bodies: Bodies, url_host: str) -> dict[str, Any]:
    kind = rng.randrange(12)
    if kind == 0:
        return {"fail": "ConnectError"}
    if kind == 1:
        return {"fail": "timeout"}
    if kind == 2:
        return answer(
            bodies,
            429,
            **({"Retry-After": rng.choice(["60", "1.5", "abc", " 7 ", "0"])} if rng.random() < 0.7 else {}),
        )
    if kind == 3:
        return answer(bodies, rng.choice([403, 500, 502, 503, 418, 400, 204, 304, 300, 201]))
    if kind == 4:
        return answer(bodies, rng.choice([301, 302, 303, 307, 308]))  # a redirect without a location
    if kind == 5:
        return answer(
            bodies,
            200,
            rng.choice(
                [
                    b"",
                    b"<html>",
                    b"\xff\xfe",
                    b'{"objectClassName": "entity"}',
                    b"[1, 2",
                    b'{"objectClassName":"domain","ldhName":"other.com"}',
                ]
            ),
        )
    if kind == 6:
        return answer(bodies, 404, b"")
    if kind == 7:
        return answer(
            bodies,
            rng.choice([301, 302, 307]),
            Location=rng.choice(
                [
                    "http://redis:6379/",
                    "http://127.0.0.1/x",
                    "https://10.0.0.1/x",
                    "http://" + url_host + "/x",
                    "https://intranet/x",
                    "ftp://a.example/",
                ]
            ),
        )
    return answer(bodies, 200, b'{"objectClassName": "domain", "ldhName": "%s"}' % url_host.encode())


def scenario(rng: random.Random, bodies: Bodies) -> dict[str, Any]:
    name = rng.choice(
        [
            "example.com",
            "example.com",
            "example.org",
            "example.net",
            "foo.co.uk",
            "example.de",
            "herokuapp.com",
        ]
    )
    domains = {
        "example.com": ["example.com", "WWW.Example.com", "a.b.example.com"],
        "example.org": ["example.org"],
        "example.net": ["example.net", "x.example.net"],
        "foo.co.uk": ["foo.co.uk", "www.foo.co.uk"],
        "example.de": ["example.de"],
        "herokuapp.com": ["myapp.herokuapp.com"],
    }[name]
    bootstrap_url = BOOTSTRAP
    routes: dict[str, Any] = {}
    # The bootstrap file.
    pick = rng.random()
    if pick < 0.8:
        routes[bootstrap_url] = answer(bodies, 200, ref("bootstrap.json"))
    elif pick < 0.88:
        doc = rng.choice(bootstrap_docs(rng, 40)[20:])
        routes[bootstrap_url] = answer(bodies, 200, json.dumps(doc).encode())
    else:
        routes[bootstrap_url] = failing(rng, bodies, "data.iana.org")
    base = {
        "example.com": "https://rdap.verisign.com/com/v1/",
        "example.net": "https://rdap.verisign.com/com/v1/",
        "example.org": "https://rdap.publicinterestregistry.org/rdap/",
        "foo.co.uk": "https://rdap.nominet.uk/uk/",
        "herokuapp.com": "https://rdap.verisign.com/com/v1/",
    }.get(name)
    registrar = rng.choice([REGISTRAR, "https://rdap.registrar.example/domain/" + name, None])
    if base is not None:
        registry_url = base.rstrip("/") + "/domain/" + name
        pick = rng.random()
        if pick < 0.6:
            routes[registry_url] = answer(bodies, 200, registry_doc(rng, name, registrar))
        elif pick < 0.75:
            # A redirect chain to the record.
            hops = rng.randint(1, 5)
            url = registry_url
            for i in range(hops):
                nxt = rng.choice(
                    [
                        f"/hop{i}/domain/{name}",
                        f"https://rdap.mirror.example/hop{i}",
                        f"hop{i}",
                        f"//rdap.other.example/hop{i}?q=1",
                    ]
                )
                routes[url] = answer(bodies, rng.choice([301, 302, 303, 307, 308]), Location=nxt)
                url = str(httpx.URL(urljoin(url, nxt)))
            routes[url] = answer(bodies, 200, registry_doc(rng, name, registrar))
        else:
            routes[registry_url] = failing(rng, bodies, httpx.URL(registry_url).host)
    if registrar is not None:
        pick = rng.random()
        if pick < 0.6:
            routes[registrar] = answer(bodies, 200, registrar_doc(rng, name))
        elif pick < 0.7:
            routes[registrar] = answer(
                bodies,
                302,
                Location=rng.choice(["/domain/" + name.upper() + "/x", "http://rdap.registrar.example/y"]),
            )
            routes["https://rdap.registrar.example/domain/" + name.upper() + "/x"] = answer(
                bodies, 200, registrar_doc(rng, name)
            )
        else:
            routes[registrar] = failing(rng, bodies, "rdap.registrar.example")
    runs = []
    for _ in range(rng.choice([1, 1, 1, 2, 3])):
        config: dict[str, Any] = {}
        if rng.random() < 0.3:
            config["follow_registrar"] = rng.choice(
                ["false", "true", "0", "1", " YES ", "off", False, True, 0, 1, "maybe"]
            )
        if rng.random() < 0.2:
            config["max_bytes"] = rng.choice(["1000", 500, " 2_000_000 ", 3000, "100000", 1500.7, True])
        if rng.random() < 0.3:
            config["bootstrap_ttl_s"] = rng.choice(["0", 0, 86400, "inf", "nan", "1e9", -1])
        runs.append({"domain": rng.choice(domains), "config": config, "cancelled": rng.random() < 0.08})
    return {"routes": routes, "runs": runs}


def fixed_scenarios(bodies: Bodies) -> list[dict[str, Any]]:
    """The reference's own test scenarios, as scenarios."""
    ok = lambda name: answer(bodies, 200, ref(name), **{"Content-Type": "application/rdap+json"})  # noqa: E731
    default = {
        BOOTSTRAP: ok("bootstrap.json"),
        REGISTRY: ok("registry_example.com.json"),
        REGISTRAR: ok("registrar_example.com.json"),
    }

    def run(d, **kw):
        return {
            "domain": d,
            "config": kw.get("config", {}),
            "cancelled": kw.get("cancelled", False),
        }

    return [
        {"routes": default, "runs": [run("WWW.Example.com")]},
        {"routes": default, "runs": [run("example.com"), run("example.com")]},
        {"routes": {**default, REGISTRAR: answer(bodies, 503)}, "runs": [run("example.com")]},
        {"routes": default, "runs": [run("example.com", config={"follow_registrar": "false"})]},
        {
            "routes": {
                **default,
                REGISTRY: answer(bodies, 302, Location="/com/v1/domain/EXAMPLE.COM"),
                "https://rdap.verisign.com/com/v1/domain/EXAMPLE.COM": ok("registry_example.com.json"),
                REGISTRAR: answer(bodies, 302, Location="http://redis:6379/"),
            },
            "runs": [run("example.com")],
        },
        {"routes": {BOOTSTRAP: ok("bootstrap.json")}, "runs": [run("unregistered.com"), run("example.de")]},
        {
            "routes": {**default, REGISTRY: ok("registry_redacted.example.org.json")},
            "runs": [run("example.com")],
        },
        {
            "routes": {BOOTSTRAP: ok("bootstrap.json")},
            "runs": [run("myapp.herokuapp.com"), run("user.github.io")],
        },
        {"routes": default, "runs": [run("example.com", config={"max_bytes": "1000"})]},
        {
            "routes": {
                BOOTSTRAP: ok("bootstrap.json"),
                REGISTRY: answer(bodies, 429, **{"Retry-After": "60"}),
            },
            "runs": [run("example.com")],
        },
        {"routes": default, "runs": [run("co.uk")]},
        {"routes": {BOOTSTRAP: {"fail": "ConnectError"}}, "runs": [run("example.com")]},
        {"routes": default, "runs": [run("example.com", cancelled=True)]},
        {  # an int past CPython's 4,300-digit limit: json.loads raises ValueError, uncaught
            "routes": {**default, REGISTRAR: answer(bodies, 200, b'{"port43": ' + b"7" * 4301 + b"}")},
            "runs": [run("example.com")],
        },
    ]


def handler_for(routes: dict[str, Any], bodies: Bodies, seen: list[str]):
    def handler(request: httpx.Request) -> httpx.Response:
        url = str(request.url)
        seen.append(url)
        spec = routes.get(url)
        if spec is None:
            return httpx.Response(404, content=ref("not_found.json"))
        if "fail" in spec:
            if spec["fail"] == "timeout":
                raise httpx.ReadTimeout("timed out", request=request)
            raise httpx.ConnectError("route down", request=request)
        return httpx.Response(
            spec["status"], content=bytes.fromhex(bodies.by_key[spec["body"]]), headers=spec["headers"]
        )

    return handler


def mask_ids(emits: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Entities without a strong key get a random id (`hd-u-<ulid>`), and so does anything whose id
    is derived from one (the link to such a holder): those become `random#<n>` in order of
    appearance, as `tests/parity.rs` masks the port's."""
    names: dict[str, str] = {}

    def name(value: str) -> str:
        return names.setdefault(value, f"random#{len(names)}")

    for emit in emits:
        derived = False
        for values in emit["props"].values():
            for i, v in enumerate(values):
                if v.startswith("hd-u-") or v in names:
                    values[i] = name(v)
                    derived = True
        if derived or emit["id"].startswith("hd-u-"):
            emit["id"] = name(emit["id"])
    return emits


def props_lists(props: dict[str, Any]) -> dict[str, list[str]]:
    return {k: (list(v) if isinstance(v, list) else [v]) for k, v in props.items()}


async def run_scenario(spec: dict[str, Any], bodies: Bodies) -> list[dict[str, Any]]:
    rdap_adapter._bootstrap.clear()  # pyright: ignore[reportPrivateUsage]
    out = []
    for run in spec["runs"]:
        seen: list[str] = []
        client = httpx.AsyncClient(transport=httpx.MockTransport(handler_for(spec["routes"], bodies, seen)))
        config = {**ADAPTER.meta.config, **run["config"]}
        ctx = FakeContext(ADAPTER, http=client, config=config)
        if run["cancelled"]:
            ctx.cancelled.set()
        record: dict[str, Any] = {"summary": None, "error": None, "crash": None}
        try:
            summary = await ADAPTER.run(ctx, RdapInput(domain=run["domain"]))
            record["summary"] = {
                "message": summary.message,
                "results": summary.results,
                "evidence": summary.evidence,
            }
        except AdapterError as exc:
            retry = getattr(exc, "retry_after", None)
            record["error"] = {"class": type(exc).__name__, "message": str(exc), "retry_after": retry}
        except Exception as exc:
            record["crash"] = f"{type(exc).__name__}: {exc}"
        await client.aclose()
        record["seen"] = seen
        record["results"] = [r.model_dump(mode="json") for r in ctx.results]
        record["captures"] = [
            {"source_url": c.get("source_url"), "mime": c.get("mime"), "sha256": c["sha256"]}
            for c in ctx.captures
        ]
        record["emits"] = mask_ids(
            [
                {
                    "id": e["id"],
                    "schema": e["schema"],
                    "props": props_lists(e["props"]),
                    "evidence": e["evidence"].sha256 if e["evidence"] else None,
                }
                for e in ctx.emits
            ]
        )
        record["log"] = [[level, event, kw] for level, event, kw in ctx.log.lines]
        out.append(record)
    return out


def run_cases(rng: random.Random, n: int) -> dict[str, Any]:
    bodies = Bodies()
    scenarios = fixed_scenarios(bodies)
    while len(scenarios) < n:
        scenarios.append(scenario(rng, bodies))
    cases = []
    for spec in scenarios:
        records = asyncio.run(run_scenario(spec, bodies))
        for r in records:
            if (
                r["error"]
                and r["error"]["retry_after"] is not None
                and not math.isfinite(r["error"]["retry_after"])
            ):
                r["error"]["retry_after"] = None
        cases.append({**spec, "records": records})
    return {"bodies": bodies.by_key, "scenarios": cases}


# ---------- main ----------


def build(fuzz: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    return {
        "parity_inputs.json": dump(
            {"schema": RdapInput.model_json_schema(), "cases": input_cases(rng, 150 * fuzz)}
        ),
        "parity_json.json": dump(json_cases(rng, 400 * fuzz)),
        "parity_bootstrap.json": dump(bootstrap_cases(rng, 150 * fuzz)),
        "parity_parse.json": dump(parse_cases(rng, 400 * fuzz)),
        "parity_runs.json": dump(run_cases(rng, 200 * fuzz)),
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
            sys.stderr.write(f"stale ti_rdap fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
