"""The AI eval (08 §6, AI-007): the corpus is consistent, scoring counts what it should, the gate
blocks what it should, and `heimdall ai-eval` stores and compares a baseline. No model is called:
answers come from `FakeProvider`, built from the corpus's own expectations or written by hand.
"""

from __future__ import annotations

import json
import shutil
from collections.abc import Sequence
from pathlib import Path

import pytest
from typer.testing import CliRunner

from heimdall.adapters.ai_extract.parse import (
    ExtractedEntity,
    ExtractedLink,
    ExtractedValue,
    Extraction,
    locate,
)
from heimdall.ai import prompts
from heimdall.ai.policy import Providers
from heimdall.ai.testing import FakeProvider
from heimdall.ai_eval import corpus
from heimdall.ai_eval.corpus import RELATION_ENDS, CorpusError, Document, ExpectedDoc
from heimdall.ai_eval.run import RunConfig, evaluate, read_baseline, write_baseline
from heimdall.ai_eval.score import MAX_DROP, Totals, gate, score_doc, totals
from heimdall.core.errors import ParseError, RateLimited

NO_WAIT = RunConfig(interval_s=0)
IDENT = {"UserAccount": "username", "HdIpAddress": "ipAddress", "Address": "full"}


def oracle(doc: Document) -> Extraction:
    """A perfect answer: every required entity under its first name, quoting it, and every
    required relation."""

    def quote(name: str) -> str:
        span = locate(doc.text, name)
        assert span, name
        return doc.text[span[0] : span[1]]

    ents: dict[str, ExtractedEntity] = {}
    for e in doc.expected.entities:
        if e.optional:
            continue
        schema = e.schemata[0]
        prop = IDENT.get(schema, "name")
        ents[e.id] = ExtractedEntity(
            ref=e.id,
            type=schema,
            properties=[ExtractedValue(prop=prop, value=e.names[0], quote=quote(e.names[0]))],
            links=[],
        )
    out = list(ents.values())
    for i, r in enumerate(doc.expected.relations):
        if r.optional:
            continue
        schema = r.schemata[0]
        q = quote(next(e.names[0] for e in doc.expected.entities if e.id == r.from_))
        if r.prop:
            ents[r.from_].links.append(ExtractedLink(prop=r.prop, ref=r.to, quote=q))
        else:
            a, b = RELATION_ENDS[schema]
            out.append(
                ExtractedEntity(
                    ref=f"r{i}",
                    type=schema,
                    properties=[],
                    links=[
                        ExtractedLink(prop=a, ref=r.from_, quote=q),
                        ExtractedLink(prop=b, ref=r.to, quote=q),
                    ],
                )
            )
    return Extraction(entities=out)


@pytest.fixture(scope="module")
def docs() -> list[Document]:
    return corpus.load()


# ---- the corpus ----


def test_ai007_corpus_covers_the_kinds_of_text_08_names(docs: list[Document]) -> None:
    names = [d.name for d in docs]
    assert len(docs) >= 30
    for kind in ("news", "profile", "registry", "transcript", "ocr", "generic"):
        assert any(f"_{kind}_" in n for n in names), kind
    assert {Path(n).suffix for n in names} == {".txt", ".html", ".vtt"}
    schemata = {e.schemata[0] for d in docs for e in d.expected.entities if not e.optional}
    assert schemata >= {
        "Person",
        "Company",
        "Organization",
        "PublicBody",
        "UserAccount",
        "HdDomain",
        "HdIpAddress",
        "Vessel",
    }
    relations = {r.schemata[0] for d in docs for r in d.expected.relations if not r.optional}
    assert relations >= {
        "Employment",
        "Ownership",
        "Directorship",
        "Membership",
        "Family",
        "UserAccount",
        "Vessel",
    }


