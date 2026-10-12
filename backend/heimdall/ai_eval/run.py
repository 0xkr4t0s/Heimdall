"""Asking a provider about every corpus document, the way `ai_extract` does, and the report.

Each document is split with `ai_extract`'s chunk settings and sent with the same prompt, source
description and output schema, so the eval measures what the adapter would propose. Calls are paced
by `ai_extract`'s rate limit. A document whose call fails after one retry is scored as all missed and
fails the gate, so a flaky run can't pass and can't become the baseline.
"""

from __future__ import annotations

import asyncio
import json
from collections.abc import Callable
from dataclasses import asdict, dataclass, field
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

from heimdall.adapters.ai_extract import ADAPTER
from heimdall.adapters.ai_extract.parse import Extraction, chunks
from heimdall.ai import prompts
from heimdall.ai.providers.base import LlmProvider
from heimdall.ai.types import Structured
from heimdall.ai_eval.corpus import Document
from heimdall.ai_eval.score import DocScore, Totals, failed_doc, score_doc, totals
from heimdall.core.errors import AdapterError, RateLimited, SourceUnavailable, Timeout

PROMPT = "extract_entities"
RETRY_ON = (RateLimited, SourceUnavailable, Timeout)
RETRY_WAIT_S = 10.0


@dataclass(frozen=True)
class RunConfig:
    prompt_version: int | None = None  # None: the latest extract_entities.vN.md
    chunk_chars: int = int(ADAPTER.meta.config["chunk_chars"])
    max_chunks: int = int(ADAPTER.meta.config["max_chunks"])
    interval_s: float = ADAPTER.meta.rate_limit.per_seconds / ADAPTER.meta.rate_limit.rate


@dataclass
class Report:
    prompt: str
    provider: str | None
    model: str | None
    ran_at: str
    documents: int
    metrics: dict[str, float]
    support: dict[str, int]
    corpus: str | None = None  # `corpus.fingerprint` of what was run
    docs: list[DocScore] = field(default_factory=list[DocScore])

    @property
    def errors(self) -> int:
        return sum(1 for d in self.docs if d.error)

    @property
    def totals(self) -> Totals:
        return Totals(metrics=self.metrics, support=self.support)

    def to_json(self) -> str:
        return json.dumps(asdict(self), indent=2, ensure_ascii=False) + "\n"


def read_baseline(path: Path) -> tuple[Totals, dict[str, Any]] | None:
    """The stored baseline's metrics, and what it was measured with; None when there is none yet.
    A file that isn't a baseline raises ValueError."""
    if not path.is_file():
        return None
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        totals = Totals(metrics=dict(data["metrics"]), support=dict(data["support"]))
    except (KeyError, TypeError, ValueError) as exc:
        raise ValueError(f"{path} is not a baseline: {exc}") from exc
    about = {k: data.get(k) for k in ("prompt", "provider", "model", "ran_at", "documents", "corpus")}
    return totals, about


def write_baseline(report: Report, path: Path) -> None:
    """Only the totals and what produced them; the per-document detail stays in the run's report."""
    data = asdict(report)
    data.pop("docs")
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="utf-8")


async def evaluate(
    provider: LlmProvider,
    docs: list[Document],
    config: RunConfig | None = None,
    *,
    progress: Callable[[str], None] | None = None,
) -> Report:
    config = config or RunConfig()
    prompt = prompts.load(PROMPT, config.prompt_version)
    provenance: dict[str, str] = {}
    scores: list[DocScore] = []
    calls = 0

    async def ask(rendered: prompts.RenderedPrompt) -> Structured[Extraction]:
        nonlocal calls
        for attempt in (1, 2):
            if calls:
                await asyncio.sleep(config.interval_s if attempt == 1 else RETRY_WAIT_S)
            calls += 1
            try:
                return await provider.structured(rendered, Extraction)
            except RETRY_ON:
                if attempt == 2:
                    raise
        raise AssertionError("unreachable")

    for n, doc in enumerate(docs, start=1):
        extractions: list[tuple[int, str, Extraction]] = []
        try:
            for offset, piece in chunks(doc.text, config.chunk_chars, config.max_chunks):
                out = await ask(prompts.render(prompt, source=doc.source, text=piece))
                provenance = out.provenance.as_dict()
                extractions.append((offset, piece, out.data))
            score = score_doc(doc, extractions)
        except AdapterError as exc:
            score = failed_doc(doc, f"{exc.error_class}: {exc.message}")
        scores.append(score)
        if progress:
            progress(f"[{n}/{len(docs)}] {doc.name}" + (f": {score.error}" if score.error else ""))
    t = totals(scores)
    return Report(
        prompt=prompt.id,
        provider=provenance.get("provider"),
        model=provenance.get("model"),
        ran_at=datetime.now(UTC).isoformat(timespec="seconds"),
        documents=len(docs),
        metrics=t.metrics,
        support=t.support,
        docs=scores,
    )
