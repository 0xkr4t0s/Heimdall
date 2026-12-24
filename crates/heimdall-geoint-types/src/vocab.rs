//! The workbench's closed lists (docs/13 §5.3, §5.4, §6; Python `geoint/vocab.py` and the
//! `Literal`s of `geoint/types.py`).
//!
//! Skills, the agent's structured replies and the solver all name things from these lists, so a
//! typo in a skill can't invent a clue type or a tool nobody handles. A list grows by PR, together
//! with the code that handles the new value and doc 13.

/// Defines a closed list of strings as an enum: serde names, `as_str`, `ALL` and `FromStr`.
macro_rules! str_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $text:literal,)+ }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
        pub enum $name {
            $($(#[$vmeta])* #[serde(rename = $text)] $variant,)+
        }

        impl $name {
            /// Every value, in the reference's order.
            pub const ALL: &[$name] = &[$($name::$variant,)+];

            /// The value as stored and sent.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text,)+
                }
            }
        }

        impl From<$name> for &'static str {
            fn from(value: $name) -> Self {
                value.as_str()
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl std::str::FromStr for $name {
            type Err = $crate::vocab::UnknownValue;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                match text {
                    $($text => Ok($name::$variant),)+
                    _ => Err($crate::vocab::UnknownValue { list: stringify!($name), value: text.to_owned() }),
                }
            }
        }
    };
}
pub(crate) use str_enum;

/// A string that isn't on a closed list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownValue {
    /// The list's name.
    pub list: &'static str,
    /// The value that was given.
    pub value: String,
}

impl std::fmt::Display for UnknownValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} is not a {}", self.value, self.list)
    }
}

impl std::error::Error for UnknownValue {}

str_enum! {
    /// What a clue is about (13 §5.3).
    ClueType {
        Script = "script",
        Language = "language",
        Text = "text",
        HouseNumberAddress = "house_number_address",
        PhoneDomainCurrency = "phone_domain_currency",
        DrivingSide = "driving_side",
        RoadMarking = "road_marking",
        RoadSurface = "road_surface",
        Bollard = "bollard",
        UtilityPole = "utility_pole",
        StreetSign = "street_sign",
        TrafficLight = "traffic_light",
        LicencePlate = "licence_plate",
        Vehicle = "vehicle",
        Architecture = "architecture",
        Roof = "roof",
        FenceWall = "fence_wall",
        Vegetation = "vegetation",
        CropAgriculture = "crop_agriculture",
        SoilTerrain = "soil_terrain",
        CoastlineWater = "coastline_water",
        MountainSkyline = "mountain_skyline",
        Landmark = "landmark",
        BrandBusiness = "brand_business",
        Infrastructure = "infrastructure",
        SunShadow = "sun_shadow",
        WeatherSeason = "weather_season",
        ChangeOverTime = "change_over_time",
        ClothingPeople = "clothing_people",
        CameraMedia = "camera_media",
        Audio = "audio",
        Other = "other",
    }
}

str_enum! {
    /// What an investigation looks at.
    SubjectKind {
        Image = "image",
        Frame = "frame",
        Video = "video",
        /// A case investigation without evidence of its own: the operator's question (AI-009).
        Goal = "goal",
        /// A case investigation of a post or another text of the case (GEO-026).
        Text = "text",
    }
}

str_enum! {
    /// Where an investigation stands.
    InvestigationStatus {
        Open = "open",
        Running = "running",
        Waiting = "waiting",
        Confirmed = "confirmed",
        Closed = "closed",
    }
}

str_enum! {
    /// How the agent runs: one round at a time, or on its own to a shortlist.
    Mode { Step = "step", Autopilot = "autopilot", }
}

str_enum! {
    /// The operator's decision on a clue.
    ClueStatus { Proposed = "proposed", Accepted = "accepted", Rejected = "rejected", }
}

str_enum! {
    /// Where a candidate stands.
    CandidateStatus {
        Proposed = "proposed",
        Confirmed = "confirmed",
        Rejected = "rejected",
        Eliminated = "eliminated",
    }
}

str_enum! {
    /// Who proposed a candidate.
    CandidateOrigin { Ai = "ai", Operator = "operator", Solver = "solver", Tool = "tool", }
}

str_enum! {
    /// What a trail step records.
    StepKind {
        Triage = "triage",
        Round = "round",
        ToolCall = "tool_call",
        ToolResult = "tool_result",
        Operator = "operator",
        Solver = "solver",
        Runtime = "runtime",
    }
}

str_enum! {
    /// Who read a clue.
    ClueOrigin { Ai = "ai", Operator = "operator", }
}

/// The clue types, in doc 13's order.
pub const CLUE_TYPES: [&str; 32] = [
    "script",
    "language",
    "text",
    "house_number_address",
    "phone_domain_currency",
    "driving_side",
    "road_marking",
    "road_surface",
    "bollard",
    "utility_pole",
    "street_sign",
    "traffic_light",
    "licence_plate",
    "vehicle",
    "architecture",
    "roof",
    "fence_wall",
    "vegetation",
    "crop_agriculture",
    "soil_terrain",
    "coastline_water",
    "mountain_skyline",
    "landmark",
    "brand_business",
    "infrastructure",
    "sun_shadow",
    "weather_season",
    "change_over_time",
    "clothing_people",
    "camera_media",
    "audio",
    "other",
];

/// The constraint kinds, in doc 13's order.
pub const CONSTRAINT_KINDS: [&str; 11] = [
    "country_in",
    "country_not_in",
    "within",
    "not_within",
    "lat_band",
    "biome",
    "near_feature",
    "sun",
    "driving_side",
    "time_range",
    "viewpoint",
];

