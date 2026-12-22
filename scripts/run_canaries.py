"""Run every adapter's live canary and record the results on the adapter health page (08 §5, CORE-012).

Canaries are the tests marked `#[ignore = "live: …"]`: in the adapter's own crate
(adapters/heimdall-adapter-<name>/tests/), or for browser adapters in
crates/heimdall-adapters/tests/<name>.rs. They run on the host from the dev checkout (the images carry no
test tools), one `cargo test` per adapter, and the outcomes are recorded through `heimdall canaries
record` in the running api container. An adapter that has failed twice in a row raises an alert: the
script prints an ALERT line and exits 2, so a cron job mails it. A test whose reason names a setting
(`HEIMDALL_ADAPTER__…`, an account's key) runs only when that is set; an adapter with none left to run is
skipped.

    python scripts/run_canaries.py                   # all adapters with a canary
    python scripts/run_canaries.py revimg_yandex     # just these
    python scripts/run_canaries.py --record none     # run only; don't touch the database
    xvfb-run -a python scripts/run_canaries.py       # nightly on a host without a display

Exit codes: 0 all passed or skipped, 1 a canary failed or couldn't be built, 2 an adapter is alerting
(two failures in a row).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
from collections.abc import Mapping
from dataclasses import asdict, dataclass, field, replace
from datetime import UTC, datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
COMPOSE_FILE = ROOT / "deploy" / "docker-compose.yml"
# `#[ignore = "live: …"]`, then the test's name (other attributes may stand between).
LIVE_TEST = re.compile(r'^#\[ignore = "live:([^\n]*)\]\n(?:#\[[^\n]*\n)*(?:async )?fn (\w+)\(', re.MULTILINE)
SETTING = re.compile(r"HEIMDALL_(?:ADAPTER__[A-Z0-9_]+|TEST_EMAIL)")
MESSAGE_MAX = 500
DEFAULT_TIMEOUT_S = 900  # a browser canary may wait on a hand-off


@dataclass
class Outcome:
    adapter: str
    status: str  # passed | failed | skipped
    ran_at: str
    duration_ms: int
    message: str | None = None


@dataclass
class Canary:
    """One adapter's live tests: the package and the test targets that hold them."""

    adapter: str
    package: str
    targets: list[str]
    tests: list[str]
    # The settings a test's reason names (an account's key, an address to look up): without them it can't run.
    needs: dict[str, list[str]] = field(default_factory=dict)

    def unset(self, environ: Mapping[str, str]) -> list[str]:
        """The needed settings that aren't set, each once."""
        names = (name for test in self.tests for name in self.needs.get(test, []))
        return [name for name in dict.fromkeys(names) if not environ.get(name)]

    def runnable(self, environ: Mapping[str, str]) -> Canary:
        """The same canary with only the tests whose settings are set."""
        unset = set(self.unset(environ))
        tests = [test for test in self.tests if not unset.intersection(self.needs.get(test, []))]
        return replace(self, tests=tests)

    def command(self, *, build_only: bool = False) -> list[str]:
        targets = [arg for target in self.targets for arg in ("--test", target)]
        cmd = ["cargo", "test", "--locked", "--package", self.package, *targets]
        if build_only:
            return [*cmd, "--no-run"]
        return [*cmd, "--", "--ignored", "--exact", "--nocapture", "--test-threads=1", *self.tests]


def discover(root: Path = ROOT) -> dict[str, Canary]:
    """Adapters with at least one live test, by name."""
    found: dict[str, Canary] = {}

    def add(adapter: str, package: str, source: Path) -> None:
        tests = LIVE_TEST.findall(source.read_text(encoding="utf-8"))
        if tests:
            canary = found.setdefault(adapter, Canary(adapter, package, [], []))
            canary.targets.append(source.stem)
            for reason, test in tests:
                canary.tests.append(test)
                if settings := SETTING.findall(reason):
                    canary.needs[test] = settings

    for source in sorted(root.glob("adapters/heimdall-adapter-*/tests/*.rs")):
        package = source.parents[1].name
        add(package.removeprefix("heimdall-adapter-").replace("-", "_"), package, source)
    for source in sorted(root.glob("crates/heimdall-adapters/tests/*.rs")):
        add(source.stem, "heimdall-adapters", source)
    return dict(sorted(found.items()))


