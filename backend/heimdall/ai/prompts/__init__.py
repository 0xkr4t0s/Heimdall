"""Versioned prompt files (ADR-0010): `<name>.v<N>.md` in this directory.

A file has a system part and a user part, each opened by a marker line (`=== system ===`,
`=== user ===`). `{{variable}}` placeholders are filled in one pass, so text inside a value is never
expanded again. A prompt changes by adding a new version file, never by editing an old one: stored
AI outputs name the version that produced them (AI-002).
"""

from __future__ import annotations

import re
from collections.abc import Sequence
from dataclasses import dataclass, replace
from pathlib import Path

from heimdall.ai.images import ImagePart

PROMPTS_DIR = Path(__file__).parent
_FILE = re.compile(r"(?P<name>[a-z0-9_]+)\.v(?P<version>[1-9][0-9]*)\.md")
_MARKER = re.compile(r"^=== (system|user) ===[ \t]*$", re.M)
_PLACEHOLDER = re.compile(r"\{\{\s*([a-z_][a-z0-9_]*)\s*\}\}")


class PromptError(Exception):
    pass


@dataclass(frozen=True)
class Prompt:
    name: str
    version: int
    system: str
    user: str

    @property
    def id(self) -> str:
        return f"{self.name}.v{self.version}"

    @property
    def variables(self) -> frozenset[str]:
        return frozenset(_PLACEHOLDER.findall(self.system + "\n" + self.user))


@dataclass(frozen=True)
class RenderedPrompt:
    id: str
    system: str
    user: str
    # Pictures sent before the user text, in order (AI-008). Each is re-encoded without metadata.
    images: tuple[ImagePart, ...] = ()

    def with_images(self, images: Sequence[ImagePart]) -> RenderedPrompt:
        return replace(self, images=tuple(images))


def versions(name: str, directory: Path = PROMPTS_DIR) -> list[int]:
    found: list[int] = []
    for path in directory.glob(f"{name}.v*.md"):
        m = _FILE.fullmatch(path.name)
        if m and m["name"] == name:
            found.append(int(m["version"]))
    return sorted(found)


def load(name: str, version: int | None = None, directory: Path = PROMPTS_DIR) -> Prompt:
    """One prompt version; the latest when `version` is None."""
    available = versions(name, directory)
    if not available:
        raise PromptError(f"no prompt named {name!r}")
    chosen = available[-1] if version is None else version
    if chosen not in available:
        raise PromptError(f"prompt {name!r} has no version {chosen}")
    text = (directory / f"{name}.v{chosen}.md").read_text(encoding="utf-8")
    parts = _MARKER.split(text)
    # parts = [preamble, "system", body, "user", body] (the system part is optional)
    sections: dict[str, str] = {}
    for label, body in zip(parts[1::2], parts[2::2], strict=True):
        if label in sections:
            raise PromptError(f"{name}.v{chosen}: two '{label}' sections")
        sections[label] = body.strip()
    if not sections.get("user"):
        raise PromptError(f"{name}.v{chosen}: needs a non-empty '=== user ===' section")
    return Prompt(name=name, version=chosen, system=sections.get("system", ""), user=sections["user"])


def render(prompt: Prompt, **values: str) -> RenderedPrompt:
    """Fill every placeholder. Missing or unexpected values are errors, so a typo can't slip through."""
    missing = prompt.variables - values.keys()
    extra = values.keys() - prompt.variables
    if missing or extra:
        raise PromptError(
            f"{prompt.id}: "
            + "; ".join(
                p
                for p in (
                    f"missing {', '.join(sorted(missing))}" if missing else "",
                    f"unexpected {', '.join(sorted(extra))}" if extra else "",
                )
                if p
            )
        )

    def fill(text: str) -> str:
        return _PLACEHOLDER.sub(lambda m: values[m[1]], text)

    return RenderedPrompt(id=prompt.id, system=fill(prompt.system), user=fill(prompt.user))