/// Tools the agent may ask for (13 §6), sorted. `revimg_*` stands for every reverse image search
/// adapter.
pub const TOOLS: [&str; 20] = [
    "geo_match",
    "geo_nominatim",
    "geo_overpass",
    "geo_overture",
    "geo_prior",
    "geo_satellite_history",
    "geo_streetlevel",
    "geo_streetview",
    "geo_suncalc",
    "geo_terrain",
    "geo_tiles",
    "geo_weather",
    "media_crop",
    "media_keyframes",
    "media_metadata",
    "media_ocr",
    "media_transcribe",
    "media_watch",
    "revimg_*",
    "web_search",
];

/// Tools the agent of a case investigation may ask for besides [`TOOLS`] (13 §6, AI-009), sorted.
/// `inv_*` and `ti_*` stand for every adapter of those areas.
pub const CASE_TOOLS: [&str; 7] =
    ["capture_page", "fact_google", "geo_gdelt", "inv_*", "media_c2pa", "media_ingest", "ti_*"];

/// Those of [`CASE_TOOLS`] that leave a trace outside whatever they are asked.
pub const CASE_OUTSIDE_TOOLS: [&str; 1] = ["fact_google"];

/// The triage tag for a technique that is always offered (as is no tag).
pub const ANY_SCENE: &str = "any";

/// The triage tag for techniques that only hold for Street View captures; the agent down-weights
/// them on other media (13 §5.1).
pub const STREETVIEW_META: &str = "streetview_meta";

/// Triage tags, sorted.
pub const SCENE_TAGS: [&str; 8] =
    ["any", "interior", "nature", "road", "rural", "streetview_meta", "urban", "video"];

/// ISO 3166-1 alpha-2 (assigned codes) plus XK for Kosovo, upper case, sorted. The reference takes
/// FollowTheMoney's country list and drops its historic, regional and reserved codes; the parity
/// test checks this list against what it produced.
pub const ISO_ALPHA2: [&str; 250] = [
    "AD", "AE", "AF", "AG", "AI", "AL", "AM", "AO", "AQ", "AR", "AS", "AT", "AU", "AW", "AX", "AZ", "BA",
    "BB", "BD", "BE", "BF", "BG", "BH", "BI", "BJ", "BL", "BM", "BN", "BO", "BQ", "BR", "BS", "BT", "BV",
    "BW", "BY", "BZ", "CA", "CC", "CD", "CF", "CG", "CH", "CI", "CK", "CL", "CM", "CN", "CO", "CR", "CU",
    "CV", "CW", "CX", "CY", "CZ", "DE", "DJ", "DK", "DM", "DO", "DZ", "EC", "EE", "EG", "EH", "ER", "ES",
    "ET", "FI", "FJ", "FK", "FM", "FO", "FR", "GA", "GB", "GD", "GE", "GF", "GG", "GH", "GI", "GL", "GM",
    "GN", "GP", "GQ", "GR", "GS", "GT", "GU", "GW", "GY", "HK", "HM", "HN", "HR", "HT", "HU", "ID", "IE",
    "IL", "IM", "IN", "IO", "IQ", "IR", "IS", "IT", "JE", "JM", "JO", "JP", "KE", "KG", "KH", "KI", "KM",
    "KN", "KP", "KR", "KW", "KY", "KZ", "LA", "LB", "LC", "LI", "LK", "LR", "LS", "LT", "LU", "LV", "LY",
    "MA", "MC", "MD", "ME", "MF", "MG", "MH", "MK", "ML", "MM", "MN", "MO", "MP", "MQ", "MR", "MS", "MT",
    "MU", "MV", "MW", "MX", "MY", "MZ", "NA", "NC", "NE", "NF", "NG", "NI", "NL", "NO", "NP", "NR", "NU",
    "NZ", "OM", "PA", "PE", "PF", "PG", "PH", "PK", "PL", "PM", "PN", "PR", "PS", "PT", "PW", "PY", "QA",
    "RE", "RO", "RS", "RU", "RW", "SA", "SB", "SC", "SD", "SE", "SG", "SH", "SI", "SJ", "SK", "SL", "SM",
    "SN", "SO", "SR", "SS", "ST", "SV", "SX", "SY", "SZ", "TC", "TD", "TF", "TG", "TH", "TJ", "TK", "TL",
    "TM", "TN", "TO", "TR", "TT", "TV", "TW", "TZ", "UA", "UG", "UM", "US", "UY", "UZ", "VA", "VC", "VE",
    "VG", "VI", "VN", "VU", "WF", "WS", "XK", "YE", "YT", "ZA", "ZM", "ZW",
];

/// Whether `name` is a tool the agent may ask for.
pub fn is_tool(name: &str) -> bool {
    TOOLS.binary_search(&name).is_ok()
}

/// Whether `tag` is a triage tag.
pub fn is_scene_tag(tag: &str) -> bool {
    SCENE_TAGS.binary_search(&tag).is_ok()
}

/// Whether `code` is an assigned ISO 3166-1 alpha-2 code (or XK), upper case.
pub fn is_iso_alpha2(code: &str) -> bool {
    ISO_ALPHA2.binary_search(&code).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_sorted_where_they_are_searched() {
        assert!(
            TOOLS.is_sorted() && CASE_TOOLS.is_sorted() && SCENE_TAGS.is_sorted() && ISO_ALPHA2.is_sorted()
        );
        assert!(is_iso_alpha2("XK") && !is_iso_alpha2("EU") && is_tool("revimg_*"));
    }

    #[test]
    fn enums_match_the_string_lists() {
        let names: Vec<&str> = ClueType::ALL.iter().map(|c| c.as_str()).collect();
        assert_eq!(names, CLUE_TYPES);
        assert_eq!("bollard".parse::<ClueType>(), Ok(ClueType::Bollard));
        assert!("teleport".parse::<ClueType>().is_err());
    }
}
