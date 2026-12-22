//! From OpenStreetMap tags to the Overture tables that hold such features, and the test a row must pass.
//!
//! The workbench writes features as OpenStreetMap tags (13 §4.1), and so does `geo_overpass`. Overture
//! sorts the same map into tables with columns of its own:
//!
//! - The four base tables keep each feature's original tags, so they are tested as they are. A feature
//!   lies in one table by its main tag; [`BASE`] says which, measured over a sample of the whole world.
//! - Roads and railways have a class instead, and bridge and tunnel as flags on a stretch of the way.
//! - Buildings have a class.
//! - Places (shops, hotels, churches) don't come from OpenStreetMap at all: [`PLACES`] names the
//!   categories nearest in meaning, and a search over them can't claim to be complete.
//!
//! A tag Overture doesn't have is refused with what it does have, never searched for in vain: "no such
//! place in the country" would rule out the right answer.

use std::collections::BTreeMap;

/// One of Overture's tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Table {
    Segment,
    Infrastructure,
    Water,
    LandUse,
    Land,
    Building,
    Place,
}

use Table::{Infrastructure, Land, LandUse, Water};

impl Table {
    /// Its folder in a release.
    pub fn path(self) -> &'static str {
        match self {
            Self::Segment => "theme=transportation/type=segment",
            Self::Infrastructure => "theme=base/type=infrastructure",
            Self::Water => "theme=base/type=water",
            Self::LandUse => "theme=base/type=land_use",
            Self::Land => "theme=base/type=land",
            Self::Building => "theme=buildings/type=building",
            Self::Place => "theme=places/type=place",
        }
    }

    pub fn name(self) -> &'static str {
        self.path().rsplit('=').next().unwrap_or_default()
    }

    /// The column with a feature's kind.
    pub fn kind_column(self) -> &'static str {
        if self == Self::Place { "basic_category" } else { "class" }
    }
}

/// What a row of a table must be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Test {
    /// Has all these tags (`None`: the key with any value).
    Tags(Vec<(String, Option<String>)>),
    Way(Way),
    /// A building of this class; `None` takes every building.
    Building(Option<String>),
    /// A place in one of these categories, or in a finer one below it.
    Category(&'static [&'static str]),
}

/// A road, a railway or a ferry line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Way {
    /// `road`, `rail`, `water`.
    pub subtypes: Vec<&'static str>,
    /// Empty: any class.
    pub classes: Vec<&'static str>,
    pub subclass: Option<&'static str>,
    /// Only the stretch with this flag.
    pub flag: Option<&'static str>,
    /// Not a way with one of these flags.
    pub without: &'static [&'static str],
}

/// One way to find what a set of tags asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub table: Table,
    pub test: Test,
    /// The feature's name: `Some(None)` wants any, `Some(Some(n))` exactly this one.
    pub name: Option<Option<String>>,
}

