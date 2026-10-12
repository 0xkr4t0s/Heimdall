"""ai_summary (M2.10, AI-003, AI-002): a summary of what a case has established so far, on demand.

The case's live graph and notes (`ctx.read_case`: AI proposals and retracted values left out) become
a numbered case file (`case_kit.briefing`). The case's LLM (`ctx.llm`, under its `llm_policy`) reads
it with the versioned prompt `case_summary` and returns sections of points, each citing the facts
and notes behind it. A point whose citations the case file doesn't hold is dropped, so every point
kept traces to its statements and their evidence items (AI-002). The summary is the run's result
(`CaseSummary`); it states nothing in the graph.
"""

from __future__ import annotations

from pydantic import BaseModel, Field

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.case_kit import (
    Briefing,
    CaseCitation,
    CaseInput,
    briefing,
    cite,
    context,
    room,
    short,
)
from heimdall.core.errors import InvalidInput

# ---- the model's output (structured output, ADR-0010) ----


class DraftPoint(BaseModel):
    text: str
    facts: list[str]


class DraftSection(BaseModel):
    title: str
    points: list[DraftPoint]


class SummaryDraft(BaseModel):
    sections: list[DraftSection]
    open_questions: list[DraftPoint]


# ---- the result ----


class SummaryPoint(BaseModel):
    text: str
    citations: list[CaseCitation]


class SummarySection(BaseModel):
    title: str
    points: list[SummaryPoint]


class CaseSummary(BaseModel):
    provider: str | None
    model: str | None
    prompt: str | None
    focus: str
    entities: int = Field(description="Entities the model read")
    entities_total: int
    notes: int = Field(description="Notes the model read")
    notes_total: int
    truncated: bool = Field(description="The case holds more than the model read")
    sections: list[SummarySection]
    open_questions: list[SummaryPoint]
    dropped: list[str] = Field(description="Points and citations left out, and why")


MAX_TEXT = 2000
MAX_DROPPED = 50


class AiSummary(Adapter):
    meta = load_meta(__file__)
    Input = CaseInput
    Result = CaseSummary

    async def run(self, ctx: RunContext, inp: CaseInput) -> RunSummary:
        cfg = ctx.config
        version = int(cfg.get("prompt_version") or 0) or None
        await ctx.progress(5, "Reading the case")
        findings = await ctx.read_case(
            max_entities=int(cfg["max_entities"]),
            max_statements=int(cfg["max_statements"]),
            max_notes=int(cfg["max_notes"]),
            note_chars=int(cfg["note_chars"]),
        )
        # Fails here when the case's policy allows no model; a local model may take less (ADR-0025).
        size = room(int(cfg["max_chars"]), await ctx.llm.input_chars(), findings, inp.focus)
        b = briefing(findings, max_chars=size)
        if b.empty():
            raise InvalidInput("the case has nothing in its graph or notes to summarise yet")
        hosted = await ctx.llm.hosted()
        ctx.log.info("summary.start", entities=b.entities, notes=b.notes, chars=len(b.text), hosted=hosted)
        await ctx.progress(20, f"Summarising {b.entities} entities and {b.notes} notes")
        reply = await ctx.llm.structured(
            "case_summary",
            SummaryDraft,
            version=version,
            briefing=b.text,
            **context(findings, inp.focus),
        )
        if ctx.cancelled.is_set():
            return RunSummary(message="cancelled")
        summary = build(
            reply.data, b, reply.provenance, findings.entities_total, findings.notes_total, inp.focus
        )
        if summary.dropped:
            ctx.log.warning("summary.dropped", count=len(summary.dropped), first=summary.dropped[:5])
        await ctx.result(summary)
        n = sum(len(s.points) for s in summary.sections)
        return RunSummary(message=f"Summary with {n} cited {'point' if n == 1 else 'points'}", results=1)


def build(
    draft: SummaryDraft,
    b: Briefing,
    provenance: dict[str, str],
    entities_total: int,
    notes_total: int,
    focus: str,
) -> CaseSummary:
    """Keep each point that cites at least one fact the case file holds (AI-002)."""
    dropped: list[str] = []

    def keep(point: DraftPoint, *, need_citation: bool) -> SummaryPoint | None:
        text = point.text.strip()[:MAX_TEXT]
        if not text:
            return None
        citations, unknown = cite(b, point.facts)
        if unknown:
            dropped.append(f"{short(text)}: unknown references {', '.join(unknown)} left out")
        if not citations and (need_citation or unknown):
            # Only made-up references: a sign the point is made up too, question or not.
            dropped.append(f"{short(text)}: no fact of the case backs it")
            return None
        return SummaryPoint(text=text, citations=citations)

    sections: list[SummarySection] = []
    for sec in draft.sections:
        points = [p for p in (keep(pt, need_citation=True) for pt in sec.points) if p]
        if points:
            sections.append(SummarySection(title=sec.title.strip()[:200] or "Findings", points=points))
    # An open question may point at a gap no fact covers, so it may cite nothing (but nothing made up).
    questions = [p for p in (keep(q, need_citation=False) for q in draft.open_questions) if p]
    return CaseSummary(
        provider=provenance.get("provider"),
        model=provenance.get("model"),
        prompt=provenance.get("prompt"),
        focus=focus.strip(),
        entities=b.entities,
        entities_total=entities_total,
        notes=b.notes,
        notes_total=notes_total,
        truncated=b.truncated,
        sections=sections,
        open_questions=questions,
        dropped=dropped[:MAX_DROPPED],
    )
