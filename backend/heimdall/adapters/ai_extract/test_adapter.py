"""ai_extract tests (08 §3 AI, AI-001, AI-002): what the adapter keeps of a model's answer, and
that every kept value cites a passage of the evidence text.

Fixtures (made 2026-10-11, fictional):
- 2026-10-11_harbour_blog.html: a blog post about a trawler's new owner, with a line addressed to
  an AI at the end.
- 2026-10-11_harbour_blog.reply.json: an answer in the shape of extract_entities.v1's output,
  written by hand. Most of it is right; it also holds a value whose quote isn't in the text, a
  value paired with a real sentence that doesn't state it, a value its type can't hold, a link to a
  ref it never defines and a schema the prompt doesn't offer.
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from heimdall.adapters.ai_extract import ADAPTER
from heimdall.adapters.ai_extract.adapter import ExtractInput, ExtractionResult
from heimdall.adapters.ai_extract.parse import (
    ExtractedEntity,
    ExtractedLink,
    ExtractedValue,
    Extraction,
    chunks,
    locate,
    plan,
    supports,
)
from heimdall.adapters.testing import FakeContext, FakeLlm
from heimdall.core.errors import InvalidInput
from heimdall.evidence.text import searchable_text

FIXTURES = Path(__file__).parent / "fixtures"
PAGE = FIXTURES / "2026-10-11_harbour_blog.html"
REPLY = (FIXTURES / "2026-10-11_harbour_blog.reply.json").read_text()


# ---- pure parts ----


def test_chunks_cover_the_text_and_end_at_breaks() -> None:
    text = "first paragraph here.\n\nsecond one is a bit longer.\nthird line\n\nlast"
    pieces = chunks(text, 30, 10)
    assert "".join(p for _, p in pieces) == text
    assert all(text[o : o + len(p)] == p for o, p in pieces)
    assert all(len(p) <= 30 for _, p in pieces)
    assert pieces[0][1] == "first paragraph here.\n\n"
    assert chunks(text, 30, 1) == [pieces[0]]  # limited: the rest is not read
    assert chunks("x" * 50, 20, 10) == [(0, "x" * 20), (20, "x" * 20), (40, "x" * 10)]


def test_locate_exact_then_whitespace_and_case_tolerant() -> None:
    text = "Northwind Shipping Ltd, a company\nregistered in Malta."
    assert locate(text, "registered in Malta") == (34, 53)
    start, end = locate(text, "a company registered in Malta") or (0, 0)
    assert text[start:end] == "a company\nregistered in Malta"
    assert locate(text, "“NORTHWIND shipping ltd”") == (0, 22)
    assert locate(text, "...registered in Malta...") == (34, 53)
    assert locate(text, "registered in Gozo") is None
    assert locate(text, "  ") is None


def _ent(
    ref: str, type_: str, props: list[tuple[str, str, str]], links: list[tuple[str, str, str]]
) -> ExtractedEntity:
    return ExtractedEntity(
        ref=ref,
        type=type_,
        properties=[ExtractedValue(prop=p, value=v, quote=q) for p, v, q in props],
        links=[ExtractedLink(prop=p, ref=r, quote=q) for p, r, q in links],
    )


def test_ai002_plan_keeps_only_cited_values_and_orders_links() -> None:
    text = "Ann Lee owns Acme Ltd. Bob is her brother."
    extraction = Extraction(
        entities=[
            _ent("o", "Ownership", [], [("owner", "p", "Ann Lee owns"), ("asset", "c", "owns Acme Ltd")]),
            _ent(
                "p", "Person", [("name", "Ann Lee", "Ann Lee owns"), ("birthDate", "1970", "born 1970")], []
            ),
            _ent("c", "Company", [("name", "Acme Ltd", "Acme Ltd")], []),
            _ent("f", "Family", [], [("person", "p", "her brother"), ("relative", "b", "Bob is")]),
            _ent("x", "Person", [("name", "Zed", "Zed")], []),
        ]
    )
    result = plan([(100, text, extraction)])
    refs = [p.ref for p in result.entities]
    assert refs.index("0:p") < refs.index("0:o") and refs.index("0:c") < refs.index("0:o")
    assert "0:x" not in refs  # its only value cites nothing in the text
    person = next(p for p in result.entities if p.ref == "0:p")
    assert person.props == {"name": ["Ann Lee"]}
    assert person.citations["name"]["Ann Lee"].model_dump() == {
        "quote": "Ann Lee owns",
        "start": 100,
        "end": 112,
    }
    family = next(p for p in result.entities if p.ref == "0:f")
    assert family.links == {"person": ["0:p"], "relative": []}  # "b" was never defined
    assert any("birthDate: quote not found" in d for d in result.dropped)
    assert any("link to b unresolved" in d for d in result.dropped)


def test_plan_drops_unoffered_schemata_misplaced_links_and_breaks_cycles() -> None:
    text = "A and B know each other."
    extraction = Extraction(
        entities=[
            _ent("w", "Weapon", [("name", "A", "A")], []),
            _ent("p", "Person", [("name", "A", "A"), ("owner", "B", "B")], [("employer", "q", "A and B")]),
            _ent("a1", "Associate", [], [("person", "a2", "A and B")]),
            _ent("a2", "Associate", [], [("person", "a1", "A and B")]),
        ]
    )
    result = plan([(0, text, extraction)])
    assert [p.ref for p in result.entities][:1] == ["0:p"]
    assert any("schema 'Weapon' is not offered" in d for d in result.dropped)
    assert any("p.employer: not a link of Person" in d for d in result.dropped)
    # The two associates only point at each other: the cycle is cut, then each is empty and dropped.
    assert {p.ref for p in result.entities} == {"0:p"}


def test_ai002_a_value_must_be_stated_by_its_quote() -> None:
    assert supports("name", "Jana  KOVACS", "Northwind's director, Jana Kovacs")
    assert not supports("email", "jana@evil.example", "Contact the harbour office for details.")
    assert supports("phone", "+44 20 7946 0123", "call 020 7946 0123 after six")
    assert not supports("phone", "+44 20 7946 0123", "call the office after six")
    assert supports("birthDate", "1980-04-02", "born on 2 April 1980")
    assert not supports("birthDate", "1979-04-02", "born on 2 April 1980")
    assert supports("country", "mt", "registered in Malta")  # normalised: not matched

    text = "Contact the harbour office for details."
    made_up = _ent("p", "Person", [("email", "jana@evil.example", text)], [])
    result = plan([(0, text, Extraction(entities=[made_up]))])
    assert result.entities == []
    assert "p.email: 'jana@evil.example' is not in its quote" in result.dropped


# ---- the adapter ----


@pytest.fixture
def page_ctx(tmp_path: Path) -> tuple[FakeContext, str]:
    llm = FakeLlm(replies=[REPLY], model="claude-test")
    ctx = FakeContext(ADAPTER, scratch=tmp_path / "scratch", llm=llm)
    item = ctx.add_evidence(
        PAGE, mime="text/html", origin="capture", source_url="https://harbour.example/post"
    )
    return ctx, item.ref.sha256


async def test_ai001_ai002_entities_with_citations_from_a_captured_page(
    page_ctx: tuple[FakeContext, str],
) -> None:
    ctx, sha = page_ctx
    summary = await ADAPTER.run(ctx, ExtractInput(evidence_sha256=sha))
    text = searchable_text("text/html", PAGE.read_bytes())
    assert text is not None

    llm = ctx._llm  # pyright: ignore[reportPrivateUsage]
    assert llm is not None and len(llm.calls) == 1
    call = llm.calls[0]
    assert call["prompt"] == "extract_entities" and call["text"] == text
    assert call["source"] == "the visible text of a captured web page from https://harbour.example/post"

    schemata = [e["schema"] for e in ctx.emits]
    assert sorted(schemata) == sorted(
        ["Vessel", "Company", "Ownership", "Person", "Directorship", "UserAccount", "HdDomain"]
    )
    # Links point back: the entities they name were emitted first.
    assert schemata.index("Ownership") > max(schemata.index("Vessel"), schemata.index("Company"))
    assert schemata.index("UserAccount") > schemata.index("Person")
    for emit in ctx.emits:
        assert emit["evidence"].sha256 == sha
        assert emit["ai"] == {
            "provider": "anthropic",
            "model": "claude-test",
            "prompt": "extract_entities.v1",
        }
        assert set(emit["props"]) <= set(emit["citations"])  # every stated property is cited
        for by_value in emit["citations"].values():
            for cite in by_value.values():
                assert text[cite.start : cite.end] == cite.quote  # AI-002: the passage, at its offsets

    by_schema = {e["schema"]: e for e in ctx.emits}
    vessel, company, person = (ctx.entities[by_schema[s]["id"]] for s in ("Vessel", "Company", "Person"))
    ownership = ctx.entities[by_schema["Ownership"]["id"]]
    assert ownership.props == {"owner": [company.id], "asset": [vessel.id]}
    assert company.props["jurisdiction"] == ["mt"]  # cleaned by FtM, cited by the raw value
    assert (
        by_schema["Company"]["citations"]["jurisdiction"]["Malta"].quote == "a company\nregistered in Malta"
    )
    # The made-up birth date and the "phone" that is a country are left out; the person stays.
    assert person.props == {"name": ["Jana Kovacs"], "email": ["jana.kovacs@northwind-shipping.example"]}
    account = ctx.entities[by_schema["UserAccount"]["id"]]
    assert account.props["owner"] == [person.id]

    (result,) = ctx.results
    assert isinstance(result, ExtractionResult)
    assert (result.model, result.prompt, result.chunks, result.truncated) == (
        "claude-test",
        "extract_entities.v1",
        1,
        False,
    )
    assert len(result.entities) == 7
    assert {e.entity_schema: e.caption_hint for e in result.entities}["Vessel"] == "Morning Star"
    dropped = "\n".join(result.dropped)
    for why in (
        "birthDate: quote not found",
        "e4.phone: '+356 2122 3344' is not in its quote",  # a real sentence, but not this value
        "Person.email: not a valid email",
        "link to e9",
        "'Weapon'",
    ):
        assert why in dropped
    assert summary.message == "7 entities proposed for review"


async def test_long_text_is_read_in_chunks_with_offsets(tmp_path: Path) -> None:
    text = "Intro.\n\n" + "filler words here " * 200 + "\n\nMaria Silva runs the shop."
    path = tmp_path / "note.txt"
    path.write_text(text)
    maria = '{"prop": "name", "value": "Maria Silva", "quote": "Maria Silva runs"}'
    reply = f'{{"entities": [{{"ref": "e1", "type": "Person", "properties": [{maria}], "links": []}}]}}'
    empty = '{"entities": []}'
    llm = FakeLlm(replies=[empty, reply])
    ctx = FakeContext(ADAPTER, llm=llm, config={**ADAPTER.meta.config, "chunk_chars": 3000})
    item = ctx.add_evidence(path, mime="text/plain")
    await ADAPTER.run(ctx, ExtractInput(evidence_sha256=item.ref.sha256))
    assert len(llm.calls) == 2
    cite = ctx.emits[0]["citations"]["name"]["Maria Silva"]
    stored = searchable_text("text/plain", text.encode())  # evidence.item.text_content
    assert stored is not None and stored[cite.start : cite.end] == "Maria Silva runs" and cite.start > 3000


async def test_evidence_without_text_is_refused(tmp_path: Path) -> None:
    ctx = FakeContext(ADAPTER, llm=FakeLlm())
    png = tmp_path / "x.png"
    png.write_bytes(b"\x89PNG\r\n\x1a\n" + b"\x00" * 20)
    item = ctx.add_evidence(png, mime="image/png")
    with pytest.raises(InvalidInput, match="no text"):
        await ADAPTER.run(ctx, ExtractInput(evidence_sha256=item.ref.sha256))
    with pytest.raises(InvalidInput, match="no evidence"):
        await ADAPTER.run(ctx, ExtractInput(evidence_sha256="0" * 64))


async def test_a_link_to_an_entity_that_failed_to_emit_is_left_out(tmp_path: Path) -> None:
    text = "Ann Lee runs the site at northwind shipping online."
    path = tmp_path / "t.txt"
    path.write_text(text)
    reply = {
        "entities": [
            # FtM keeps the name, but it isn't a domain, so the store can't key it: the emit fails.
            {"ref": "d", "type": "HdDomain", "links": [],
             "properties": [{"prop": "name", "value": "northwind shipping", "quote": "northwind shipping"}]},
            {"ref": "p", "type": "Person", "links": [],
             "properties": [{"prop": "name", "value": "Ann Lee", "quote": "Ann Lee runs"}]},
            {"ref": "l", "type": "UnknownLink", "properties": [],
             "links": [{"prop": "subject", "ref": "p", "quote": "Ann Lee runs the site"},
                       {"prop": "object", "ref": "d", "quote": "the site at northwind shipping"}]},
        ]
    }  # fmt: skip
    ctx = FakeContext(ADAPTER, llm=FakeLlm(replies=[json.dumps(reply)]))
    item = ctx.add_evidence(path, mime="text/plain")
    summary = await ADAPTER.run(ctx, ExtractInput(evidence_sha256=item.ref.sha256))
    (result,) = ctx.results
    assert isinstance(result, ExtractionResult)
    assert [e.entity_schema for e in result.entities] == ["Person", "UnknownLink"]
    link = next(e for e in ctx.emits if e["schema"] == "UnknownLink")
    assert set(link["props"]) == {"subject"}
    assert any("d: emit_entity(HdDomain)" in d for d in result.dropped)
    assert "l.object: link to d, which was not proposed" in result.dropped
    assert summary.message == "2 entities proposed for review"