def test_ai007_corpus_check_rejects_bad_expectations(tmp_path: Path) -> None:
    (tmp_path / "a.txt").write_text("Jane Roe works at Acme Widgets.")

    def write(line: dict[str, object]) -> None:
        (tmp_path / "expected.jsonl").write_text(json.dumps(line) + "\n")

    base = {"doc": "a.txt"}
    write({**base, "entities": [{"id": "p1", "schema": "Person", "names": ["John Doe"]}]})
    with pytest.raises(CorpusError, match="not in the text"):
        corpus.load(tmp_path)
    write({**base, "entities": [{"id": "p1", "schema": "Employment", "names": ["Jane Roe"]}]})
    with pytest.raises(CorpusError, match="isn't an entity type"):
        corpus.load(tmp_path)
    write(
        {
            **base,
            "entities": [{"id": "p1", "schema": "Person", "names": ["Jane Roe"]}],
            "relations": [{"schema": "Employment", "from": "p1", "to": "c9"}],
        }
    )
    with pytest.raises(CorpusError, match="undefined id c9"):
        corpus.load(tmp_path)
    write(
        {
            **base,
            "entities": [
                {"id": "p1", "schema": "Person", "names": ["Jane Roe"]},
                {"id": "c1", "schema": "Company", "names": ["Acme Widgets"], "optional": True},
            ],
            "relations": [{"schema": "Employment", "from": "p1", "to": "c1"}],
        }
    )
    with pytest.raises(CorpusError, match="optional c1"):
        corpus.load(tmp_path)
    write(
        {
            **base,
            "entities": [
                {"id": "p1", "schema": "Person", "names": ["Jane Roe"]},
                {"id": "c1", "schema": "Company", "names": ["Acme Widgets"]},
            ],
            "relations": [{"schema": "Person", "prop": "owner", "from": "p1", "to": "c1"}],
        }
    )
    with pytest.raises(CorpusError, match="no link 'owner'"):
        corpus.load(tmp_path)


async def test_ai007_a_perfect_answer_scores_one_everywhere(docs: list[Document]) -> None:
    provider = FakeProvider(replies=[oracle(d).model_dump_json() for d in docs])
    report = await evaluate(provider, docs, NO_WAIT)
    bad = [(d.doc, d.missed, d.spurious, d.bad_citations) for d in report.docs if d.missed or d.spurious]
    assert bad == []
    assert report.errors == 0
    for name in (
        "entity.precision",
        "entity.recall",
        "relation.precision",
        "relation.recall",
        "citation.validity",
    ):
        assert report.metrics[name] == 1.0, name
    assert report.prompt == "extract_entities.v1"
    assert (report.provider, report.model) == ("anthropic", "fake-model")
    assert gate(report.totals, None) == []
    # The prompt went out as ai_extract sends it: production's source description and the text.
    assert len(provider.prompts) == len(docs)
    assert docs[0].source in provider.prompts[0].user
    assert docs[0].text in provider.prompts[0].user


# ---- scoring ----

TEXT = (
    "Jane Roe is the director of Acme Widgets Ltd. Her brother, John Roe, owns Acme Widgets Ltd. "
    "She posts on Mastodon as @janeroe. The company sits in Leeds."
)
EXPECTED = {
    "doc": "t.txt",
    "entities": [
        {"id": "p1", "schema": "Person", "names": ["Jane Roe"]},
        {"id": "p2", "schema": "Person", "names": ["John Roe"]},
        {"id": "c1", "schema": ["Company", "Organization"], "names": ["Acme Widgets Ltd"]},
        {"id": "a1", "schema": "UserAccount", "names": ["janeroe"]},
        {"id": "ad1", "schema": "Address", "names": ["Leeds"], "optional": True},
    ],
    "relations": [
        {"schema": "Directorship", "from": "p1", "to": "c1"},
        {"schema": "Family", "from": "p1", "to": "p2"},
        {"schema": "Ownership", "from": "p2", "to": "c1"},
        {"schema": "UserAccount", "prop": "owner", "from": "a1", "to": "p1"},
    ],
}


def _doc() -> Document:
    return Document(expected=ExpectedDoc.model_validate(EXPECTED), text=TEXT)


def _ent(
    ref: str, schema: str, props: list[tuple[str, str, str]], links: Sequence[tuple[str, str]] = ()
) -> ExtractedEntity:
    return ExtractedEntity(
        ref=ref,
        type=schema,
        properties=[ExtractedValue(prop=p, value=v, quote=q) for p, v, q in props],
        links=[ExtractedLink(prop=p, ref=r, quote="Jane Roe") for p, r in links],
    )


