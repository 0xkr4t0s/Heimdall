"""The workbench's closed lists (docs/13-geolocation.md §5.3, §5.4, §6).

Skills, the agent's structured replies and the solver all name things from these lists, so a typo in a
skill can't invent a clue type or a tool nobody handles. A list grows by PR, together with the code
that handles the new value.
"""

from __future__ import annotations

from followthemoney.types import registry

CLUE_TYPES: frozenset[str] = frozenset(
    {
        "script", "language", "text", "house_number_address", "phone_domain_currency", "driving_side",
        "road_marking", "road_surface", "bollard", "utility_pole", "street_sign", "traffic_light",
        "licence_plate", "vehicle", "architecture", "roof", "fence_wall", "vegetation", "crop_agriculture",
        "soil_terrain", "coastline_water", "mountain_skyline", "landmark", "brand_business", "infrastructure",
        "sun_shadow", "weather_season", "change_over_time", "clothing_people", "camera_media", "audio",
        "other",
    }
)  # fmt: skip

CONSTRAINT_KINDS: frozenset[str] = frozenset(
    {
        "country_in", "country_not_in", "within", "not_within", "lat_band", "biome", "near_feature", "sun",
        "driving_side", "time_range", "viewpoint",
    }
)  # fmt: skip

# Tools the agent may ask for (§6). `revimg_*` stands for every reverse image search adapter.
TOOLS: frozenset[str] = frozenset(
    {
        "media_crop", "media_ocr", "media_metadata", "media_keyframes", "media_transcribe", "geo_overpass",
        "geo_nominatim", "geo_suncalc", "geo_prior", "geo_streetlevel", "geo_tiles", "geo_terrain",
        "geo_satellite_history", "geo_match", "web_search", "revimg_*",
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
