# 0029 — Geolocation know-how lives in agent skill packages, not in prompts or code

- **Status:** Proposed
- **Date:** 2026-12-18
- **Amended:** 2026-12-18, the skills and the study moved to the operator's private skills repository (see *Amendment*)
- **Related requirements:** GEO-013, MV-012, MV-013; [13-geolocation.md](../13-geolocation.md) §5, ADR-0030

## Context
The owner wants the agent to geolocate a case's photos and videos the way expert geolocators do, with the operator in the loop. A study of public sources catalogues what they look at: 16 identifier families plus a workflow and a verification step. That know-how has three properties that shape where it goes. It is long and procedural (how to find a bollard, read it, what it gets confused with), far more than a versioned prompt (ADR-0010) should carry. It changes on its own schedule: country designs change, references are re-checked, a family gets a new table, without any change to code. And it has to plug into a geolocation workbench that another work package is building at the same time, whose tools did not exist yet when the skills were written.

## Decision
- **One skill package per identifier family**, in a skill pack (see *Amendment* for where it lives), in the workbench's package format ([13](../13-geolocation.md) §5): `SKILL.md` (frontmatter `name`, `description`; body: find it, read it, what it implies, confusions, when not to trust it, procedure, sources), `skill.toml` (`id`, `version`, `clue_types`, `scene_tags`, `regions`, `tools`, `references`), and `references/` with notes and JSON tables mapping a clue value to ISO 3166-1 alpha-2 country sets.
- **Tool-agnostic.** A skill names tools from the workbench's closed list (`media_ocr`, `geo_overpass`, `geo_suncalc`, …), never a vendor, endpoint or adapter, so the workbench decides what backs each tool and every call still goes through an adapter and `core.egress`.
- **Clues become constraints.** Every skill says which of the workbench's constraint kinds it emits (`country_in`, `near_feature`, `sun`, `viewpoint`, `time_range`, …), so the agent can intersect them and the UI can show which clue placed a candidate (AI-002).
- **References over memory.** Country-level identifiers are checked against a dated reference table (`geo_prior`) and cited; skills carry tables only where public sources support them, and notes pointing to community references elsewhere.
- **Street View game meta is tagged** `streetview_meta` and down-weighted unless the subject is a Street View capture.
- **The registry's lint validates every package** against the closed lists (`heimdall geoint skills lint`).

## Alternatives considered
- **Prompts in `heimdall/ai/prompts/`:** versioned and audited, but one prompt per family would be long, would freeze the know-how into prompt versions, and gives no place for reference tables or per-skill tool grants.
- **Rules in Python (a classifier per family):** testable, but most of the know-how is judgement about images that the model does better than hand-written rules, and every reference change would need a code change.
- **One big geolocation prompt:** simplest, but the agent would load every family for every image, and nobody could see or review one family's reasoning on its own.

## Consequences
- Adding or improving a family is a docs-like change: edit a `SKILL.md`, bump its `version`, update its tables; the test catches format drift.
- The workbench owns loading, tool grants and the agent loop; until it lands, the skills are inert files.
- The JSON tables are deliberately small (driving side, scripts, letters, plates, calling codes, mph). Per-country tables for bollards, poles, signs and road lines need images and a maintained source; building `geo_prior`'s dataset is a follow-up for the workbench.
- Clue types `house_number_address`, `phone_domain_currency`, `change_over_time`, constraint kinds `time_range` and `viewpoint`, and tools `web_search`, `geo_terrain`, `geo_satellite_history` were added to the workbench's lists for this study.

## Amendment (2026-12-18)
The Heimdall repository became public, and the owner decided the skills and the study behind them stay private. They now live in the operator's private skills repository, which also holds their `skills.lock.json` and a CI job that runs `heimdall geoint skills lint` against Heimdall's `main`. Heimdall ships no skills. The registry loads the pack from `HEIMDALL_GEOINT__EXTRA_SKILLS_DIR`, and compose mounts a checkout there when `HEIMDALL_SKILLS_PATH` is set in `deploy/.env`. Each skill directory carries its own lock, so the version-bump rule above still holds. With no pack mounted, the catalogue is empty and the agent works from its triage prompt alone. The package format, closed lists and lint stay public in [13](../13-geolocation.md) §5.
