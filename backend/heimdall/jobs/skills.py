"""`ctx.skills`: the geolocation skill registry for `ai` adapter runs (13 §5, GEO-013).

Adapters can't import `heimdall.geoint.registry`; this is their read-only view of it. The registry
is loaded once per process, off the event loop (it reads and lints every package of the pack).
"""

from __future__ import annotations

import asyncio
from collections.abc import Callable, Sequence

from heimdall.adapters.base import SkillChoice, SkillInfo
from heimdall.core.errors import ParseError
from heimdall.geoint.registry import Skill, SkillError, SkillRegistry, get_registry


def skill_info(skill: Skill) -> SkillInfo:
    return SkillInfo(
        id=skill.id,
        version=skill.version,
        ref=skill.ref,
        description=skill.description,
        clue_types=list(skill.clue_types),
        scene_tags=list(skill.scene_tags),
        regions=list(skill.regions),
        tools=list(skill.tools),
        references=list(skill.references),
    )


class WorkerSkills:
    def __init__(self, load: Callable[[], SkillRegistry] | None = None) -> None:
        self._load = load or get_registry
        self._registry: SkillRegistry | None = None

    async def _get(self) -> SkillRegistry:
        if self._registry is None:
            self._registry = await asyncio.to_thread(self._load)
        return self._registry

    async def catalogue(self) -> list[SkillInfo]:
        return [skill_info(s) for s in (await self._get()).catalogue()]

    async def catalogue_text(self) -> str:
        return (await self._get()).render_catalogue()

    async def select(
        self,
        scene_tags: Sequence[str],
        *,
        requested: Sequence[str] = (),
        countries: Sequence[str] | None = None,
    ) -> list[SkillChoice]:
        picked = (await self._get()).select(scene_tags, requested=requested, countries=countries)
        return [
            SkillChoice(skill=skill_info(p.skill), reason=p.reason, downweighted=p.downweighted)
            for p in picked
        ]

    async def render(self, skill_id: str) -> str:
        try:
            return (await self._get()).render_skill(skill_id)
        except SkillError as exc:
            raise ParseError(f"skills: {exc}") from exc

    async def reference(self, skill_id: str, name: str) -> str:
        registry = await self._get()
        try:
            return await asyncio.to_thread(registry.read_reference, skill_id, name)
        except SkillError as exc:
            raise ParseError(f"skills: {exc}") from exc
