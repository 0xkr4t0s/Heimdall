"""Parity fixtures for the `heimdall-worker` crate (card R19, ADR-0043), written by the Python
reference `heimdall/workers/worker.py` and arq's cron schedule (`arq.cron.next_cron`).

The Rust tests in `crates/heimdall-worker/tests/parity.rs` read what this writes and must agree
with it. Run it from `backend/`, on Python 3.12 as the backend image runs:

    cd backend && uv run python ../scripts/rust_parity/worker_fixtures.py

Importing the worker pulls most of the backend (`followthemoney`'s `pyicu` builds against ICU:
`apt-get install libicu-dev pkg-config`). No database or Redis is needed.

`--check` compares with the committed files instead of writing them. Every value is made up and the
seed is fixed, so a rerun writes the same files.

What it writes:
- `queues.json`: what `worker_settings(queue)` gives each queue (the functions with their arq
  options, `max_jobs`, `job_timeout`, `keep_result`, the health check key, the cron jobs with every
  option `arq.cron.cron` stored), and the error for a queue that doesn't exist.
- `cron.json`: `next_cron(previous, **options)` for each cron job of the worker and a few more
  option sets, on made-up naive times (arq runs the schedule on the system clock, UTC in the image).
"""

from __future__ import annotations

import argparse
import json
import random
import sys
from datetime import datetime, timedelta
from pathlib import Path
from typing import Any

from arq.cron import next_cron

from heimdall.workers.worker import QUEUES, worker_settings

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates" / "heimdall-worker" / "tests" / "fixtures"
CRON_FIELDS = ("month", "day", "weekday", "hour", "minute", "second", "microsecond")


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


def iso(dt: datetime) -> str:
    return dt.isoformat(timespec="microseconds")


def queues() -> dict[str, Any]:
    out: dict[str, Any] = {"queues": {}}
    for queue in QUEUES:
        s = worker_settings(queue)
        out["queues"][queue] = {
            "functions": [
                {
                    "name": f.name,
                    "keep_result_s": f.keep_result_s,
                    "max_tries": f.max_tries,
                    "timeout_s": f.timeout_s,
                }
                for f in s.functions
            ],
            "queue_name": s.queue_name,
            "job_timeout": s.job_timeout,
            "keep_result": s.keep_result,
            "max_jobs": s.max_jobs,
            "health_check_key": s.health_check_key,
            "cron_jobs": [
                {
                    "name": c.name,
                    **{f: getattr(c, f) for f in CRON_FIELDS},
                    "run_at_startup": c.run_at_startup,
                    "unique": c.unique,
                    "max_tries": c.max_tries,
                    "keep_result_s": c.keep_result_s,
                }
                for c in getattr(s, "cron_jobs", [])
            ],
        }
    try:
        worker_settings("nope")
    except ValueError as e:
        out["unknown_queue"] = str(e)
    return out


def cron() -> dict[str, Any]:
    rng = random.Random(19)
    option_sets: list[dict[str, Any]] = []
    for queue in QUEUES:
        for c in getattr(worker_settings(queue), "cron_jobs", []):
            option_sets.append({f: getattr(c, f) for f in CRON_FIELDS})
    # A few more, so the schedule is checked beyond the worker's two jobs.
    option_sets += [
        {"month": None, "day": None, "weekday": None, "hour": None, "minute": None, "second": 0, "microsecond": 123_456},
        {"month": None, "day": 1, "weekday": None, "hour": 0, "minute": 0, "second": 0, "microsecond": 123_456},
        {"month": 2, "day": 29, "weekday": None, "hour": 12, "minute": 30, "second": 15, "microsecond": 0},
        {"month": 12, "day": None, "weekday": 0, "hour": 23, "minute": 59, "second": 59, "microsecond": 999_999},
        {"month": None, "day": None, "weekday": None, "hour": 5, "minute": None, "second": 7, "microsecond": 500_000},
    ]
    start = datetime(2024, 1, 1)
    times: list[datetime] = [
        datetime(2026, 12, 20, 3, 0, 0, 123_456),  # a Sunday, at the integrity check
        datetime(2026, 12, 20, 2, 59, 59, 999_999),
        datetime(2026, 12, 18, 22, 47, 20, 123_456),
        datetime(2026, 12, 31, 23, 59, 59, 900_000),
        datetime(2028, 2, 28, 12, 30, 15, 0),
    ]
    for _ in range(150):
        times.append(start + timedelta(seconds=rng.randrange(0, 5 * 366 * 86400), microseconds=rng.randrange(1_000_000)))
    cases = []
    for options in option_sets:
        for t in times:
            cases.append({"options": options, "previous": iso(t), "next": iso(next_cron(t, **options))})
    return {"cases": cases}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    files = {"queues.json": dump(queues()), "cron.json": dump(cron())}
    if args.check:
        stale = [name for name, text in files.items() if (OUT / name).read_text() != text]
        if stale:
            print(f"stale fixtures: {', '.join(stale)}; rerun scripts/rust_parity/worker_fixtures.py", file=sys.stderr)
            return 1
        return 0
    OUT.mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (OUT / name).write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
