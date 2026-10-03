"""demo_echo tests: the pattern every adapter follows (04 §8, 08 §2).

1. parse.py on at least two fixtures (normal and edge/empty).
2. A contract test: run the adapter with a fake RunContext and check results and evidence.
3. A live canary, marked `live` (demo_echo has no source, so its canary is offline).
"""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from typing import Any

import pytest
from pydantic import BaseModel

from heimdall.adapters.demo_echo import ADAPTER
from heimdall.adapters.demo_echo.adapter import EchoInput
from heimdall.adapters.demo_echo.parse import EchoResult, echo_lines
from heimdall.core.errors import SourceUnavailable
from heimdall.evidence.types import EvidenceRef

FIXTURES = Path(__file__).with_name("fixtures")


class FakeContext:
    """Records everything an adapter sends through the context. No I/O."""

    def __init__(self, config: dict[str, Any] | None = None) -> None:
        self.run_id, self.case_id, self.job_id = "run", "case", "job"
        self.config = config or dict(ADAPTER.meta.config)
        self.cancelled = asyncio.Event()
        self.results: list[BaseModel] = []
        self.captures: list[dict[str, Any]] = []
        self.progress_calls: list[tuple[float, str]] = []
        self.handoffs: list[str] = []
        self.tokens = 0

        class _Log:
            def info(self, event: str, **kw: Any) -> None: ...
            def warning(self, event: str, **kw: Any) -> None: ...
            def error(self, event: str, **kw: Any) -> None: ...

        self.log = _Log()
        self.rate = _Rate(self)

    @property
    def http(self) -> Any:
        raise AssertionError("demo_echo must not use the network")

    async def progress(self, pct: float, msg: str) -> None:
        self.progress_calls.append((pct, msg))

    async def result(self, r: BaseModel) -> None:
        self.results.append(r)

    async def capture(self, data: bytes | Path, **kw: Any) -> EvidenceRef:
        self.captures.append({"data": data, **kw})
        return EvidenceRef(
            sha256="0" * 64,
            case_id=self.case_id,
            size=len(data) if isinstance(data, bytes) else 0,
            mime="text/plain",
        )

    async def emit_entity(self, schema: str, props: dict[str, Any], **kw: Any) -> str:
        raise NotImplementedError

    async def needs_human(self, reason: str, timeout_s: int = 600) -> None:
        self.handoffs.append(reason)


class _Rate:
    def __init__(self, ctx: FakeContext) -> None:
        self._ctx = ctx

    async def acquire(self) -> None:
        self._ctx.tokens += 1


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
    ctx = FakeContext()
    summary = await ADAPTER.run(ctx, EchoInput(message="hi", steps=2, delay_s=0))  # type: ignore[arg-type]
    assert all(isinstance(r, EchoResult) for r in ctx.results) and len(ctx.results) == 2
    assert [p for p, _ in ctx.progress_calls] == [50.0, 100.0]
    assert len(ctx.captures) == 1 and ctx.captures[0]["data"] == b"hi" and ctx.captures[0]["origin"] == "api"
    assert ctx.tokens == 1  # took a rate-limit token before working
    assert summary.results == 2 and summary.evidence == 1


async def test_contract_typed_error_keeps_earlier_results() -> None:
    ctx = FakeContext()
    with pytest.raises(SourceUnavailable):
        await ADAPTER.run(
            ctx, EchoInput(message="hi", steps=3, delay_s=0, fail_with="SourceUnavailable", fail_after_step=1)
        )  # type: ignore[arg-type]
    assert len(ctx.results) == 1


async def test_contract_stops_when_cancelled() -> None:
    ctx = FakeContext()
    ctx.cancelled.set()
    await ADAPTER.run(ctx, EchoInput(message="hi", steps=5, delay_s=0))  # type: ignore[arg-type]
    assert ctx.results == []


async def test_contract_config_comes_from_adapter_toml() -> None:
    ctx = FakeContext(config={"prefix": "custom"})
    await ADAPTER.run(ctx, EchoInput(message="x", steps=1, delay_s=0))  # type: ignore[arg-type]
    assert ctx.results[0].text.startswith("custom 1/1")  # type: ignore[attr-defined]


@pytest.mark.live
async def test_canary() -> None:
    ctx = FakeContext()
    summary = await ADAPTER.run(ctx, EchoInput(message="canary", steps=1, delay_s=0))  # type: ignore[arg-type]
    assert summary.results >= 1
