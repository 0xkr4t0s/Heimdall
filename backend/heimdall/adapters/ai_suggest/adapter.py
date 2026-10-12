"""ai_suggest (M2.10, AI-004, AI-002): the next adapter runs worth starting in a case.

The runs on offer are the case's pivots (GRAPH-007) that are enabled and haven't run in the case yet
(`ctx.read_case(pivots=True)`): the model only chooses among them and says why, citing the facts
behind each choice. It can't invent a run: a choice the case file doesn't offer is dropped. Each
suggestion carries the adapter and the job input that starts it, so the operator launches it in one
click (`POST /cases/{id}/jobs` as is). With nothing on offer, the model isn't asked.
"""

from __future__ import annotations

from typing import Any

from pydantic import BaseModel, Field

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.case_kit import (
    MAX_REF,
    Briefing,
    CaseCitation,
    CaseInput,
    briefing,
    cite,
    context,
    room,
    short,
)

# ---- the model's output (structured output, ADR-0010) ----


class DraftSuggestion(BaseModel):
    option: str
    why: str
    facts: list[str]


class SuggestionDraft(BaseModel):
    suggestions: list[DraftSuggestion]


# ---- the result ----


class Suggestion(BaseModel):
    adapter: str
    title: str
    kind: str
    value: str
    input: dict[str, Any] = Field(description="The job input that starts it")
    entity_id: str
    caption: str | None
    noisy: bool
    why: str
    citations: list[CaseCitation]


class PivotSuggestions(BaseModel):
    provider: str | None
    model: str | None
    prompt: str | None
    focus: str
    options: int = Field(description="Runs on offer the model chose from")
    entities: int
    entities_total: int
    notes: int
    notes_total: int
    truncated: bool
    suggestions: list[Suggestion]
    dropped: list[str]


MAX_WHY = 1000
MAX_DROPPED = 50


class AiSuggest(Adapter):
    meta = load_meta(__file__)
    Input = CaseInput
    Result = PivotSuggestions

    async def run(self, ctx: RunContext, inp: CaseInput) -> RunSummary:
        cfg = ctx.config
        version = int(cfg.get("prompt_version") or 0) or None
        limit = int(cfg["max_suggestions"])
        await ctx.progress(5, "Reading the case")
        findings = await ctx.read_case(
            max_entities=int(cfg["max_entities"]),
            max_statements=int(cfg["max_statements"]),
            max_notes=int(cfg["max_notes"]),
            note_chars=int(cfg["note_chars"]),
            pivots=True,
        )
        # Fails here when the case's policy allows no model; a local model may take less (ADR-0026).
        size = room(int(cfg["max_chars"]), await ctx.llm.input_chars(), findings, inp.focus)
        b = briefing(findings, max_chars=size, with_options=True)
        base: dict[str, Any] = {
            "focus": inp.focus.strip(),
            "options": len(b.options),
            "entities": b.entities,
            "entities_total": findings.entities_total,
            "notes": b.notes,
            "notes_total": findings.notes_total,
            "truncated": b.truncated,
        }
        if not b.options:
            await ctx.result(
                PivotSuggestions(provider=None, model=None, prompt=None, suggestions=[], dropped=[], **base)
            )
            return RunSummary(message="Nothing left to suggest: every pivot has run or is off", results=1)
        hosted = await ctx.llm.hosted()
        ctx.log.info("suggest.start", options=len(b.options), entities=b.entities, hosted=hosted)
        await ctx.progress(20, f"Weighing {len(b.options)} possible runs")
        reply = await ctx.llm.structured(
            "suggest_pivots",
            SuggestionDraft,
            version=version,
            briefing=b.text,
            max_suggestions=str(limit),
            **context(findings, inp.focus),
        )
        if ctx.cancelled.is_set():
            return RunSummary(message="cancelled")
        suggestions, dropped = choose(reply.data, b, limit)
        if dropped:
            ctx.log.warning("suggest.dropped", count=len(dropped), first=dropped[:5])
        await ctx.result(
            PivotSuggestions(
                provider=reply.provenance.get("provider"),
                model=reply.provenance.get("model"),
                prompt=reply.provenance.get("prompt"),
                suggestions=suggestions,
                dropped=dropped,
                **base,
            )
        )
        n = len(suggestions)
        return RunSummary(message=f"{n} next {'step' if n == 1 else 'steps'} suggested", results=1)


def choose(draft: SuggestionDraft, b: Briefing, limit: int) -> tuple[list[Suggestion], list[str]]:
    """The model's choices that name a run on offer, best first, each once, at most `limit`."""
    out: list[Suggestion] = []
    dropped: list[str] = []
    taken: set[str] = set()
    captions = {c.entity_id: c.caption for c in b.facts.values() if c.entity_id}
    for s in draft.suggestions:
        ref = s.option.strip().strip("[]").upper()
        option = b.options.get(ref)
        if option is None:
            dropped.append(f"{short(s.option, MAX_REF)}: not a run on offer")
            continue
        if ref in taken:
            continue
        if len(out) >= limit:
            dropped.append(f"{ref}: more than {limit} suggestions")
            continue
        taken.add(ref)
        citations, unknown = cite(b, s.facts)
        if unknown:
            dropped.append(f"{ref}: unknown references {', '.join(unknown)} left out")
        out.append(
            Suggestion(
                adapter=option.adapter,
                title=option.title,
                kind=option.kind,
                value=option.value,
                input=option.input,
                entity_id=option.entity_id,
                caption=captions.get(option.entity_id),
                noisy=option.noisy,
                why=s.why.strip()[:MAX_WHY],
                citations=citations,
            )
        )
    return out, dropped[:MAX_DROPPED]
