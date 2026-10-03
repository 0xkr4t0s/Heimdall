"""Job status from its runs (CORE-004)."""

from __future__ import annotations

from collections.abc import Iterable

from heimdall.jobs.models import TERMINAL_RUN


def job_status(run_statuses: Iterable[str], *, cancel_requested: bool) -> str:
    statuses = list(run_statuses)
    if not statuses:
        return "cancelled" if cancel_requested else "queued"
    if any(s not in TERMINAL_RUN for s in statuses):
        return "running" if any(s in ("running", "needs_human") for s in statuses) else "queued"
    succeeded = statuses.count("succeeded")
    failed = statuses.count("failed")
    if cancel_requested and succeeded < len(statuses):
        return "cancelled"
    if succeeded == len(statuses):
        return "succeeded"
    if succeeded and failed:
        return "partial"
    if succeeded:  # the rest were cancelled individually
        return "partial"
    return "failed" if failed else "cancelled"
