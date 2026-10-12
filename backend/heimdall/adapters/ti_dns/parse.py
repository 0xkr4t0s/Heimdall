"""Pure parsing for ti_dns (04 §3 rule 2): DNS questions and answers in wire format (RFC 1035), as
DNS-over-HTTPS carries them (RFC 8484). No I/O, so tests run on fixtures."""

from __future__ import annotations

from typing import Literal

import dns.exception
import dns.message
import dns.name
import dns.rcode
import dns.rdata
import dns.rdatatype
from pydantic import BaseModel

from heimdall.core.errors import ParseError
from heimdall.graph import normalize as n

RRType = Literal["A", "AAAA", "CNAME", "MX", "NS", "TXT", "SOA", "CAA"]
DEFAULT_RRTYPES: tuple[RRType, ...] = ("A", "AAAA", "CNAME", "MX", "NS", "TXT", "SOA", "CAA")
ADDRESS_TYPES = frozenset({"A", "AAAA"})


class DnsRecord(BaseModel):
    """One record of an answer. `name` is its owner, which differs from the queried domain at the
    end of a CNAME chain."""

    name: str
    rrtype: str
    value: str
    ttl: int


class DnsAnswer(BaseModel):
    rrtype: str
    rcode: str  # "NOERROR", "NXDOMAIN", "SERVFAIL", ...
    records: list[DnsRecord]


def make_query(domain: str, rrtype: str) -> bytes:
    """The question in wire format. ID 0, as RFC 8484 §4.1 recommends for DoH (it makes answers
    cacheable, and HTTPS already ties the answer to the request)."""
    query = dns.message.make_query(domain, rrtype, use_edns=0)
    query.id = 0
    return query.to_wire()


def _name(name: dns.name.Name) -> str:
    return name.to_text(omit_final_dot=True).lower() if name != dns.name.root else "."


def record_value(rrtype: str, rdata: dns.rdata.Rdata) -> str:
    """The record's value as `HdDnsRecord.value` holds it: addresses compressed, host names
    lower-case without the final dot, TXT strings joined (as SPF and DKIM read them)."""
    if rrtype in ADDRESS_TYPES:
        return n.ip(str(rdata.address))  # pyright: ignore[reportAttributeAccessIssue]
    if rrtype in ("CNAME", "NS", "PTR", "DNAME"):
        return _name(rdata.target)  # pyright: ignore[reportAttributeAccessIssue]
    if rrtype == "MX":
        return f"{rdata.preference} {_name(rdata.exchange)}"  # pyright: ignore[reportAttributeAccessIssue]
    if rrtype == "TXT":
        return b"".join(rdata.strings).decode("utf-8", errors="replace")  # pyright: ignore[reportAttributeAccessIssue]
    if rrtype == "SOA":
        soa = rdata
        return " ".join(
            [_name(soa.mname), _name(soa.rname)]  # pyright: ignore[reportAttributeAccessIssue]
            + [str(getattr(soa, f)) for f in ("serial", "refresh", "retry", "expire", "minimum")]
        )
    return rdata.to_text()


def parse_answer(query_wire: bytes, answer_wire: bytes) -> DnsAnswer:
    """The answer section of a response to `query_wire`. Raises `ParseError` for anything that
    isn't a DNS message answering that question. DNSSEC signatures are left out."""
    try:
        query = dns.message.from_wire(query_wire)
        answer = dns.message.from_wire(answer_wire)
    except (dns.exception.DNSException, ValueError) as exc:
        raise ParseError(f"not a DNS message: {exc}") from exc
    if not query.is_response(answer):
        raise ParseError("the DNS answer does not match the question")
    rrtype = dns.rdatatype.to_text(query.question[0].rdtype)
    records: list[DnsRecord] = []
    for rrset in answer.answer:
        if rrset.rdtype == dns.rdatatype.RRSIG:
            continue
        rtype = dns.rdatatype.to_text(rrset.rdtype)
        try:
            owner = n.domain(rrset.name.to_text())
        except n.NormalizationError:
            continue  # an owner name 03 §3 can't normalise (e.g. the root); nothing to hang it on
        for value in sorted(record_value(rtype, rdata) for rdata in rrset):  # an RRset has no order
            records.append(DnsRecord(name=owner, rrtype=rtype, value=value, ttl=rrset.ttl))
    return DnsAnswer(rrtype=rrtype, rcode=dns.rcode.to_text(answer.rcode()), records=records)


def message_text(wire: bytes) -> str:
    """A parsed message in the zone-file-like text form `dig` shows, for the evidence bundle."""
    return dns.message.from_wire(wire).to_text()
