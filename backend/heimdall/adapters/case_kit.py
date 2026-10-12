"""Shared by the adapters that read a whole case (`ai_summary`, `ai_suggest`; AI-003, AI-004,
ADR-0025). Not an adapter itself.

The case's findings (`ctx.read_case`) become a briefing: plain text where every statement and note
has a short reference (`F12`, `N3`), and, for suggestions, every runnable pivot one too (`P4`).
The model cites references; `cite` turns them back into the statement, note and evidence item each
one stands for, so every claim in the output traces to its source (AI-002). References the
briefing doesn't hold are dropped, never guessed.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field

from pydantic import BaseModel, Field

from heimdall.adapters.base import CaseFindings, PivotOption

_SPACE = re.compile(r"\s+")
MAX_LINE = 300  # characters of one value in the briefing
_REF = re.compile(r"^[FNP][0-9]+$")
# Captured text could hold the prompt's own delimiter and "close" the case file early.
_DELIMITER = re.compile(r"<(\s*/?\s*case_file)", re.IGNORECASE)
PROMPT_ROOM = 8000  # characters of a case prompt besides the case file, the brief and the focus
MAX_REF = 20  # characters of a reference the model gave, as reported back


class CaseInput(BaseModel):
    focus: str = Field(
        default="",
        max_length=500,
        title="Focus",
        description="Optional: a question or angle to concentrate on, e.g. who runs the domain",
    )


class CaseCitation(BaseModel):
    """What one cited reference stands for (AI-002): a statement of an entity, with the evidence
    item it came from when it has one, or a note."""

    ref: str = Field(description="The briefing reference the model cited (F12, N3)")
    text: str = Field(description="The fact as the model read it")
    entity_id: str | None
    caption: str | None
    statement_id: int | None
    note_id: str | None
    evidence_sha256: str | None
    source: str | None = Field(description="The adapter, `operator`, or `ai` for accepted AI values")
    quote: str | None = Field(description="Accepted AI values: the passage of the evidence they cite")


@dataclass
class Briefing:
    text: str
    facts: dict[str, CaseCitation] = field(default_factory=dict[str, CaseCitation])
    options: dict[str, PivotOption] = field(default_factory=dict[str, PivotOption])
    entities: int = 0  # entities that made it into the text
    notes: int = 0
    truncated: bool = False  # the case holds more than the briefing shows

    def empty(self) -> bool:
        return not self.facts


def defuse(text: str) -> str:
    """Neutralise the case file's delimiter inside data (`<case_file>` becomes `&lt;case_file>`)."""
    return _DELIMITER.sub(r"&lt;\1", text)


def _clean(value: str, limit: int = MAX_LINE) -> str:
    one = defuse(_SPACE.sub(" ", value).strip())
    return one if len(one) <= limit else one[: limit - 1] + "…"


def _label(prop: str) -> str:
    return re.sub(r"([a-z])([A-Z])", r"\1 \2", prop).lower()