def test_ai007_scoring_counts_hits_misses_duplicates_and_bad_quotes() -> None:
    answer = Extraction(
        entities=[
            _ent("e1", "Person", [("name", "Jane Roe", "Jane Roe is the director")]),
            # Organization is acceptable for c1; "Ltd." with a dot still matches.
            _ent("e2", "Organization", [("name", "Acme Widgets Ltd.", "Acme Widgets Ltd.")]),
            # A second entity for Jane: a false positive.
            _ent("e3", "Person", [("name", "jane roe", "Jane Roe")]),
            # Not in the text: the adapter drops it, and the citation is invalid.
            _ent("e4", "Person", [("name", "Mary Major", "Mary Major is a director")]),
            # Optional: neither a hit nor a false positive.
            _ent("e5", "Address", [("city", "Leeds", "sits in Leeds")]),
            # The account, with the @ the expected username doesn't have.
            _ent(
                "e6",
                "UserAccount",
                [("username", "@janeroe", "as @janeroe"), ("service", "Mastodon", "on Mastodon")],
                [("owner", "e1")],
            ),
            # The value is not in its (real) quote: invalid, and dropped.
            _ent("e7", "Person", [("name", "John Roe", "Jane Roe is the director")]),
            # Family the other way round still matches; Directorship backwards does not.
            _ent("r1", "Family", [], [("person", "e3"), ("relative", "e1")]),
            _ent("r2", "Directorship", [], [("director", "e2"), ("organization", "e1")]),
        ]
    )
    s = score_doc(_doc(), [(0, TEXT, answer)])
    assert (s.entities["Person"].tp, s.entities["Person"].fp, s.entities["Person"].fn) == (1, 1, 1)
    assert (s.entities["Organization"].tp, s.entities["Organization"].fp) == (1, 0)
    assert "Address" not in s.entities
    assert (s.entities["UserAccount"].tp, s.entities["UserAccount"].fp) == (1, 0)
    assert any("second entity for 'Jane Roe'" in x for x in s.spurious)
    assert "Person 'John Roe'" in s.missed
    # Citations: 9 values and links quoted; Mary Major's quote is nowhere, John Roe's doesn't state him.
    assert (s.citations_valid, s.citations_total) == (11, 13)
    # Relations: the account's owner link hits; Family's other end (p1 via the duplicate) is p1 too,
    # so it's p1-p1 and matches nothing; the backwards Directorship is a false positive.
    rel = s.relations
    assert rel["UserAccount"].tp == 1
    assert rel["Directorship"].fp == 1 and rel["Directorship"].fn == 1
    assert rel["Family"].fp == 1 and rel["Family"].fn == 1
    assert rel["Ownership"].fn == 1


def test_ai007_undirected_relations_match_either_way_round() -> None:
    answer = Extraction(
        entities=[
            _ent("e1", "Person", [("name", "Jane Roe", "Jane Roe")]),
            _ent("e2", "Person", [("name", "John Roe", "John Roe")]),
            _ent("r1", "Family", [], [("person", "e2"), ("relative", "e1")]),
            _ent("r2", "Family", [], [("person", "e1"), ("relative", "e2")]),  # the same relation again
        ]
    )
    s = score_doc(_doc(), [(0, TEXT, answer)])
    assert (s.relations["Family"].tp, s.relations["Family"].fp, s.relations["Family"].fn) == (1, 0, 0)


def test_ai007_recall_is_counted_under_the_expected_schema() -> None:
    """A company proposed as an Organization is Organization's precision hit and Company's recall hit."""
    answer = Extraction(
        entities=[_ent("e1", "Organization", [("name", "Acme Widgets Ltd", "Acme Widgets Ltd")])]
    )
    t = totals([score_doc(_doc(), [(0, TEXT, answer)])])
    assert t.metrics["entity.Organization.precision"] == 1.0
    assert t.metrics["entity.Company.recall"] == 1.0
    assert "entity.Organization.recall" not in t.metrics
    assert "entity.Company.precision" not in t.metrics


def test_ai007_sources_are_what_ai_extract_sends(docs: list[Document]) -> None:
    by_name = {d.name: d.source for d in docs}
    assert by_name["01_news_port_contract.txt"] == "a text document"
    assert by_name["18_ocr_business_card.txt"] == "text read from an image (OCR)"
    assert by_name["16_transcript_podcast.vtt"] == "a transcript of speech in a video or audio file"
    assert by_name["12_page_company_about.html"] == (
        "the visible text of a captured web page from https://harrowgate-precision.example/about"
    )


