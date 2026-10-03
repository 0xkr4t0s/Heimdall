"""demo_echo tests: the pattern every adapter follows (04 §8, 08 §2).

1. parse.py on at least two fixtures (normal and edge/empty).
2. A contract test: run the adapter with a fake RunContext and check results and evidence.
3. A live canary, marked `live` (demo_echo has no source, so its canary is offline).
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from heimdall.adapters.demo_echo import ADAPTER
from heimdall.adapters.demo_echo.adapter import EchoInput
from heimdall.adapters.demo_echo.parse import EchoResult, echo_lines
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import SourceUnavailable

FIXTURES = Path(__file__).with_name("fixtures")


def test_parse_normal_fixture() -> None:
    inp = json.loads((FIXTURES / "2026-10-03_input.json").read_text())
    lines = echo_lines(inp["message"], inp["steps"], "echo")
    assert [line.text for line in lines] == [
        "echo 1/3: harbour fire",
        "echo 2/3: harbour fire",
        "echo 3/3: harbour fire",
    ]


def test_parse_empty_edge_case() -> None:
    assert echo_lines("anything", 0, "echo") == []


async def test_contract_results_progress_and_evidence() -> None:
    ctx = FakeContext(ADAPTER)
    summary = await ADAPTER.run(ctx, EchoInput(message="hi", steps=2, delay_s=0))  # type: ignore[arg-type]
    assert all(isinstance(r, EchoResult) for r in ctx.results) and len(ctx.results) == 2
    assert [p for p, _ in ctx.progress_calls] == [50.0, 100.0]
    assert len(ctx.captures) == 1 and ctx.captures[0]["data"] == b"hi" and ctx.captures[0]["origin"] == "api"
    assert ctx.tokens == 1  # took a rate-limit token before working
    assert summary.results == 2 and summary.evidence == 1


async def test_contract_typed_error_keeps_earlier_results() -> None:
    ctx = FakeContext(ADAPTER)
    with pytest.raises(SourceUnavailable):
        await ADAPTER.run(
            ctx, EchoInput(message="hi", steps=3, delay_s=0, fail_with="SourceUnavailable", fail_after_step=1)
        )  # type: ignore[arg-type]
    assert len(ctx.results) == 1


async def test_contract_stops_when_cancelled() -> None:
    ctx = FakeContext(ADAPTER)
    ctx.cancelled.set()
    await ADAPTER.run(ctx, EchoInput(message="hi", steps=5, delay_s=0))  # type: ignore[arg-type]
    assert ctx.results == []


async def test_contract_config_comes_from_adapter_toml() -> None:
    ctx = FakeContext(ADAPTER, config={"prefix": "custom"})
    await ADAPTER.run(ctx, EchoInput(message="x", steps=1, delay_s=0))  # type: ignore[arg-type]
    assert ctx.results[0].text.startswith("custom 1/1")  # type: ignore[attr-defined]


@pytest.mark.live
async def test_canary() -> None:
    ctx = FakeContext(ADAPTER)
    summary = await ADAPTER.run(ctx, EchoInput(message="canary", steps=1, delay_s=0))  # type: ignore[arg-type]
    assert summary.results >= 1