/// Which base tables hold the features with a main tag, by key: every table with 1% of them or more.
/// Counted over 1,300 row groups spread over the world, release 2026-12-16.0.
const BASE: &[(&str, &str, &[Table])] = &[
    (
        "aerialway",
        "cable_car chair_lift gondola goods j-bar magic_carpet platter pylon rope_tow station zip_line",
        &[Infrastructure],
    ),
    ("aerialway", "drag_lift t-bar", &[Infrastructure, LandUse]),
    ("aeroway", "gate taxilane", &[Infrastructure]),
    ("aeroway", "apron helipad runway stopway taxiway", &[Infrastructure, Land]),
    ("aeroway", "aerodrome airstrip", &[Infrastructure, LandUse, Land]),
    (
        "amenity",
        "atm bench bicycle_parking bicycle_rental bus_station charging_station ferry_terminal \
         motorcycle_parking parking parking_entrance parking_space post_box recycling toilets \
         vending_machine waste_basket waste_disposal",
        &[Infrastructure],
    ),
    (
        "amenity",
        "clinic college doctors driving_school grave_yard hospital kindergarten music_school school university",
        &[Infrastructure, LandUse],
    ),
    ("amenity", "drinking_water fountain", &[Infrastructure, Water]),
    (
        "barrier",
        "bollard bump_gate bus_trap cable_barrier cattle_grid chain city_wall cycle_barrier entrance \
         full-height_turnstile gate guard_rail hampshire_gate handrail height_restrictor jersey_barrier \
         kissing_gate lift_gate retaining_wall sally_port stile swing_gate toll_booth",
        &[Infrastructure],
    ),
    ("barrier", "border_control fence wall", &[Infrastructure, LandUse]),
    ("barrier", "block hedge", &[Infrastructure, Land]),
    ("barrier", "kerb planter", &[Infrastructure, LandUse, Land]),
    ("barrier", "ditch", &[Infrastructure, Water, LandUse]),
    ("boundary", "protected_area", &[LandUse, Land]),
    ("boundary", "aboriginal_lands", &[Water, LandUse]),
    ("communication", "line pole", &[Infrastructure]),
    ("emergency", "fire_hydrant siren", &[Infrastructure]),
    ("golf", "bunker driving_range fairway green rough tee", &[LandUse]),
    ("golf", "lateral_water_hazard water_hazard", &[Water, LandUse]),
    (
        "highway",
        "bus_stop crossing give_way milestone motorway_junction stop street_lamp traffic_signals",
        &[Infrastructure],
    ),
    (
        "landuse",
        "farmland farmyard grass greenhouse_horticulture landfill meadow quarry residential retail \
         static_caravan village_green vineyard winter_sports",
        &[LandUse],
    ),
    (
        "landuse",
        "allotments cemetery commercial construction education flowerbed garages industrial institutional \
         military railway religious",
        &[Infrastructure, LandUse],
    ),
    ("landuse", "greenfield logging orchard peat_cutting plant_nursery", &[LandUse, Land]),
    (
        "landuse",
        "animal_keeping brownfield recreation_ground traffic_island",
        &[Infrastructure, LandUse, Land],
    ),
    ("landuse", "aquaculture salt_pond", &[Water, LandUse]),
    ("landuse", "forest", &[Land]),
    ("landuse", "reservoir", &[Water]),
    ("leisure", "beach_resort golf_course nature_reserve park pitch playground schoolyard track", &[LandUse]),
    ("leisure", "dog_park garden resort stadium water_park", &[Infrastructure, LandUse]),
    ("leisure", "swimming_pool", &[Water]),
    ("leisure", "marina", &[Infrastructure, Water, LandUse]),
    (
        "man_made",
        "cutline gasometer manhole mast pier silo storage_tank street_cabinet tower utility_pole water_tower",
        &[Infrastructure],
    ),
    ("man_made", "pipeline reservoir_covered", &[Infrastructure, Water]),
    ("man_made", "quay works", &[Infrastructure, LandUse]),
    ("man_made", "breakwater", &[Infrastructure, Land]),
    ("manhole", "drain sewer", &[Infrastructure]),
    ("military", "training_area", &[LandUse]),
    ("military", "barracks base bunker naval_base obstacle_course trench", &[Infrastructure, LandUse]),
    ("military", "airfield danger_area range", &[Infrastructure, LandUse, Land]),
    (
        "natural",
        "bare_rock beach cave_entrance cliff desert fell glacier grassland heath hill mountain_range peak \
         peninsula plateau reef ridge rock saddle scree scrub shingle shrub stone tree tree_row tundra \
         volcano wetland wood",
        &[Land],
    ),
    ("natural", "bay cape geyser hot_spring strait water", &[Water]),
    ("natural", "dune meadow sand", &[LandUse, Land]),
    ("natural", "shoal valley", &[Water, Land]),
    ("natural", "spring", &[Infrastructure, Water]),
    ("natural", "shrubbery", &[Infrastructure, LandUse, Land]),
    ("piste:type", "connection downhill fatbike playground ski_jump snow_park", &[LandUse]),
    ("piste:type", "hike nordic skitour sleigh", &[Infrastructure, LandUse]),
    ("piste:type", "sled", &[LandUse, Land]),
    ("piste:type", "ice_skate", &[Water, LandUse]),
    ("place", "archipelago island islet", &[Land]),
    ("place", "square", &[LandUse]),
    (
        "power",
        "cable cable_distribution catenary_mast connection generator heliostat insulator line minor_line \
         pole portal switch terminal tower transformer",
        &[Infrastructure],
    ),
    ("power", "plant substation", &[Infrastructure, LandUse]),
    ("public_transport", "platform station stop_position", &[Infrastructure]),
    ("railway", "halt platform station", &[Infrastructure]),
    ("station", "subway", &[Infrastructure]),
    ("tourism", "artwork information", &[Infrastructure]),
    ("tourism", "camp_site theme_park", &[Infrastructure, LandUse]),
    ("tourism", "viewpoint", &[Infrastructure, Land]),
    ("tourism", "zoo", &[Infrastructure, LandUse, Land]),
    (
        "tower:type",
        "bell_tower communication cooling defensive diving hose lighting lightning_protection minaret \
         monitoring observation radar siren",
        &[Infrastructure],
    ),
    ("tower:type", "watchtower", &[Infrastructure, LandUse]),
    ("water", "basin canal fishpond lagoon lake moat oxbow pond reservoir river", &[Water]),
    ("water", "reflecting_pool wastewater", &[Infrastructure, Water]),
    ("waterway", "canal ditch drain fairway fish_pass river stream tidal_channel waterfall", &[Water]),
    ("waterway", "dam weir", &[Infrastructure]),
    ("waterway", "dock", &[Infrastructure, Water, LandUse]),
];