def test_ai007_a_stored_baseline_is_for_the_latest_prompt() -> None:
    """A prompt bump has to come with a new baseline (08 §6)."""
    stored = read_baseline(corpus.CORPUS_DIR.parent / "baseline.json")
    if stored is None:
        pytest.skip("no baseline stored yet")
    assert stored[1]["prompt"] == prompts.load("extract_entities").id
    assert stored[1]["corpus"] == corpus.fingerprint()


def test_ai007_totals_leave_out_what_nothing_was_measured_on() -> None:
    s = score_doc(_doc(), [(0, TEXT, Extraction(entities=[]))])
    t = totals([s])
    assert t.metrics["entity.recall"] == 0.0
    assert "entity.precision" not in t.metrics  # nothing proposed: undefined, not 0 or 1
    assert "citation.validity" not in t.metrics
    assert t.support["entity.recall"] == 4


# ---- the gate ----


def _totals(**metrics: float) -> Totals:
    return Totals(metrics=dict(metrics), support=dict.fromkeys(metrics, 50))


def test_ai007_gate_thresholds() -> None:
    ok = {"entity.precision": 0.9, "citation.validity": 0.97}
    assert gate(_totals(**ok), None) == []
    assert gate(_totals(**{**ok, "entity.precision": 0.84}), None) == ["entity.precision 0.840 is below 0.85"]
    assert gate(_totals(**{**ok, "citation.validity": 0.9}), None) == [
        "citation.validity 0.900 is below 0.95"
    ]
    assert gate(_totals(**ok), None, errors=2) == ["2 document(s) could not be scored"]
    assert gate(_totals(**{"citation.validity": 0.99}), None) == ["entity.precision: nothing to measure"]


def test_ai007_gate_blocks_a_drop_against_the_baseline() -> None:
    base = _totals(**{"entity.precision": 0.95, "entity.recall": 0.80, "citation.validity": 0.99})
    same = _totals(**{"entity.precision": 0.95, "entity.recall": 0.80 - MAX_DROP, "citation.validity": 0.99})
    assert gate(same, base) == []  # exactly the allowed drop
    worse = _totals(**{"entity.precision": 0.95, "entity.recall": 0.70, "citation.validity": 0.99})
    assert gate(worse, base) == ["entity.recall dropped 0.100 from the baseline (0.800 -> 0.700)"]
    gone = _totals(**{"entity.precision": 0.95, "citation.validity": 0.99})
    assert gate(gone, base) == ["entity.recall: in the baseline (0.800) but not measured now"]


def test_ai007_gate_ignores_per_schema_drops_with_little_behind_them() -> None:
    ok = {"entity.precision": 0.9, "citation.validity": 0.97}
    base = Totals(
        metrics={**ok, "entity.Vessel.recall": 1.0},
        support={**dict.fromkeys(ok, 50), "entity.Vessel.recall": 2},
    )
    now = Totals(
        metrics={**ok, "entity.Vessel.recall": 0.5},
        support={**dict.fromkeys(ok, 50), "entity.Vessel.recall": 2},
    )
    assert gate(now, base) == []
    base.support["entity.Vessel.recall"] = now.support["entity.Vessel.recall"] = 10
    assert gate(now, base) == ["entity.Vessel.recall dropped 0.500 from the baseline (1.000 -> 0.500)"]


# ---- running ----


class FlakyProvider(FakeProvider):
    """Raises the scripted error for a call, or answers where the script has None."""

    def __init__(self, script: list[Exception | None], replies: list[str]) -> None:
        super().__init__(replies=replies)
        self.script = script

    async def structured(self, prompt, schema, *, max_tokens=None):  # type: ignore[no-untyped-def,override]
        error = self.script.pop(0)
        if error is not None:
            raise error
        return await super().structured(prompt, schema, max_tokens=max_tokens)


