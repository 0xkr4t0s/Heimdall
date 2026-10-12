"""ai_extract (M2.7, AI-001, AI-002): people, organisations, accounts, domains and the links between
them in the text of an evidence item, as proposals the operator accepts, edits or rejects.

The text is the item's own (`evidence.text.searchable_text`, the same text global search indexes):
OCR output, transcripts, a captured page's visible text, an uploaded or note text. It goes to the
case's LLM (`ctx.llm`, which applies the case's `llm_policy`) in chunks, with the versioned prompt
`extract_entities`. Every value must quote the passage it comes from; a value whose quote isn't in
the text is dropped, and each kept one is stored with its passage's offsets in the text and the
model and prompt version (AI-002). The statements are `ai` proposals: nothing reaches the graph
until the operator accepts it.
"""

from __future__ import annotations

import asyncio
from typing import Any

from pydantic import BaseModel, Field

from heimdall.adapters.ai_extract.parse import Extraction, chunks, plan
from heimdall.adapters.base import Adapter, Citation, RunContext, RunSummary, load_meta
from heimdall.core.errors import InvalidInput, ParseError
from heimdall.evidence.text import searchable_text

_SOURCES = {
    "text/html": "the visible text of a captured web page",
    "application/xhtml+xml": "the visible text of a captured web page",
    "text/vtt": "a transcript of speech in a video or audio file",
}


class ExtractInput(BaseModel):
    evidence_sha256: str = Field(
        pattern=r"^[0-9a-f]{64}$",
        title="Text",
        description="A text item of this case: OCR text, a transcript, a page capture or a note",
    )


class ExtractedItem(BaseModel):
    entity_id: str
    entity_schema: str
    caption_hint: str  # the first name-like value, for the job view; the proposal shows the rest
    values: int


class ExtractionResult(BaseModel):
    evidence_sha256: str
    model: str | None
    prompt: str | None
    chunks: int
    chars: int  # of the text that was read
    truncated: bool  # the text was longer than chunk_chars * max_chunks
    entities: list[ExtractedItem]
    dropped: list[str]  # values and entities left out, and why


_NAME_PROPS = ("name", "username", "ipAddress", "full", "title")


class AiExtract(Adapter):
    meta = load_meta(__file__)
    Input = ExtractInput
    Result = ExtractionResult

    async def run(self, ctx: RunContext, inp: ExtractInput) -> RunSummary:
        cfg = ctx.config
        size, limit = int(cfg["chunk_chars"]), int(cfg["max_chunks"])
        version = int(cfg.get("prompt_version") or 0) or None
        item = await ctx.read_evidence(inp.evidence_sha256)
        if item is None:
            raise InvalidInput(f"no evidence {inp.evidence_sha256[:12]}… in this case")
        data = await asyncio.to_thread(item.path.read_bytes)
        text = searchable_text(item.ref.mime, data)
        if not text:
            raise InvalidInput(f"evidence {inp.evidence_sha256[:12]}… ({item.ref.mime}) has no text to read")

        hosted = await ctx.llm.hosted()  # fails here when the case's policy allows no model
        pieces = chunks(text, size, limit)
        read = sum(len(p) for _, p in pieces)
        source = _describe(item.ref.mime, item.origin, item.source_url, item.original_name)
        ctx.log.info("extract.start", chunks=len(pieces), chars=read, hosted=hosted)

        extractions: list[tuple[int, str, Extraction]] = []
        provenance: dict[str, str] | None = None
        for i, (offset, piece) in enumerate(pieces):
            if ctx.cancelled.is_set():
                return RunSummary(message="cancelled")
            await ctx.progress(5 + 80 * i / len(pieces), f"Reading part {i + 1} of {len(pieces)}")
            reply = await ctx.llm.structured(
                "extract_entities", Extraction, version=version, source=source, text=piece
            )
            provenance = provenance or reply.provenance
            extractions.append((offset, piece, reply.data))

        planned = plan(extractions)
        dropped = list(planned.dropped)
        ids: dict[str, str] = {}
        items: list[ExtractedItem] = []
        await ctx.progress(90, "Saving proposals")
        for p in planned.entities:
            props: dict[str, Any] = {k: v for k, v in p.props.items() if v}
            citations: dict[str, dict[str, Citation]] = {k: dict(v) for k, v in p.citations.items()}
            label = p.ref.split(":", 1)[1]
            for prop, targets in p.links.items():
                # A target whose own emit failed has no ID: its links go too.
                kept = [t for t in targets if t in ids]
                dropped.extend(
                    f"{label}.{prop}: link to {t.split(':', 1)[1]}, which was not proposed"
                    for t in targets
                    if t not in ids
                )
                if kept:
                    props[prop] = [ids[t] for t in kept]
                    citations[prop] = {ids[t]: p.link_citations[prop][t] for t in kept}
            if not props:
                dropped.append(f"{label}: nothing left to state")
                continue
            skipped = len(dropped)
            try:
                entity_id = await ctx.emit_entity(
                    p.schema,
                    props,
                    evidence=item.ref,
                    ai=provenance,
                    citations=citations,
                    on_invalid=lambda msg, label=label: dropped.append(f"{label}: {msg}"),
                )
            except ParseError as exc:
                dropped.append(f"{label}: {exc.message}")
                continue
            ids[p.ref] = entity_id
            hint = next((p.props[k][0] for k in _NAME_PROPS if p.props.get(k)), p.schema)
            # on_invalid also reports values the graph already holds, which aren't proposed again.
            values = sum(len(v) for v in props.values()) - (len(dropped) - skipped)
            items.append(
                ExtractedItem(entity_id=entity_id, entity_schema=p.schema, caption_hint=hint, values=values)
            )
        if dropped:
            ctx.log.warning("extract.dropped", count=len(dropped), first=dropped[:5])
        await ctx.result(
            ExtractionResult(
                evidence_sha256=item.ref.sha256,
                model=provenance["model"] if provenance else None,
                prompt=provenance["prompt"] if provenance else None,
                chunks=len(pieces),
                chars=read,
                truncated=read < len(text),
                entities=items,
                dropped=dropped,
            )
        )
        n = len(items)
        return RunSummary(message=f"{n} {'entity' if n == 1 else 'entities'} proposed for review", results=1)


def _describe(mime: str, origin: str, source_url: str | None, original_name: str | None) -> str:
    what = _SOURCES.get(mime) or (
        "text read from an image (OCR)" if origin == "derived" else "a text document"
    )
    where = f" from {source_url}" if source_url else (f" named {original_name}" if original_name else "")
    return what + where