def outcome_from_output(canary: Canary, output: str, returncode: int, ran_at: str, ms: int) -> Outcome:
    """Read what `cargo test -- --nocapture` printed. Every live test has to have passed."""
    passed = sum(int(n) for n in re.findall(r"^test result: .*? (\d+) passed;", output, re.MULTILINE))
    if returncode == 0 and passed == len(canary.tests):
        return Outcome(canary.adapter, "passed", ran_at, ms)
    # thread 'canary_x' (123) panicked at crates/…/x.rs:1:2:
    # the message, up to the backtrace note
    panics = re.findall(
        r"^thread '([^']+)'[^\n]* panicked at [^\n]*:\n(.*?)(?=^note: |^thread '|^test |^failures:|\Z)",
        output,
        re.MULTILINE | re.DOTALL,
    )
    message = "; ".join(f"{name}: {' '.join(text.split())}" for name, text in panics)
    if not message and returncode == 0:
        message = f"{passed} of {len(canary.tests)} live tests ran"
    return Outcome(
        canary.adapter,
        "failed",
        ran_at,
        ms,
        (message or f"cargo test exited with {returncode}")[:MESSAGE_MAX],
    )


def run_one(canary: Canary, timeout_s: int) -> Outcome:
    ran_at = datetime.now(UTC).isoformat()
    start = time.monotonic()
    unset = canary.unset(os.environ)
    canary = canary.runnable(os.environ)
    if not canary.tests:
        return Outcome(canary.adapter, "skipped", ran_at, 0, f"not set: {', '.join(unset)}"[:MESSAGE_MAX])
    if unset:
        print(f"{canary.adapter:24} partly run, not set: {', '.join(unset)}", flush=True)

    def elapsed() -> int:
        return round((time.monotonic() - start) * 1000)

    try:
        proc = subprocess.run(
            canary.command(),
            cwd=ROOT,
            timeout=timeout_s,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            check=False,
        )
    except subprocess.TimeoutExpired:
        return Outcome(canary.adapter, "failed", ran_at, elapsed(), f"timed out after {timeout_s} s")
    return outcome_from_output(canary, proc.stdout, proc.returncode, ran_at, elapsed())


def build(canaries: list[Canary]) -> bool:
    """Compile them first, so that no canary's time includes the build."""
    return all(
        subprocess.run(c.command(build_only=True), cwd=ROOT, check=False).returncode == 0 for c in canaries
    )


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
        return [
            "cargo",
            "run",
            "--locked",
            "--quiet",
            "--package",
            "heimdall-cli",
            "--",
            "canaries",
            "record",
        ]
    return None


def record(outcomes: list[Outcome], cmd: list[str]) -> list[dict[str, object]]:
    proc = subprocess.run(
        cmd,
        cwd=ROOT,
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
        help="compose: through the api container (default); local: `cargo run` with HEIMDALL_DB__URL set; "
        " none: don't record",
    )
    parser.add_argument("--compose-file", type=Path, default=COMPOSE_FILE)
    parser.add_argument("--timeout", type=int, default=DEFAULT_TIMEOUT_S, help="seconds per adapter")
    args = parser.parse_args(argv)

    available = discover()
    names: list[str] = args.adapters or list(available)
    missing = sorted(set(names) - set(available))
    if missing:
        parser.error(f"no canary for: {', '.join(missing)} (have: {', '.join(available)})")

    canaries = [available[name] for name in names]
    if not build(canaries):
        print("ERROR the canaries don't build", file=sys.stderr)
        return 1
    outcomes: list[Outcome] = []
    for canary in canaries:
        print(f"{canary.adapter:24} running…", flush=True)
        o = run_one(canary, args.timeout)
        outcomes.append(o)
        detail = f"  {o.message}" if o.message else ""
        print(f"{o.adapter:24} {o.status:8} {o.duration_ms / 1000:7.1f} s{detail}", flush=True)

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