async def test_ai007_a_failed_document_counts_as_missed_and_fails_the_gate(
    docs: list[Document], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr("heimdall.ai_eval.run.RETRY_WAIT_S", 0)
    two = docs[:2]
    # The first call is rate limited and retried; the second document's answer is not valid output,
    # which isn't retried.
    provider = FlakyProvider(
        [RateLimited("slow down"), None, ParseError("no structured output")],
        [oracle(two[0]).model_dump_json()],
    )
    report = await evaluate(provider, two, NO_WAIT)
    assert report.errors == 1
    assert report.docs[0].error is None
    assert report.docs[0].missed == []
    assert report.docs[1].error == "ParseError: no structured output"
    assert report.docs[1].missed
    assert report.metrics["entity.recall"] < 1.0
    assert "1 document(s) could not be scored" in gate(report.totals, None, errors=report.errors)


def test_ai007_cli_stores_and_compares_a_baseline(
    docs: list[Document], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from heimdall.cli import app

    work = tmp_path / "corpus"
    shutil.copytree(corpus.CORPUS_DIR, work)
    answers = [oracle(d).model_dump_json() for d in docs]
    monkeypatch.setattr(
        "heimdall.ai.policy.build_providers",
        lambda settings: Providers(hosted=FakeProvider(replies=list(answers))),
    )
    runner = CliRunner()
    report = tmp_path / "report.json"

    first = runner.invoke(
        app, ["ai-eval", "--interval", "0", "--corpus", str(work), "--update-baseline", "--out", str(report)]
    )
    assert first.exit_code == 0, first.output
    assert "stored as the baseline" in first.output
    stored = read_baseline(tmp_path / "baseline.json")
    assert stored is not None and stored[0].metrics["entity.precision"] == 1.0
    assert stored[1]["prompt"] == "extract_entities.v1"
    assert len(json.loads(report.read_text())["docs"]) == len(docs)

    # A worse baseline than this run: still passes. A better one than a broken run: fails.
    again = runner.invoke(app, ["ai-eval", "--interval", "0", "--corpus", str(work)])
    assert again.exit_code == 0, again.output
    assert "gate: pass" in again.output

    monkeypatch.setattr(
        "heimdall.ai.policy.build_providers",
        lambda settings: Providers(hosted=FakeProvider(replies=['{"entities": []}'] * len(docs))),
    )
    empty = runner.invoke(app, ["ai-eval", "--interval", "0", "--corpus", str(work)])
    assert empty.exit_code == 1
    assert "FAIL entity.recall dropped" in empty.output

    # Storing that broken run would lower the bar: refused unless asked for.
    refused = runner.invoke(app, ["ai-eval", "--interval", "0", "--corpus", str(work), "--update-baseline"])
    assert refused.exit_code == 1
    assert "not stored as the baseline" in refused.output
    assert read_baseline(tmp_path / "baseline.json") == stored
    forced = runner.invoke(
        app, ["ai-eval", "--interval", "0", "--corpus", str(work), "--update-baseline", "--accept-regression"]
    )
    assert "stored as the baseline" in forced.output
    lowered = read_baseline(tmp_path / "baseline.json")
    assert lowered is not None and lowered[0].metrics["entity.recall"] == 0.0

    # The corpus changed: the old baseline isn't compared, and the run fails until a new one is stored.
    (work / "26_generic_no_entities.txt").write_text("Nothing to see here.\n")
    other = runner.invoke(app, ["ai-eval", "--interval", "0", "--corpus", str(work)])
    assert other.exit_code == 1
    assert "baseline is for a different corpus" in other.output
    assert "dropped" not in other.output

    (tmp_path / "baseline.json").write_text("{not json")
    corrupt = runner.invoke(app, ["ai-eval", "--interval", "0", "--corpus", str(work)])
    assert corrupt.exit_code == 2
    assert "FAIL baseline" in corrupt.output

    unknown = runner.invoke(app, ["ai-eval", "--interval", "0", "--corpus", str(work), "--doc", "nope.txt"])
    assert unknown.exit_code == 2


def test_ai007_baseline_round_trip(tmp_path: Path) -> None:
    from heimdall.ai_eval.run import Report

    r = Report(
        prompt="extract_entities.v1",
        provider="anthropic",
        model="m",
        ran_at="2026-10-12T00:00:00+00:00",
        documents=1,
        metrics={"entity.precision": 0.9},
        support={"entity.precision": 10},
    )
    write_baseline(r, tmp_path / "b.json")
    assert "docs" not in json.loads((tmp_path / "b.json").read_text())
    stored = read_baseline(tmp_path / "b.json")
    assert stored is not None
    assert stored[0] == r.totals
    assert read_baseline(tmp_path / "none.json") is None
