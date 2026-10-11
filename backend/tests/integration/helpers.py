from __future__ import annotations

import asyncio
from typing import Any

from heimdall.cases.models import Case
from heimdall.core.db import Database
from heimdall.core.ids import new_id
from heimdall.jobs.runner import Deps, execute_run

# 1x1 transparent PNG
PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d4948445200000001000000010806000000"
    "1f15c4890000000d49444154789c6360000002000100e221bc330000000049454e44ae426082"
)


async def make_case(db: Database, title: str = "Test case") -> str:
    case_id = new_id()
    async with db.session() as s, s.begin():
        s.add(Case(id=case_id, title=title))
    return case_id


class InlineEnqueuer:
    """Runs each enqueued run as a background task in this event loop (stands in for arq)."""

    def __init__(self) -> None:
        self.deps: Deps | None = None
        self.calls: list[tuple[str, str, int, float]] = []
        self.tasks: set[asyncio.Task[Any]] = set()

    async def enqueue(self, run_id: str, queue: str, attempt: int, defer_s: float = 0) -> None:
        self.calls.append((run_id, queue, attempt, defer_s))
        assert self.deps is not None

        async def go() -> None:
            await asyncio.sleep(min(defer_s, 2.5))
            await execute_run(self.deps, run_id)  # type: ignore[arg-type]

        task = asyncio.create_task(go())
        self.tasks.add(task)
        task.add_done_callback(self.tasks.discard)

    async def drain(self) -> None:
        """Stop runs still in flight, so they can't write while the next test truncates the tables."""
        pending = list(self.tasks)
        for task in pending:
            task.cancel()
        await asyncio.gather(*pending, return_exceptions=True)
