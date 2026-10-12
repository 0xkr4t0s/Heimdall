"""ai_suggest tests (08 §3 AI; AI-004, AI-002): the model only chooses among the runs on offer, and
each suggestion carries the job input that starts it.

Fixtures (made 2026-10-12, fictional):
- 2026-10-12_harbour_case.findings.json: the harbour case of ai_summary's fixtures, with two runs
  on offer (a capture of the company's website, a reverse image search on a vessel photo).
- 2026-10-12_harbour_case.reply.json: an answer in the shape of suggest_pivots.v1's output, written
  by hand: two good choices, one of them twice and one in brackets and lower case, a run that isn't
  on offer, and a reference that doesn't exist.
"""

from __future__ import annotations

from pathlib import Path

from heimdall.adapters.ai_suggest import ADAPTER
from heimdall.adapters.ai_suggest.adapter import PivotSuggestions
from heimdall.adapters.base import CaseFindings
from heimdall.adapters.case_kit import CaseInput, briefing
from heimdall.adapters.testing import FakeContext, FakeLlm

FIXTURES = Path(__file__).parent / "fixtures"
FINDINGS = CaseFindings.model_validate_json((FIXTURES / "2026-10-12_harbour_case.findings.json").read_text())
REPLY = (FIXTURES / "2026-10-12_harbour_case.reply.json").read_text()


def test_case_file_lists_the_runs_on_offer() -> None:
    b = briefing(FINDINGS, max_chars=60_000, with_options=True)
    assert "P1 Page capture on Url https://northwind-shipping.example/ (from E2)" in b.text
    assert "P2 Reverse image search (Yandex) on Image bbbbbbbbbbbb… (from E1)" in b.text
    assert set(b.options) == {"P1", "P2"}
    # A run whose entity didn't fit isn't offered.
    small = briefing(FINDINGS, max_chars=260, with_options=True)
    assert small.entities == 1 and [o.adapter for o in small.options.values()] == ["revimg_yandex"]


async def test_suggestions_name_runs_on_offer_with_their_input() -> None:
    llm = FakeLlm(replies=[REPLY], model="claude-test")
    ctx = FakeContext(ADAPTER, llm=llm, findings=FINDINGS)
    summary = await ADAPTER.run(ctx, CaseInput())
    assert ctx.case_reads[0]["pivots"] is True
    call = llm.calls[0]
    assert call["prompt"] == "suggest_pivots" and call["max_suggestions"] == "8"
    (result,) = ctx.results
    assert isinstance(result, PivotSuggestions)
    assert (result.model, result.prompt, result.options) == ("claude-test", "suggest_pivots.v1", 2)
    first, second = result.suggestions
    assert (first.adapter, first.input, first.entity_id, first.caption) == (
        "capture_page",
        {"url": "https://northwind-shipping.example/"},
        "hd-company",
        "Northwind Shipping Ltd",
    )
    assert [c.ref for c in first.citations] == ["F5", "N1"]
    assert (second.adapter, second.input) == ("revimg_yandex", {"image_sha256": "b" * 64})
    assert [c.ref for c in second.citations] == ["F1"]
    assert '"P7": not a run on offer' in result.dropped
    assert "P2: unknown references F42 left out" in result.dropped
    assert summary.message == "2 next steps suggested"


async def test_at_most_max_suggestions() -> None:
    ctx = FakeContext(
        ADAPTER,
        llm=FakeLlm(replies=[REPLY]),
        findings=FINDINGS,
        config={**ADAPTER.meta.config, "max_suggestions": 1},
    )
    await ADAPTER.run(ctx, CaseInput())
    (result,) = ctx.results
    assert isinstance(result, PivotSuggestions)
    assert [s.adapter for s in result.suggestions] == ["capture_page"]
    assert "P2: more than 1 suggestions" in result.dropped


async def test_nothing_on_offer_asks_no_model() -> None:
    llm = FakeLlm()
    ctx = FakeContext(ADAPTER, llm=llm, findings=FINDINGS.model_copy(update={"pivots": []}))
    summary = await ADAPTER.run(ctx, CaseInput())
    (result,) = ctx.results
    assert isinstance(result, PivotSuggestions)
    assert llm.calls == [] and result.suggestions == [] and result.model is None
    assert summary.message.startswith("Nothing left to suggest")
