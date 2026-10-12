"""The eval against the configured hosted model (08 §6, AI-007). Live: never in CI; needs
HEIMDALL_AI__ANTHROPIC_API_KEY. `heimdall ai-eval` gives the same run with a readable report."""

from __future__ import annotations

import pytest

from heimdall.ai.policy import build_providers
from heimdall.ai_eval import corpus
from heimdall.ai_eval.run import evaluate, read_baseline
from heimdall.ai_eval.score import gate
from heimdall.core.config import get_settings


@pytest.mark.live
async def test_ai007_extraction_passes_the_gate_live() -> None:
    providers = build_providers(get_settings())
    if providers.hosted is None:
        pytest.skip("no Anthropic API key set")
    try:
        report = await evaluate(providers.hosted, corpus.load())
    finally:
        await providers.aclose()
    stored = read_baseline(corpus.CORPUS_DIR.parent / "baseline.json")
    assert gate(report.totals, stored[0] if stored else None, errors=report.errors) == []
