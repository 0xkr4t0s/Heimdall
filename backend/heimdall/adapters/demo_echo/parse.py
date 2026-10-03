"""Pure functions: raw input → normalised results (04 §3 rule 2). No I/O here."""

from __future__ import annotations

from pydantic import BaseModel


class EchoResult(BaseModel):
    step: int
    total: int
    text: str


def echo_lines(message: str, steps: int, prefix: str) -> list[EchoResult]:
    if steps < 1:
        return []
    return [
        EchoResult(step=i, total=steps, text=f"{prefix} {i}/{steps}: {message}") for i in range(1, steps + 1)
    ]