/// Overture's place categories for the tags of places it doesn't take from OpenStreetMap.
const PLACES: &[(&str, &str, &[&str])] = &[
    ("amenity", "bank", &["bank_or_credit_union"]),
    ("amenity", "bar", &["bar"]),
    ("amenity", "cafe", &["cafe", "coffee_shop"]),
    ("amenity", "casino", &["casino"]),
    ("amenity", "cinema", &["movie_theater"]),
    ("amenity", "courthouse", &["courthouse"]),
    ("amenity", "embassy", &["embassy"]),
    ("amenity", "fast_food", &["fast_food_restaurant"]),
    ("amenity", "fire_station", &["fire_station"]),
    ("amenity", "fuel", &["gas_station", "truck_gas_station"]),
    ("amenity", "library", &["library"]),
    ("amenity", "marketplace", &["market", "farmers_market", "public_market", "night_market"]),
    ("amenity", "nightclub", &["dance_club"]),
    ("amenity", "pharmacy", &["pharmacy_and_drug_store", "pharmacy"]),
    ("amenity", "place_of_worship", &["place_of_worship"]),
    ("amenity", "police", &["police_station"]),
    ("amenity", "post_office", &["post_office"]),
    ("amenity", "prison", &["jail_or_prison"]),
    ("amenity", "pub", &["pub"]),
    ("amenity", "restaurant", &["restaurant"]),
    ("amenity", "theatre", &["theatre_venue"]),
    ("amenity", "townhall", &["town_hall"]),
    ("craft", "brewery", &["brewery"]),
    ("craft", "winery", &["winery"]),
    ("historic", "castle", &["castle", "palace"]),
    ("historic", "fort", &["fort"]),
    ("historic", "monument", &["monument"]),
    ("man_made", "lighthouse", &["lighthouse"]),
    ("shop", "car", &["car_dealer"]),
    ("shop", "convenience", &["convenience_store"]),
    ("shop", "mall", &["shopping_mall"]),
    ("shop", "supermarket", &["grocery_store", "superstore"]),
    ("tourism", "aquarium", &["aquarium"]),
    ("tourism", "hostel", &["hostel"]),
    ("tourism", "hotel", &["hotel"]),
    ("tourism", "motel", &["motel"]),
    ("tourism", "museum", &["museum"]),
];

const RELIGIONS: &[(&str, &[&str])] = &[
    ("buddhist", &["buddhist_place_of_worship"]),
    ("christian", &["christian_place_of_worship"]),
    ("hindu", &["hindu_place_of_worship"]),
    ("jewish", &["jewish_place_of_worship"]),
    ("muslim", &["muslim_place_of_worship"]),
    ("shinto", &["shinto_shrine", "shrine"]),
    ("sikh", &["sikh_place_of_worship"]),
];

/// `building` values that are a class of their own; Overture calls the rest a building without a class.
const BUILDINGS: &str = "agricultural allotment_house apartments barn beach_hut boathouse bungalow bunker \
    cabin carport cathedral chapel church civic college commercial cowshed detached digester dormitory \
    dwelling_house factory farm farm_auxiliary fire_station garage garages ger glasshouse government \
    grandstand greenhouse guardhouse hangar hospital hotel house houseboat hut industrial kindergarten kiosk \
    library manufacture military monastery mosque office outbuilding parking pavilion post_office presbytery \
    public religious residential retail roof school semi semidetached_house service shed shelter shrine silo \
    slurry_tank sports_centre sports_hall stable stadium static_caravan stilt_house storage_tank sty \
    supermarket synagogue temple terrace toilets train_station transformer_tower transportation trullo \
    university warehouse wayside_shrine";

