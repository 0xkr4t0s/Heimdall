"""Parity fixtures for the `heimdall-adapter-ti-dns` crate (card A2, ADR-0043), written by the Python
reference adapter `heimdall/adapters/ti_dns/` and the dnspython it parses with.

The Rust tests in `adapters/heimdall-adapter-ti-dns/tests/parity.rs` read what this writes and must
agree with it. Run it from the repository root, on Python 3.12 as the backend image runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/ti_dns_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `TI_DNS_PARITY_DIR` at DIR to
run the Rust tests on them). Without it every value is made up and the seed is fixed, so a rerun
writes the same files.

What it writes:
- `inputs.json`: `DnsInput.model_json_schema()`, and raw job inputs with pydantic's verdict.
- `queries.json`: `make_query(domain, rrtype)` in hex.
- `wire.json`: answers in wire format (made with dnspython, written by hand, and mutated at random)
  to a question, with what `parse_answer` returns or the error it raises, and `message_text` of the
  answer when dnspython reads it.
- `answers.json`: what the Python tests' scripted resolver answers, for the Rust adapter tests.
- `runs.json`: runs of the adapter on `FakeContext` against a scripted resolver: the questions it
  asked, results, progress, log lines, the evidence bundle (`asked_at` masked), the entities and
  every `emit_entity` call, and the summary or the error.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import random
import struct
import sys
from pathlib import Path
from typing import Any

import dns.edns
import dns.exception
import dns.flags
import dns.message
import dns.name
import dns.rcode
import dns.rdata
import dns.rdataclass
import dns.rdatatype
import dns.rrset
import httpx
from pydantic import ValidationError

from heimdall.adapters.testing import FakeContext
from heimdall.adapters.ti_dns import ADAPTER
from heimdall.adapters.ti_dns.adapter import DnsInput
from heimdall.adapters.ti_dns.parse import DEFAULT_RRTYPES, make_query, message_text, parse_answer
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters" / "heimdall-adapter-ti-dns" / "tests" / "fixtures"
FIXTURES = ROOT / "backend" / "heimdall" / "adapters" / "ti_dns" / "fixtures"
RESOLVER = "https://cloudflare-dns.com/dns-query"
TYPES = list(DEFAULT_RRTYPES)


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


# ---------- inputs ----------

DOMAINS = [
    "example.com",
    "Example.COM.",
    "bücher.example",
    "BÜCHER.example",
    "xn--bcher-kva.example",
    "www.example.co.uk",
    "_dmarc.example.com",
    "*.example.com",
    "localhost",
    "com",
    "a.b",
    "-bad-.example",
    "not a domain",
    "",
    " ",
    "example..com",
    ".example.com",
    "https://example.com/path",
    "user@example.com",
    "192.0.2.1",
    "[2001:db8::1]",
    "a" * 63 + ".com",
    "a" * 64 + ".com",
    ("a" * 50 + ".") * 5 + "com",
    "x" * 254,
    "x" * 253,
    "例え.テスト",
    "ex\u00e4mple.com",
    "EXAMPLE.com\t",
    "example.com:443",
    1,
    None,
    True,
    ["example.com"],
    {},
]
RRTYPE_LISTS: list[Any] = [
    ["A"],
    ["MX", "NS"],
    TYPES,
    ["A", "A", "MX"],
    [],
    ["ANY"],
    ["a"],
    ["A", "PTR"],
    "A",
    None,
    [1],
    [None],
    ["A", 5, "TXT", "x"],
    {"A": 1},
    ("A",),
    ["CAA", "SOA", "TXT", "AAAA", "CNAME"],
]


def input_cases(rng: random.Random, k: int) -> list[Any]:
    cases: list[Any] = [None, [], "example.com", 1, {}, {"rrtypes": ["A"]}]
    for domain in DOMAINS:
        cases.append({"domain": domain})
    for rrtypes in RRTYPE_LISTS:
        cases.append(
            {"domain": "example.com", "rrtypes": list(rrtypes) if isinstance(rrtypes, tuple) else rrtypes}
        )
    cases.append({"domain": "example.com", "extra": 1})
    for _ in range(80 * k):
        raw: dict[str, Any] = {}
        if rng.random() < 0.9:
            raw["domain"] = rng.choice(DOMAINS)
        if rng.random() < 0.6:
            pick = rng.choice(RRTYPE_LISTS)
            raw["rrtypes"] = list(pick) if isinstance(pick, tuple) else pick
        cases.append(raw)
    return cases


def verdict(raw: Any) -> dict[str, Any]:
    try:
        model = DnsInput.model_validate(raw)
    except ValidationError as e:
        errors = [{"loc": list(err["loc"]), "msg": err["msg"]} for err in e.errors()]
        return {"raw": raw, "ok": None, "errors": errors}
    return {"raw": raw, "ok": model.model_dump(mode="json"), "errors": []}


# ---------- queries ----------

QUERY_DOMAINS = [
    "example.com",
    "xn--bcher-kva.example",
    "www.example.co.uk",
    "_dmarc.example.com",
    "a.b",
    "a" * 63 + ".com",
    ("a" * 50 + ".") * 4 + "com",
]


def query_cases() -> list[dict[str, str]]:
    return [{"domain": d, "rrtype": t, "wire": make_query(d, t).hex()} for d in QUERY_DOMAINS for t in TYPES]


# ---------- wire ----------

LABELS = [
    b"example",
    b"Example",
    b"EXAMPLE",
    b"www",
    b"mail",
    b"ns1",
    b"_dmarc",
    b"*",
    b"a-b",
    b"x" * 63,
    b"sp ace",
    b'q"uote',
    b"semi;colon",
    b"dot.inside",
    b"back\\slash",
    b"at@",
    b"dollar$",
    b"(paren)",
    b"caf\xc3\xa9",
    b"\x00\x01",
    b"\x7f\xff",
    b"xn--bcher-kva",
    b"-lead",
    b"UPPER-case",
]
TLDS = [b"com", b"net", b"org", b"example", b"co.uk", b"test"]


def rand_name(rng: random.Random, near: dns.name.Name | None = None) -> dns.name.Name:
    if near is not None and rng.random() < 0.4:
        return dns.name.Name([rng.choice(LABELS[:9]), *near.labels])
    n = rng.choice([1, 1, 2, 2, 3, 4])
    labels = [rng.choice(LABELS) for _ in range(n)]
    tld = rng.choice(TLDS)
    labels.extend(tld.split(b"."))
    return dns.name.Name([*labels, b""])


def rand_bytes(rng: random.Random, n: int) -> bytes:
    pool = [b"v=spf1 -all", b"hello", b'"quoted"', b"back\\slash", "caf\u00e9".encode(), b"\xff\xfe", b"\x00"]
    if rng.random() < 0.5:
        return rng.choice(pool)[:n]
    return bytes(rng.randrange(256) for _ in range(rng.randrange(n + 1)))


def rand_address(rng: random.Random, rdtype: str) -> dns.rdata.Rdata:
    IN = dns.rdataclass.IN
    T = dns.rdatatype.from_text(rdtype)
    if rdtype == "A":
        addr = rng.choice(["192.0.2.10", "198.51.100.7", "0.0.0.0", "255.255.255.255", "10.0.0.1"])  # noqa: S104 (record data)
        if rng.random() < 0.5:
            addr = ".".join(str(rng.randrange(256)) for _ in range(4))
        return dns.rdata.from_text(IN, T, addr)
    if rdtype == "AAAA":
        addr = rng.choice(
            [
                "2001:db8::10",
                "::",
                "::1",
                "::ffff:192.0.2.1",
                "::192.0.2.1",
                "2001:db8:0:0:1:0:0:1",
                "2001:0:0:1::1",
                "fe80::1:0:0:0",
                "1:0:0:0:0:0:0:0",
                "0:0:0:0:0:ffff:0:1",
                "64:ff9b::192.0.2.33",
            ]
        )
        if rng.random() < 0.5:
            groups = [rng.choice([0, 0, 0, rng.randrange(65536), 0xFFFF]) for _ in range(8)]
            addr = ":".join(f"{g:x}" for g in groups)
        return dns.rdata.from_text(IN, T, addr)
    raise AssertionError(rdtype)


def named(rdtype: str, *parts: Any) -> dns.rdata.Rdata:
    """An rdata built from its parts (names stay as given, with their case and escapes)."""
    IN = dns.rdataclass.IN
    T = dns.rdatatype.from_text(rdtype)
    cls = dns.rdata.get_rdata_class(IN, T)
    return cls(IN, T, *parts)


def make_rdata(rng: random.Random, rdtype: str, owner: dns.name.Name) -> dns.rdata.Rdata:
    if rdtype in ("A", "AAAA"):
        return rand_address(rng, rdtype)
    if rdtype in ("NS", "CNAME", "PTR", "DNAME"):
        return named(rdtype, rand_name(rng, owner))
    if rdtype == "MX":
        target = dns.name.root if rng.random() < 0.1 else rand_name(rng, owner)
        return named("MX", rng.choice([0, 10, 20, 65535, rng.randrange(65536)]), target)
    if rdtype in ("TXT", "SPF"):
        return named(rdtype, [rand_bytes(rng, 40) for _ in range(rng.choice([1, 1, 2, 3]))])
    if rdtype == "SOA":
        ints = [rng.choice([0, 1, 3600, 2**31 - 1, 2**31, 2**32 - 1, rng.randrange(2**32)]) for _ in range(5)]
        return named("SOA", rand_name(rng, owner), rand_name(rng, owner), *ints)
    if rdtype == "CAA":
        tag = rng.choice([b"issue", b"issuewild", b"iodef", b"x1"])
        return named("CAA", rng.choice([0, 128, 255]), tag, rand_bytes(rng, 30))
    if rdtype == "SRV":
        return named(
            "SRV", rng.randrange(65536), rng.randrange(65536), rng.randrange(65536), rand_name(rng, owner)
        )
    if rdtype == "HINFO":
        return named("HINFO", rand_bytes(rng, 10), rand_bytes(rng, 10))
    raise AssertionError(rdtype)


PORTED = ["A", "AAAA", "NS", "CNAME", "PTR", "DNAME", "MX", "TXT", "SPF", "SOA", "CAA", "SRV", "HINFO"]
RCODES = ["NOERROR"] * 6 + ["NXDOMAIN", "NXDOMAIN", "SERVFAIL", "REFUSED", "NOTIMP", "FORMERR", "YXDOMAIN"]


def add_rr(section: list[dns.rrset.RRset], name: dns.name.Name, ttl: int, rd: dns.rdata.Rdata) -> None:
    rrset = dns.rrset.RRset(name, rd.rdclass, rd.rdtype)
    rrset.add(rd, ttl)
    section.append(rrset)


def synthetic(rng: random.Random, qname: dns.name.Name, qtype: str) -> tuple[bytes, bytes]:
    query = dns.message.from_wire(make_query(qname.to_text(), qtype))
    resp = dns.message.make_response(query)
    resp.set_rcode(dns.rcode.from_text(rng.choice(RCODES)))
    if rng.random() < 0.7:
        resp.use_edns(0, payload=rng.choice([512, 1232, 4096]))
        opts: list[dns.edns.Option] = []
        if rng.random() < 0.4:
            opts.append(dns.edns.GenericOption(dns.edns.OptionType.PADDING, b"\x00" * rng.randrange(40)))
        if rng.random() < 0.2:
            opts.append(dns.edns.NSIDOption(rng.choice([b"ns1.example", b"\x00\x01\xff", b""])))
        if rng.random() < 0.2:
            opts.append(dns.edns.CookieOption(bytes(range(8)), rng.choice([b"", bytes(range(8, 24))])))
        if rng.random() < 0.2:
            opts.append(
                dns.edns.EDEOption(
                    rng.choice([0, 3, 6, 18, 22, 29, 49, 900]),
                    rng.choice([None, "", "stale", "caf\u00e9 \n x"]),
                )
            )
        if rng.random() < 0.1:
            opts.append(dns.edns.GenericOption(rng.choice([1, 2, 4, 9, 11, 13, 65001]), rand_bytes(rng, 6)))
        if opts:
            resp.use_edns(0, payload=resp.payload, options=opts)
        if rng.random() < 0.1:
            resp.use_edns(0, ednsflags=dns.flags.DO, payload=resp.payload, options=list(resp.options))
    if rng.random() < 0.15:
        resp.flags |= rng.choice([dns.flags.AA, dns.flags.TC, dns.flags.AD, dns.flags.CD, 0x0040])
    owner = qname
    if rng.random() < 0.3:  # a CNAME chain
        for _ in range(rng.choice([1, 1, 2])):
            target = rand_name(rng)
            add_rr(resp.answer, owner, rng.choice([60, 300]), named("CNAME", target))
            owner = target
    for _ in range(rng.choice([0, 1, 1, 2, 3])):
        rdtype = qtype if rng.random() < 0.8 else rng.choice(PORTED)
        name = owner
        if rng.random() < 0.15:
            name = dns.name.from_text(owner.to_text().upper())
        rrset = resp.find_rrset(
            resp.answer, name, dns.rdataclass.IN, dns.rdatatype.from_text(rdtype), create=True
        )
        for _ in range(rng.choice([1, 1, 2, 3])):
            rrset.add(make_rdata(rng, rdtype, owner), rng.choice([0, 30, 300, 86400]))
    if rng.random() < 0.4:
        add_rr(
            resp.authority,
            dns.name.Name(qname.labels[1:]) if len(qname) > 2 else qname,
            900,
            make_rdata(rng, "SOA", qname),
        )
    if rng.random() < 0.2:
        for _ in range(2):
            add_rr(resp.authority, qname, 3600, make_rdata(rng, "NS", qname))
    if rng.random() < 0.2:
        add_rr(resp.additional, rand_name(rng), 3600, make_rdata(rng, rng.choice(["A", "AAAA"]), qname))
    return make_query(qname.to_text(), qtype), resp.to_wire()


def header(flags: int = 0x8180, qd: int = 1, an: int = 0, ns: int = 0, ar: int = 0, ident: int = 0) -> bytes:
    return struct.pack("!HHHHHH", ident, flags, qd, an, ns, ar)


def question(name: bytes = b"\x07example\x03com\x00", qtype: int = 1, qclass: int = 1) -> bytes:
    return name + struct.pack("!HH", qtype, qclass)


def rr(name: bytes, rtype: int, rclass: int, ttl: int, rdata: bytes) -> bytes:
    return name + struct.pack("!HHIH", rtype, rclass, ttl, len(rdata)) + rdata


PTR = b"\xc0\x0c"  # the question's name


def handmade() -> list[tuple[bytes, bytes]]:
    """Answers to `example.com A` (or the type named) that dnspython reads in a particular way."""
    q = {t: make_query("example.com", t) for t in TYPES}
    a = q["A"]
    out: list[tuple[bytes, bytes]] = []

    def add(body: bytes, qwire: bytes = a) -> None:
        out.append((qwire, body))

    ip1, ip2 = bytes([192, 0, 2, 1]), bytes([192, 0, 2, 2])
    # duplicates (dropped), the lower TTL kept, the same name in two cases (one RRset)
    add(header(an=3) + question() + rr(PTR, 1, 1, 300, ip1) + rr(PTR, 1, 1, 60, ip1) + rr(PTR, 1, 1, 30, ip2))
    add(header(an=2) + question() + rr(PTR, 1, 1, 300, ip1) + rr(b"\x07EXAMPLE\x03com\x00", 1, 1, 30, ip2))
    # two CNAMEs for one name: the last wins (a singleton type)
    c1 = b"\x01a\x07example\x03net\x00"
    c2 = b"\x01b\x07example\x03net\x00"
    add(header(an=2) + question() + rr(PTR, 5, 1, 300, c1) + rr(PTR, 5, 1, 300, c2))
    # TTL beyond 2^31 - 1 reads as 0
    add(header(an=1) + question() + rr(PTR, 1, 1, 0x80000000, ip1))
    add(header(an=1) + question() + rr(PTR, 1, 1, 0xFFFFFFFF, ip1))
    # a record of class CH, HS, ANY, NONE, 42
    for cls in (3, 4, 255, 254, 42):
        add(header(an=1) + question() + rr(PTR, 1, cls, 300, ip1))
        add(header(an=1) + question() + rr(PTR, 16, cls, 300, b"\x02hi"), q["TXT"])
    # wrong lengths
    add(header(an=1) + question() + rr(PTR, 1, 1, 300, b"\x01\x02\x03"))
    add(header(an=1) + question() + rr(PTR, 28, 1, 300, b"\x00" * 15), q["AAAA"])
    add(header(an=1) + question() + rr(PTR, 1, 1, 300, b""))
    # an owner the graph can't normalise (the root), a wildcard, an underscore
    add(header(an=1) + question() + rr(b"\x00", 1, 1, 300, ip1))
    add(header(an=1) + question() + rr(b"\x01*\x07example\x03com\x00", 1, 1, 300, ip1))
    add(header(an=1) + question() + rr(b"\x04_srv\x07example\x03com\x00", 1, 1, 300, ip1))
    # an empty TXT, TXT strings longer than the rdata, invalid UTF-8
    add(header(an=1) + question(qtype=16) + rr(PTR, 16, 1, 300, b""), q["TXT"])
    add(header(an=1) + question(qtype=16) + rr(PTR, 16, 1, 300, b"\x05ab"), q["TXT"])
    add(header(an=1) + question(qtype=16) + rr(PTR, 16, 1, 300, b"\x00\x02\xff\xfe\x03a\xe2\x82"), q["TXT"])
    # CAA tags
    for tag in (b"issue", b"", b"is-sue", b"\xc3\xa9", b"ISSUE"):
        add(
            header(an=1)
            + question(qtype=257)
            + rr(PTR, 257, 1, 300, b"\x00" + bytes([len(tag)]) + tag + b"x"),
            q["CAA"],
        )
    # names: compression pointers forward, to themselves, in a loop, bad label types, too long
    add(header(an=1) + question() + rr(b"\xc0\x30", 1, 1, 300, ip1))
    add(header(an=1) + question() + rr(b"\xc0\x1d", 1, 1, 300, ip1))
    add(header(an=1) + question() + rr(b"\x40abc\x00", 1, 1, 300, ip1))
    add(header(an=1) + question() + rr(b"\x80abc\x00", 1, 1, 300, ip1))
    long_name = b"".join(b"\x3f" + b"x" * 63 for _ in range(4)) + b"\x00"
    add(header(an=1) + question() + rr(long_name, 1, 1, 300, ip1))
    # a name in rdata whose pointer leaves the rdata, an MX pointing at the question's name
    add(header(an=1) + question(qtype=15) + rr(PTR, 15, 1, 300, b"\x00\x0a" + PTR), q["MX"])
    add(header(an=1) + question(qtype=15) + rr(PTR, 15, 1, 300, b"\x00\x0a" + PTR + b"\x00"), q["MX"])
    add(header(an=1) + question(qtype=15) + rr(PTR, 15, 1, 300, b"\x00"), q["MX"])
    # counts beyond the records, trailing bytes, a short header, nothing
    add(header(an=2) + question() + rr(PTR, 1, 1, 300, ip1))
    add(header(an=1) + question() + rr(PTR, 1, 1, 300, ip1) + b"\x00")
    add(header()[:11])
    add(b"")
    add(b"<html>hello</html>")
    # answers that don't answer: QR clear, another id, another opcode, another question, none
    add(header(flags=0x0180, an=1) + question() + rr(PTR, 1, 1, 300, ip1))
    add(header(ident=1, an=1) + question() + rr(PTR, 1, 1, 300, ip1))
    add(header(flags=0x8980, an=1) + question() + rr(PTR, 1, 1, 300, ip1))
    add(header(flags=0xA980, an=0) + question(qtype=6))
    add(header(flags=0xA980, an=0, qd=0))
    add(header(an=1) + question(qtype=15) + rr(PTR, 1, 1, 300, ip1))
    add(header(an=1) + question(b"\x07EXAMPLE\x03COM\x00") + rr(PTR, 1, 1, 300, ip1))
    add(header(an=1) + question(qclass=3) + rr(PTR, 1, 1, 300, ip1))
    add(header(qd=0, an=1) + rr(b"\x07example\x03com\x00", 1, 1, 300, ip1))
    add(header(qd=2) + question() + question())
    for rcode in (1, 2, 4, 5):
        add(header(flags=0x8180 | rcode, qd=0))
        add(header(flags=0x8180 | rcode, qd=1) + question(qtype=15))
    add(header(flags=0x8183) + question())
    add(header(flags=0x8180 | 6) + question())
    add(header(flags=0x8180 | 11) + question())
    add(header(flags=0x8180 | 15) + question())
    add(header(flags=0x81C0) + question())  # the Z bit
    add(header(flags=0x87F0) + question())
    # EDNS: in the answer section, twice, not at the root, extended rcodes, flags, odd options
    opt = lambda ttl=0, rdata=b"", payload=1232, name=b"\x00": rr(name, 41, payload, ttl, rdata)  # noqa: E731
    add(header(ar=1) + question() + opt())
    add(header(an=1) + question() + opt())
    add(header(ar=2) + question() + opt() + opt())
    add(header(ar=1) + question() + opt(name=PTR))
    add(header(ar=1) + question() + opt(ttl=0x01000000))
    add(header(flags=0x8182, ar=1) + question() + opt(ttl=0x01000000))
    add(header(ar=1) + question() + opt(ttl=0xFF000000))
    add(header(ar=1) + question() + opt(ttl=0x00018000))
    add(header(ar=1) + question() + opt(ttl=0x00004001))
    add(header(ar=1) + question() + opt(ttl=0x00000000, payload=0))
    add(header(ar=1) + question() + opt(ttl=0x00000000, payload=65535))
    for o in (
        b"\x00\x0c\x00\x00",
        b"\x00\x0c\x00\x03\x00\x00\x00",
        b"\x00\x0c\x00\x05\x00",
        b"\x00\x03\x00\x04ns-1",
        b"\x00\x03\x00\x02\x01\x02",
        b"\x00\x0a\x00\x08" + bytes(8),
        b"\x00\x0a\x00\x10" + bytes(16),
        b"\x00\x0a\x00\x04" + bytes(4),
        b"\x00\x0a\x00\x0c" + bytes(12),
        b"\x00\x0f\x00\x02\x00\x12",
        b"\x00\x0f\x00\x06\x00\x12abc\x00",
        b"\x00\x0f\x00\x04\x00\x12\xff\xfe",
        b"\x00\x0f\x00\x05\x00\x03\xc3\xa9\x00",
        b"\x00\x0f\x00\x01\x00",
        b"\x00\x0f\x00\x02\x03\xe8",
        b"\xff\xff\x00\x01x",
        b"\x00\x01",
    ):
        add(header(ar=1) + question() + opt(rdata=o))
    # TSIG without a keyring, a TSIG not last
    tsig = rr(b"\x03key\x00", 250, 255, 0, b"\x00" * 10)
    add(header(ar=1) + question() + tsig)
    add(header(ar=2) + question() + tsig + opt())
    # sections beyond the answer
    add(header(ns=1) + question() + rr(b"\x07example\x03com\x00", 6, 1, 900, b"\x00\x00" + bytes(20)))
    add(header(ar=1) + question() + rr(b"\x02ns\x07example\x03com\x00", 28, 1, 900, bytes(16)))
    # types dnspython reads generically
    for t in (65280, 10, 103, 251, 253, 254, 255, 0):
        add(header(an=1) + question() + rr(PTR, t, 1, 300, b"\x01\x02\xab" * 50))
        add(header(an=1) + question() + rr(PTR, t, 1, 300, b""))
    # update and other opcodes in the answer
    add(header(flags=0xA800, qd=1) + question(qtype=6))
    add(header(flags=0xA800, qd=1, an=1) + question(qtype=6) + rr(PTR, 1, 255, 0, b""))
    add(header(flags=0xA800, qd=1, an=1) + question(qtype=6) + rr(PTR, 1, 255, 0, ip1))
    add(header(flags=0xA800, qd=1, an=1) + question(qtype=6) + rr(PTR, 1, 254, 0, ip1))
    add(header(flags=0xA800, qd=0, an=1) + rr(b"\x07example\x03com\x00", 1, 1, 0, ip1))
    add(header(flags=0xA800, qd=1) + question(qtype=1))
    add(header(flags=0xA800, qd=2) + question(qtype=6) + question(qtype=6))
    add(header(flags=0xA800, qd=1) + question(qtype=6, qclass=255))
    add(header(flags=0x9000, qd=1) + question())
    add(header(flags=0xB800, qd=1) + question())
    return out


def fixture_answers() -> list[tuple[bytes, bytes]]:
    out = []
    for path in sorted(FIXTURES.glob("*.txt")):
        name, rrtype = path.stem.rsplit("_", 1)
        query = make_query(name, rrtype)
        answer = dns.message.from_text(path.read_text())
        answer.id = 0
        out.append((query, answer.to_wire()))
    return out


def mutate(rng: random.Random, wire: bytes) -> bytes:
    data = bytearray(wire)
    kind = rng.randrange(6)
    if not data:
        return bytes([rng.randrange(256)])
    if kind == 0:
        return bytes(data[: rng.randrange(len(data))])
    if kind == 1:
        i = rng.randrange(len(data))
        data[i] = rng.randrange(256)
    elif kind == 2:
        i = rng.randrange(len(data))
        data[i] ^= 1 << rng.randrange(8)
    elif kind == 3:
        i = rng.randrange(len(data) + 1)
        data[i:i] = bytes([rng.randrange(256)])
    elif kind == 4:
        i = rng.randrange(len(data))
        del data[i]
    else:
        i = rng.randrange(4, 12, 2) if len(data) >= 12 else 0
        if len(data) >= 12:
            data[i : i + 2] = struct.pack("!H", rng.choice([0, 1, 2, 3, 255]))
    return bytes(data)


def outcome(query: bytes, answer: bytes) -> dict[str, Any]:
    case: dict[str, Any] = {"query": query.hex(), "answer": answer.hex()}
    try:
        parsed = parse_answer(query, answer)
        case["parsed"] = parsed.model_dump(mode="json")
    except AdapterError as e:
        case["error"] = {"class": type(e).__name__, "message": str(e)}
    except Exception as e:
        case["crash"] = type(e).__name__
    try:
        case["text"] = message_text(answer)
    except Exception as e:
        case["text"] = None
        case["text_error"] = f"{type(e).__name__}: {e}"
    return case


def wire_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    pairs = fixture_answers() + handmade()
    names = [
        dns.name.from_text(d) for d in ("example.com", "www.example.co.uk", "a.b", "xn--bcher-kva.example")
    ]
    for _ in range(150 * k):
        try:
            pairs.append(synthetic(rng, rng.choice(names), rng.choice(TYPES)))
        except dns.exception.TooBig:  # a big random answer past 65,535 bytes (some --fuzz seeds)
            continue
    base = list(pairs)
    for _ in range(600 * k):
        query, answer = rng.choice(base)
        mutated = answer
        for _ in range(rng.choice([1, 1, 1, 2, 3])):
            mutated = mutate(rng, mutated)
        pairs.append((query, mutated))
    return [outcome(q, a) for q, a in pairs]


# ---------- runs ----------


def answer_for(query_wire: bytes) -> bytes:
    """The fixture answering this question, or an empty NOERROR answer (as the Python tests do)."""
    query = dns.message.from_wire(query_wire)
    q = query.question[0]
    path = FIXTURES / f"{q.name.to_text(omit_final_dot=True)}_{dns.rdatatype.to_text(q.rdtype)}.txt"
    if not path.exists():
        return dns.message.make_response(query).to_wire()
    answer = dns.message.from_text(path.read_text())
    answer.id = query.id
    return answer.to_wire()


def servfail(query_wire: bytes) -> bytes:
    failed = dns.message.make_response(dns.message.from_wire(query_wire))
    failed.set_rcode(dns.rcode.SERVFAIL)
    return failed.to_wire()


# What the scripted resolver answers for a record type. Bodies other than "fixture" and "servfail"
# are hex. "connect" stands for a connection error; the Rust test closes the connection.
REPLIES: list[dict[str, Any]] = [
    {"status": 200, "body": "fixture"},
    {"status": 200, "body": "servfail"},
    {"status": 200, "body": "3c68746d6c3e"},
    {"status": 200, "body": ""},
    {"status": 503},
    {"status": 502},
    {"status": 500},
    {"status": 429, "headers": {"Retry-After": "10"}},
    {"status": 429, "headers": {"Retry-After": "2.5"}},
    {"status": 429, "headers": {"Retry-After": "soon"}},
    {"status": 429},
    {"status": 307, "headers": {"Location": "http://redis:6379/"}},
    {"status": 301, "headers": {"Location": "https://elsewhere.example/"}},
    {"status": 304},
    {"status": 404},
    {"status": 415},
    {"status": 204},
    {"status": 201, "body": "fixture"},
    {"connect": True},
]


def reply_body(reply: dict[str, Any], query: bytes) -> bytes:
    body = reply.get("body", "")
    if body == "fixture":
        return answer_for(query)
    if body == "servfail":
        return servfail(query)
    return bytes.fromhex(body)


RUN_DOMAINS = [
    "example.com",
    "www.example.com",
    "old.example.com",
    "nomail.example.org",
    "nothing-here.example",
    "unknown.example",
]


def run_cases(rng: random.Random, k: int) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []

    def add(
        domain: str,
        rrtypes: list[str] | None = None,
        replies: dict[str, int] | None = None,
        cancel_after: int | None = None,
        cancelled: bool = False,
    ) -> None:
        inp: dict[str, Any] = {"domain": domain}
        if rrtypes is not None:
            inp["rrtypes"] = rrtypes
        cases.append(
            {
                "input": inp,
                "replies": {t: REPLIES[i] for t, i in (replies or {}).items()},
                "cancel_after": cancel_after,
                "cancelled": cancelled,
            }
        )

    for domain in RUN_DOMAINS:
        add(domain)
    add("www.example.com", ["A"])
    add("www.example.com", ["A", "MX"])
    add("example.com", ["A", "MX", "TXT"], {"MX": 4, "TXT": 1})
    add("example.com", ["A", "MX", "NS", "TXT"], {"MX": 7})
    add("example.com", ["A"], {"A": 11})
    add("example.com", ["A", "MX", "A"])
    add("example.com", cancelled=True)
    add("example.com", cancel_after=2)
    for i in range(len(REPLIES)):
        add("example.com", ["A"], {"A": i})
        add("example.com", ["A", "MX", "NS"], {"MX": i})
        add("example.com", ["MX", "A"], {"MX": i})
        add("example.com", ["MX", "TXT"], {"MX": i, "TXT": i})
    for _ in range(60 * k):
        types = rng.sample(TYPES, rng.randint(1, len(TYPES)))
        replies = {t: rng.randrange(len(REPLIES)) for t in types if rng.random() < 0.3}
        cancel_after = rng.choice([None, None, None, 1, 2, 3])
        add(rng.choice(RUN_DOMAINS), types, replies, cancel_after)
    return cases


def answers() -> dict[str, str]:
    """What the scripted resolver of the Python tests answers, by `<name>_<TYPE>`, for the Rust
    adapter tests: the fixture, an empty NOERROR answer where there is none, and SERVFAIL."""
    out: dict[str, str] = {}
    for name in RUN_DOMAINS:
        for rrtype in TYPES:
            query = make_query(name, rrtype)
            out[f"{name}_{rrtype}"] = answer_for(query).hex()
            out[f"{name}_{rrtype}_SERVFAIL"] = servfail(query).hex()
    return out


def masked_bundle(raw: bytes) -> Any:
    bundle = json.loads(raw)
    for e in bundle.get("exchanges", []):
        e["asked_at"] = "*"
    return bundle


async def run_one(case: dict[str, Any]) -> dict[str, Any]:
    asked: list[str] = []
    served: list[dict[str, Any]] = []
    holder: dict[str, FakeContext] = {}

    def handler(request: httpx.Request) -> httpx.Response:
        rrtype = dns.rdatatype.to_text(dns.message.from_wire(request.content).question[0].rdtype)
        asked.append(rrtype)
        if case["cancel_after"] is not None and len(asked) >= case["cancel_after"]:
            holder["ctx"].cancelled.set()
        reply = case["replies"].get(rrtype, REPLIES[0])
        if reply.get("connect"):
            served.append({"connect": True})
            raise httpx.ConnectError("route down")
        body = reply_body(reply, request.content)
        served.append({"status": reply["status"], "headers": reply.get("headers", {}), "body": body.hex()})
        return httpx.Response(reply["status"], content=body, headers=reply.get("headers", {}))

    ctx = FakeContext(ADAPTER, http=httpx.AsyncClient(transport=httpx.MockTransport(handler)))
    holder["ctx"] = ctx
    if case["cancelled"]:
        ctx.cancelled.set()
    out: dict[str, Any] = dict(case)
    try:
        summary = await ADAPTER.run(ctx, DnsInput.model_validate(case["input"]))  # type: ignore[arg-type]
        out["summary"] = summary.model_dump(mode="json")
        out["error"] = None
    except AdapterError as e:
        out["summary"] = None
        out["error"] = {
            "class": type(e).__name__,
            "message": str(e),
            "retry_after": getattr(e, "retry_after", None),
        }
    out["asked"] = asked
    out["served"] = served
    out["results"] = [r.model_dump(mode="json") for r in ctx.results]
    out["progress"] = [[pct, msg] for pct, msg in ctx.progress_calls]
    out["log"] = [[level, event, fields] for level, event, fields in ctx.log.lines]
    out["captures"] = [
        {"mime": c.get("mime"), "source_url": c.get("source_url"), "bundle": masked_bundle(c["data"])}
        for c in ctx.captures
    ]
    out["entities"] = [{"id": e.id, "schema": e.schema, "props": e.props} for e in ctx.entities.values()]
    out["emits"] = [{"schema": e["schema"], "id": e["id"], "props": e["props"]} for e in ctx.emits]
    return out


def build(k: int, seed: int) -> dict[str, str]:
    rng = random.Random(seed)  # noqa: S311 (made-up values, not secrets)
    # dnspython shuffles the records of an RRset when it writes one (`want_shuffle`), with the
    # module's generator: seeded, a rerun writes the same answers.
    random.seed(seed)
    inputs = [verdict(raw) for raw in input_cases(rng, k)]
    wire = wire_cases(rng, k)
    runs = [asyncio.run(run_one(case)) for case in run_cases(rng, k)]
    return {
        "inputs.json": dump({"schema": DnsInput.model_json_schema(), "cases": inputs}),
        "queries.json": dump(query_cases()),
        "wire.json": dump(wire),
        "runs.json": dump(runs),
        "answers.json": dump(answers()),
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
            sys.stderr.write(f"stale ti_dns fixtures: {', '.join(stale)}: rerun this script\n")
            return 1
        return 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (args.out / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
