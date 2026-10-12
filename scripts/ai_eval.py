"""Run the AI evaluation (08 §6, AI-007) from the dev checkout: `heimdall ai-eval` in backend/.

Run it when a prompt or the model changes, and nightly. It sends the corpus in
backend/tests/ai_eval/corpus/ to the configured model the way ai_extract does, prints entity and
relation precision and recall and citation validity, and checks them against the thresholds and the
stored baseline (backend/tests/ai_eval/baseline.json).

    python scripts/ai_eval.py                         # hosted model (HEIMDALL_AI__ANTHROPIC_API_KEY)
    python scripts/ai_eval.py --policy local_only     # the local Ollama model
    python scripts/ai_eval.py --prompt-version 2 --out report.json
    python scripts/ai_eval.py --update-baseline       # after a change is accepted: store the new numbers
    python scripts/ai_eval.py --update-baseline --accept-regression   # store numbers that fail the gate

Exit codes: 0 the gate passes, 1 it doesn't, 2 the eval couldn't run.
"""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

BACKEND = Path(__file__).resolve().parents[1] / "backend"


def main(argv: list[str]) -> int:
    return subprocess.run(["uv", "run", "heimdall", "ai-eval", *argv], cwd=BACKEND, check=False).returncode  # noqa: S603, S607


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
