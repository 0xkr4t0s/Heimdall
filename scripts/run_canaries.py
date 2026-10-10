"""Run every adapter's live canary and record the results on the adapter health page (08 §5, CORE-012).

Canaries are the `@pytest.mark.live` tests in each adapter's test_adapter.py. They run on the host from
the dev checkout (the images carry no test tools), one pytest process per adapter, and the outcomes are
recorded through `heimdall canaries record` in the running api container. An adapter that has failed
twice in a row raises an alert: the script prints an ALERT line and exits 2, so a cron job mails it.

    python scripts/run_canaries.py                   # all adapters with a canary
    python scripts/run_canaries.py revimg_yandex     # just these
    python scripts/run_canaries.py --record none     # run only; don't touch the database
    xvfb-run -a python scripts/run_canaries.py       # nightly on a host without a display

Exit codes: 0 all passed or skipped, 1 a canary failed, 2 an adapter is alerting (two failures in a row).
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ET
from dataclasses import asdict, dataclass
from datetime import UTC, datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BACKEND = ROOT / "backend"
ADAPTERS = BACKEND / "heimdall" / "adapters"
COMPOSE_FILE = ROOT / "deploy" / "docker-compose.yml"
LIVE_MARK = "@pytest.mark.live"
MESSAGE_MAX = 500
DEFAULT_TIMEOUT_S = 900  # a browser canary may wait on a hand-off


@dataclass
class Outcome:
    adapter: str
    status: str  # passed | failed | skipped
    ran_at: str
    duration_ms: int
    message: str | None = None


def discover(adapters_dir: Path = ADAPTERS) -> list[str]:
    """Adapters whose test_adapter.py has at least one live test."""
    return sorted(
        test.parent.name
        for test in adapters_dir.glob("*/test_adapter.py")
        if LIVE_MARK in test.read_text(encoding="utf-8")
    )


def outcome_from_junit(adapter: str, xml: str, returncode: int, ran_at: str, duration_ms: int) -> Outcome:
    """Read pytest's JUnit report. Any failure or error fails the canary; a run whose live tests were
    all skipped (e.g. a missing key) is skipped, as is one with no live test (pytest's exit code 5)."""
    passed, failures, skips = 0, list[str](), list[str]()
    for case in ET.fromstring(xml).iter("testcase"):
        bad = case.find("failure")
        if bad is None:
            bad = case.find("error")
        skip = case.find("skipped")
        if bad is not None:
            lines = (bad.text or "").strip().splitlines()
            failures.append(f"{case.get('name')}: {bad.get('message') or (lines[-1] if lines else 'failed')}")
        elif skip is not None:
            skips.append(skip.get("message") or "skipped")
        else:
            passed += 1
    if failures or returncode not in (0, 5):
        message = "; ".join(failures) or f"pytest exited with {returncode}"
        return Outcome(adapter, "failed", ran_at, duration_ms, message[:MESSAGE_MAX])
    if passed:
        return Outcome(adapter, "passed", ran_at, duration_ms)
    why = skips[0] if skips else "no live test ran"
    return Outcome(adapter, "skipped", ran_at, duration_ms, why[:MESSAGE_MAX])


def run_one(adapter: str, timeout_s: int, workdir: Path) -> Outcome:
    report = workdir / f"{adapter}.xml"
    cmd = [
        "uv", "run", "pytest", f"heimdall/adapters/{adapter}", "-m", "live", "--force-enable-socket",
        "-p", "no:cacheprovider", "-q", f"--junitxml={report}",
    ]  # fmt: skip
    ran_at = datetime.now(UTC).isoformat()
    start = time.monotonic()
    try:
        proc = subprocess.run(cmd, cwd=BACKEND, timeout=timeout_s, capture_output=True, text=True)
    except subprocess.TimeoutExpired:
        elapsed = round((time.monotonic() - start) * 1000)
        return Outcome(adapter, "failed", ran_at, elapsed, f"timed out after {timeout_s} s")
    elapsed = round((time.monotonic() - start) * 1000)
    if not report.exists():
        tail = (proc.stderr or proc.stdout).strip().splitlines()[-1:] or ["no report"]
        return Outcome(adapter, "failed", ran_at, elapsed, f"pytest exited with {proc.returncode}: {tail[0]}")
    return outcome_from_junit(adapter, report.read_text(encoding="utf-8"), proc.returncode, ran_at, elapsed)


def record_command(mode: str, compose_file: Path) -> list[str] | None:
    if mode == "compose":
        return [
            "docker",
            "compose",
            "-f",
            str(compose_file),
            "exec",
            "-T",
            "api",
            "heimdall",
            "canaries",
            "record",
        ]
    if mode == "local":
        return ["uv", "run", "heimdall", "canaries", "record"]
    return None


def record(outcomes: list[Outcome], cmd: list[str]) -> list[dict[str, object]]:
    proc = subprocess.run(
        cmd,
        cwd=BACKEND,
        input=json.dumps([asdict(o) for o in outcomes]),
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"recording failed ({proc.returncode}): {proc.stderr.strip()}")
    return [json.loads(line) for line in proc.stdout.splitlines() if line.startswith("{")]


def exit_code(outcomes: list[Outcome], states: list[dict[str, object]]) -> int:
    if any(s.get("alert") for s in states):
        return 2
    return 1 if any(o.status == "failed" for o in outcomes) else 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("adapters", nargs="*", help="adapter names (default: every adapter with a canary)")
    parser.add_argument(
        "--record",
        choices=("compose", "local", "none"),
        default="compose",
        help="compose: through the api container (default); local: `uv run heimdall` with HEIMDALL_DB__URL "
        "set; none: don't record",
    )
    parser.add_argument("--compose-file", type=Path, default=COMPOSE_FILE)
    parser.add_argument("--timeout", type=int, default=DEFAULT_TIMEOUT_S, help="seconds per adapter")
    args = parser.parse_args(argv)

    available = discover()
    names: list[str] = args.adapters or available
    missing = sorted(set(names) - set(available))
    if missing:
        parser.error(f"no canary for: {', '.join(missing)} (have: {', '.join(available)})")

    outcomes: list[Outcome] = []
    with tempfile.TemporaryDirectory(prefix="canaries-") as tmp:
        for name in names:
            print(f"{name:24} running…", flush=True)
            o = run_one(name, args.timeout, Path(tmp))
            outcomes.append(o)
            detail = f"  {o.message}" if o.message else ""
            print(f"{name:24} {o.status:8} {o.duration_ms / 1000:7.1f} s{detail}", flush=True)

    states: list[dict[str, object]] = []
    cmd = record_command(args.record, args.compose_file)
    if cmd is not None:
        try:
            states = record(outcomes, cmd)
        except RuntimeError as e:
            print(f"ERROR {e}", file=sys.stderr)
            return 1
    for s in states:
        if s.get("alert"):
            print(
                f"ALERT {s['adapter']}: canary failed {s['consecutive_failures']} times in a row; "
                "see docs/10-runbook.md §5",
                file=sys.stderr,
            )
    return exit_code(outcomes, states)


if __name__ == "__main__":
    sys.exit(main())