const ROADS: &[&str] = &[
    "motorway",
    "trunk",
    "primary",
    "secondary",
    "tertiary",
    "residential",
    "living_street",
    "unclassified",
    "service",
    "pedestrian",
    "footway",
    "steps",
    "path",
    "track",
    "cycleway",
    "bridleway",
];
const RAILWAYS: &[&str] = &["narrow_gauge", "light_rail", "subway", "tram", "monorail", "funicular"];
/// A railway without trains is one with these flags.
const IDLE: &[&str] = &["is_abandoned", "is_disused", "is_under_construction"];
/// A tag of a way that Overture keeps as a subclass.
const SUBCLASSES: &[(&str, &str, &str)] = &[
    ("footway", "crossing", "crosswalk"),
    ("footway", "sidewalk", "sidewalk"),
    ("service", "alley", "alley"),
    ("service", "driveway", "driveway"),
    ("service", "parking_aisle", "parking_aisle"),
];

type Tags = BTreeMap<String, Option<String>>;

fn listed(list: &str) -> impl Iterator<Item = &str> {
    list.split_ascii_whitespace()
}

fn base(key: &str, value: Option<&str>) -> Vec<Table> {
    let mut out: Vec<Table> = BASE
        .iter()
        .filter(|(k, values, _)| *k == key && value.is_none_or(|v| listed(values).any(|x| x == v)))
        .flat_map(|(.., tables)| tables.iter().copied())
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn text(key: &str, value: Option<&str>) -> String {
    format!("{key}={}", value.unwrap_or("*"))
}

/// Every value of `key` that can be searched for.
fn known(key: &str) -> Vec<&'static str> {
    let mut out: Vec<&str> =
        BASE.iter().filter(|(k, ..)| *k == key).flat_map(|(_, values, _)| listed(values)).collect();
    out.extend(PLACES.iter().filter(|(k, ..)| *k == key).map(|(_, v, _)| *v));
    match key {
        "highway" => out.extend(ROADS),
        "railway" => out.extend(["rail", "abandoned", "disused", "construction"].iter().chain(RAILWAYS)),
        "building" => out.extend(listed(BUILDINGS)),
        "route" => out.push("ferry"),
        _ => {}
    }
    out.sort_unstable();
    out
}

const ELSEWHERE: &str = "geo_overpass knows every OpenStreetMap tag, over a smaller area";

/// The tests for a road or railway with these tags, `rest` being the ones beside its main tag.
fn way(mut way: Way, rest: &Tags) -> Result<Test, String> {
    for (key, value) in rest {
        match (key.as_str(), value.as_deref()) {
            ("bridge", None | Some("yes")) if way.flag.is_none() => way.flag = Some("is_bridge"),
            ("tunnel", None | Some("yes")) if way.flag.is_none() => way.flag = Some("is_tunnel"),
            (key, Some(value)) => {
                let found = SUBCLASSES.iter().find(|(k, v, _)| *k == key && *v == value);
                let (.., subclass) =
                    found.filter(|_| way.subclass.is_none()).ok_or_else(|| no_detail(key, Some(value)))?;
                way.subclass = Some(subclass);
            }
            (key, None) => return Err(no_detail(key, None)),
        }
    }
    Ok(Test::Way(way))
}

fn no_detail(key: &str, value: Option<&str>) -> String {
    format!(
        "Overture keeps no {} of roads and railways (only bridge=yes or tunnel=yes, name, and service or \
         footway kinds); {ELSEWHERE}",
        text(key, value)
    )
}

fn road(value: Option<&str>) -> Option<Way> {
    let mut way = Way { subtypes: vec!["road"], ..Way::default() };
    let Some(value) = value else { return Some(way) };
    let main = value.strip_suffix("_link").unwrap_or(value);
    let class = ROADS.iter().find(|c| **c == main)?;
    if main != value {
        way.subclass = Some("link");
    }
    way.classes.push(class);
    Some(way)
}

fn railway(value: Option<&str>) -> Option<Way> {
    let way = Way { subtypes: vec!["rail"], ..Way::default() };
    Some(match value {
        None => way,
        Some("rail") => Way { classes: vec!["standard_gauge", "unknown"], without: IDLE, ..way },
        Some("abandoned") => Way { flag: Some("is_abandoned"), ..way },
        Some("disused") => Way { flag: Some("is_disused"), ..way },
        Some("construction") => Way { flag: Some("is_under_construction"), ..way },
        Some(value) => Way { classes: vec![RAILWAYS.iter().find(|c| **c == value)?], without: IDLE, ..way },
    })
}

