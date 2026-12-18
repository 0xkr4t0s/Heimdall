"""The workbench's closed lists (docs/13-geolocation.md §5.3, §5.4, §6).

Skills, the agent's structured replies and the solver all name things from these lists, so a typo in a
skill can't invent a clue type or a tool nobody handles. A list grows by PR, together with the code
that handles the new value.
"""

from __future__ import annotations

from followthemoney.types import registry

from heimdall.geoint import types

CLUE_TYPES: frozenset[str] = frozenset(types.CLUE_TYPES)  # one source: the Literal in types.py

CONSTRAINT_KINDS: frozenset[str] = frozenset(types.CONSTRAINT_KINDS)

# Tools the agent may ask for (§6). `revimg_*` stands for every reverse image search adapter.
TOOLS: frozenset[str] = frozenset(
    {
        "media_crop", "media_ocr", "media_metadata", "media_keyframes", "media_transcribe", "geo_overpass",
        "geo_nominatim", "geo_suncalc", "geo_prior", "geo_streetlevel", "geo_streetview", "geo_tiles",
        "geo_terrain", "geo_satellite_history", "geo_match", "web_search", "revimg_*",
    }
)  # fmt: skip

# Triage tags. `any` (or no tag) means always offered; `streetview_meta` marks techniques that only hold
# for Street View captures, which the agent down-weights on other media (§5.1).
ANY_SCENE = "any"
STREETVIEW_META = "streetview_meta"
SCENE_TAGS: frozenset[str] = frozenset(
    {ANY_SCENE, "road", "urban", "rural", "nature", "interior", "video", STREETVIEW_META}
)

# ISO 3166-1 alpha-2 (assigned codes) plus XK for Kosovo, upper case. FollowTheMoney's country list is
# a superset with historic, regional and exceptionally reserved codes; those are taken out here.
_NOT_ALPHA2 = frozenset({"ac", "cp", "cq", "dd", "dg", "eu", "ic", "ip", "ta", "un", "zr", "zz"})
ISO_ALPHA2: frozenset[str] = frozenset(
    code.upper() for code in registry.country.names if len(code) == 2 and code not in _NOT_ALPHA2
)