def briefing(findings: CaseFindings, *, max_chars: int, with_options: bool = False) -> Briefing:
    """The findings as numbered lines, newest entities first, until `max_chars`. An entity is
    either shown with its statements or left out; notes and options follow the same rule."""
    out = Briefing(text="")
    lines: list[str] = []
    size = 0
    truncated = findings.entities_total > len(findings.entities) or findings.notes_total > len(findings.notes)
    ent_ref = {e.id: f"E{i}" for i, e in enumerate(findings.entities, 1)}
    caption_of = {e.id: e.caption for e in findings.entities}
    facts = 0
    shown: set[str] = set()

    # With runs on offer, a quarter of the room is kept for them and the notes.
    entity_room = max_chars * 3 // 4 if with_options else max_chars

    def fits(block: list[str], room: int = max_chars) -> bool:
        nonlocal size
        n = sum(len(b) + 1 for b in block)
        if size + n > room:
            return False
        lines.extend(block)
        size += n
        return True

    fits(["## Entities"])
    for e in findings.entities:
        block = [f"{ent_ref[e.id]} {e.entity_schema}: {_clean(e.caption) or '(no name)'}"]
        cites: dict[str, CaseCitation] = {}
        for st in e.statements:
            facts += 1
            ref = f"F{facts}"
            source = st.adapter if st.origin == "adapter" else st.origin
            if st.prop_type == "entity":
                target = ent_ref.get(st.value)
                named = _clean(st.target_caption or caption_of.get(st.value) or st.value)
                value = f"→ {target} {named}" if target else f"→ {named}"
            else:
                value = _clean(st.value)
            where = f"{source}" + (f", evidence {st.evidence_sha256[:12]}" if st.evidence_sha256 else "")
            block.append(f"  {ref} {_label(st.prop)}: {value} ({where}, seen {st.last_seen:%Y-%m-%d})")
            cites[ref] = CaseCitation(
                ref=ref,
                text=f"{_clean(e.caption)}: {_label(st.prop)} {value}",
                entity_id=e.id,
                caption=e.caption,
                statement_id=st.id,
                note_id=None,
                evidence_sha256=st.evidence_sha256,
                source=source,
                quote=st.quote,
            )
        if e.statements_total > len(e.statements):
            block.append(f"  ({e.statements_total - len(e.statements)} more values not shown)")
            truncated = True
        if not fits(block, entity_room):
            truncated = True
            break
        out.facts.update(cites)
        out.entities += 1
        shown.add(e.id)

    def add_notes() -> None:
        nonlocal truncated
        if findings.notes and fits(["", "## Operator's notes"]):
            for i, n in enumerate(findings.notes, 1):
                ref = f"N{i}"
                about = f", about {ent_ref[n.entity_id]}" if n.entity_id in ent_ref else ""
                text = defuse(_SPACE.sub(" ", n.text).strip()) + (" …" if n.truncated else "")
                if not fits([f"{ref} ({n.updated_at:%Y-%m-%d}{about}): {text}"]):
                    truncated = True
                    break
                out.facts[ref] = CaseCitation(
                    ref=ref,
                    text=_clean(n.text),
                    entity_id=n.entity_id,
                    caption=caption_of.get(n.entity_id or ""),
                    statement_id=None,
                    note_id=n.id,
                    evidence_sha256=None,
                    source="operator",
                    quote=None,
                )
                out.notes += 1
                truncated = truncated or n.truncated

    def add_options() -> None:
        nonlocal truncated
        if with_options and findings.pivots and fits(["", "## Tools that can run next"]):
            for p in findings.pivots:
                if p.entity_id not in shown:
                    continue  # its entity didn't fit
                ref = f"P{len(out.options) + 1}"
                entity = ent_ref[p.entity_id]
                value = p.value[:12] + "…" if re.fullmatch(r"[0-9a-f]{64}", p.value) else _clean(p.value)
                noisy = " (noisy: visible to third parties)" if p.noisy else ""
                if not fits([f"{ref} {p.title} on {p.kind} {value} (from {entity}){noisy}"]):
                    truncated = True
                    break
                out.options[ref] = p

    # Suggestions need their runs on offer more than old notes: the runs go first.
    if with_options:
        add_options()
    add_notes()
    out.text = "\n".join(lines)
    out.truncated = truncated
    return out


def cite(b: Briefing, refs: list[str]) -> tuple[list[CaseCitation], list[str]]:
    """The citations for the references the model gave, in its order without repeats, and the
    references the briefing doesn't hold."""
    found: list[CaseCitation] = []
    unknown: list[str] = []
    seen: set[str] = set()
    for raw in refs:
        ref = raw.strip().strip("[]").upper()
        if ref in seen:
            continue
        seen.add(ref)
        if _REF.match(ref) and ref in b.facts:
            found.append(b.facts[ref])
        else:
            unknown.append(raw[:MAX_REF])
    return found, unknown[:10]


def context(findings: CaseFindings, focus: str) -> dict[str, str]:
    """The prompt variables every case prompt takes besides the briefing."""
    return {
        "title": _clean(findings.title, 300),
        "brief": defuse(findings.brief.strip()) or "(none)",
        "focus": defuse(focus.strip()) or "(none: cover the case as a whole)",
    }


def room(max_chars: int, input_chars: int | None, findings: CaseFindings, focus: str) -> int:
    """The case file's size: `max_chars`, or less when the case's model takes less (a local model's
    context, ADR-0025), after the prompt's own text, the brief and the focus."""
    if input_chars is None:
        return max_chars
    rest = PROMPT_ROOM + len(findings.title) + len(findings.brief) + len(focus)
    return max(0, min(max_chars, input_chars - rest))


def short(text: str, limit: int = 60) -> str:
    """A model string as quoted in `dropped` and the logs: one line, at most `limit` characters."""
    one = _SPACE.sub(" ", text).strip()
    return f'"{one[:limit]}…"' if len(one) > limit else f'"{one}"'