/// Where to look for features with all of `tags`, or why Overture can't answer.
pub fn routes(tags: &Tags) -> Result<Vec<Route>, String> {
    let mut tags = tags.clone();
    let name = tags.remove("name");
    let route = |table, test| Route { table, test, name: name.clone() };
    let all = || Test::Tags(tags.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
    let without = |key: &str| {
        let mut rest = tags.clone();
        rest.remove(key);
        rest
    };
    if tags.is_empty() {
        return Err(format!("a name alone can't be searched for; add the kind of feature. {ELSEWHERE}"));
    }

    // A bridge of a special kind keeps its tags in the infrastructure table.
    if let Some(Some(kind)) = tags.get("bridge")
        && ["aqueduct", "boardwalk", "cantilever", "covered", "movable", "trestle", "viaduct"]
            .contains(&kind.as_str())
    {
        let tables: &[Table] = if kind == "aqueduct" { &[Infrastructure, Water] } else { &[Infrastructure] };
        return Ok(tables.iter().map(|t| route(*t, all())).collect());
    }

    // Lines of the transportation table.
    let main = tags.get("highway").map(|v| ("highway", road(v.as_deref())));
    let main = main.or_else(|| tags.get("railway").map(|v| ("railway", railway(v.as_deref()))));
    if let Some((key, Some(found))) = main {
        let mut out = vec![route(Table::Segment, way(found, &without(key))?)];
        if tags.get("highway").is_some_and(|v| v.as_deref() == Some("pedestrian")) {
            // Squares and the like are areas, not segments.
            out.extend([Infrastructure, LandUse].map(|t| route(t, all())));
        }
        return Ok(out);
    }
    if tags.get("route").is_some_and(|v| v.as_deref() == Some("ferry")) {
        let ferry = Way { subtypes: vec!["water"], ..Way::default() };
        return Ok(vec![route(Table::Segment, way(ferry, &without("route"))?)]);
    }
    if tags.keys().all(|k| k == "bridge" || k == "tunnel") {
        let any = Way { subtypes: vec!["road", "rail"], ..Way::default() };
        return Ok(vec![route(Table::Segment, way(any, &tags)?)]);
    }

    // The base tables, by the tag that leaves the fewest of them to read.
    let found = tags.iter().map(|(k, v)| base(k, v.as_deref())).filter(|t| !t.is_empty());
    if let Some(tables) = found.min_by_key(Vec::len) {
        let mut out: Vec<Route> = tables.into_iter().map(|t| route(t, all())).collect();
        // Wide rivers are mapped as an area too, with other tags.
        if let Some(Some(kind)) = tags.get("waterway")
            && ["river", "canal", "stream"].contains(&kind.as_str())
        {
            let mut area = without("waterway");
            area.insert("natural".to_owned(), Some("water".to_owned()));
            area.insert("water".to_owned(), Some(kind.clone()));
            out.push(route(Water, Test::Tags(area.into_iter().collect())));
        }
        return Ok(out);
    }

    if let Some(kind) = tags.get("building") {
        if let Some(extra) = tags.keys().find(|k| *k != "building") {
            return Err(format!("Overture keeps no {extra} of buildings; {ELSEWHERE}"));
        }
        match kind.as_deref() {
            None | Some("yes") => return Ok(vec![route(Table::Building, Test::Building(None))]),
            Some(kind) if listed(BUILDINGS).any(|b| b == kind) => {
                return Ok(vec![route(Table::Building, Test::Building(Some(kind.to_owned())))]);
            }
            Some(_) => {}
        }
    }

    let place = |k: &str, v: &str| PLACES.iter().find(|(pk, pv, _)| *pk == k && *pv == v);
    for (key, value) in &tags {
        let Some((.., categories)) = value.as_deref().and_then(|v| place(key, v)) else { continue };
        let mut categories = *categories;
        for (extra, value) in without(key) {
            let religion = RELIGIONS.iter().find(|(r, _)| extra == "religion" && value.as_deref() == Some(r));
            categories = religion
                .map(|(_, c)| *c)
                .ok_or_else(|| format!("Overture keeps no {extra} of its places; {ELSEWHERE}"))?;
        }
        return Ok(vec![route(Table::Place, Test::Category(categories))]);
    }

    let (key, value) = tags.iter().find(|(k, _)| !known(k).is_empty()).or(tags.iter().next()).ok_or("")?;
    let known = known(key);
    if known.is_empty() {
        return Err(format!("Overture can't be searched by {key}; {ELSEWHERE}"));
    }
    Err(format!(
        "Overture has no {} to search for; it has {key}={}. {ELSEWHERE}",
        text(key, value.as_deref()),
        known.join(", ")
    ))
}

/// Whether finding nothing near a place says that nothing is there. Not for Overture's own places, nor
/// for "any value" of a key, of which it holds the kinds it knows.
pub fn complete(tags: &Tags, routes: &[Route]) -> bool {
    let sure = |r: &Route| match &r.test {
        Test::Category(_) => false,
        Test::Tags(_) => !tags.iter().any(|(k, v)| v.is_none() && !base(k, None).is_empty()),
        Test::Way(_) | Test::Building(_) => true,
    };
    routes.iter().all(sure)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v != "*").then(|| (*v).to_owned()))).collect()
    }

    fn tables(pairs: &[(&str, &str)]) -> Vec<Table> {
        routes(&tags(pairs)).unwrap().into_iter().map(|r| r.table).collect()
    }

    fn found_way(pairs: &[(&str, &str)]) -> Way {
        match routes(&tags(pairs)).unwrap().remove(0).test {
            Test::Way(way) => way,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn geo029_tags_lead_to_the_tables_that_hold_them() {
        assert_eq!(tables(&[("waterway", "river")]), [Water, Water]);
        assert_eq!(tables(&[("power", "tower"), ("material", "wood")]), [Infrastructure]);
        assert_eq!(tables(&[("amenity", "school")]), [Infrastructure, LandUse]);
        assert_eq!(tables(&[("natural", "wood")]), [Land]);
        assert_eq!(tables(&[("man_made", "water_tower"), ("building", "yes")]), [Infrastructure]);
        assert_eq!(tables(&[("building", "church")]), [Table::Building]);
        assert_eq!(tables(&[("amenity", "place_of_worship")]), [Table::Place]);
        assert_eq!(tables(&[("highway", "bus_stop")]), [Infrastructure]);
        assert_eq!(tables(&[("highway", "pedestrian")]), [Table::Segment, Infrastructure, LandUse]);
        assert_eq!(tables(&[("railway", "station")]), [Infrastructure]);
        assert_eq!(tables(&[("bridge", "viaduct"), ("railway", "rail")]), [Infrastructure]);
    }

    #[test]
    fn geo029_ways_turn_their_tags_into_classes_and_flags() {
        let way = found_way(&[("railway", "rail"), ("bridge", "yes")]);
        assert_eq!(way.classes, ["standard_gauge", "unknown"]);
        assert_eq!((way.flag, way.without), (Some("is_bridge"), IDLE));
        let way = found_way(&[("highway", "motorway_link")]);
        assert_eq!((way.classes, way.subclass), (vec!["motorway"], Some("link")));
        assert_eq!(found_way(&[("highway", "service"), ("service", "alley")]).subclass, Some("alley"));
        assert_eq!(found_way(&[("bridge", "*")]).subtypes, ["road", "rail"]);
        assert_eq!(found_way(&[("route", "ferry")]).subtypes, ["water"]);
        assert_eq!(found_way(&[("railway", "abandoned")]).flag, Some("is_abandoned"));
    }

    #[test]
    fn geo029_a_tag_overture_lacks_is_refused_with_what_it_has() {
        let refused = |pairs| routes(&tags(pairs)).unwrap_err();
        assert!(refused(&[("man_made", "windmill")]).contains("water_tower"));
        assert!(refused(&[("highway", "primary"), ("surface", "gravel")]).contains("surface=gravel"));
        assert!(refused(&[("natural", "coastline")]).contains("geo_overpass"));
        assert!(refused(&[("cuisine", "pizza")]).contains("can't be searched by cuisine"));
        assert!(refused(&[("name", "Rhein")]).contains("a name alone"));
        assert!(refused(&[("amenity", "restaurant"), ("cuisine", "pizza")]).contains("cuisine"));
        assert!(refused(&[("building", "church"), ("height", "20")]).contains("height"));
    }

    #[test]
    fn geo029_only_a_full_answer_may_rule_places_out() {
        let sure = |pairs: &[(&str, &str)]| {
            let tags = tags(pairs);
            complete(&tags, &routes(&tags).unwrap())
        };
        assert!(sure(&[("railway", "rail"), ("bridge", "yes")]));
        assert!(sure(&[("waterway", "river"), ("name", "*")]));
        assert!(sure(&[("power", "generator"), ("generator:source", "wind")]));
        assert!(!sure(&[("man_made", "*")]));
        assert!(!sure(&[("tourism", "hotel")]));
    }
}
