//! Number plates (INV-012): how one is written, how a clue names one, and the services that look a
//! plate up, by country.
//!
//! It is here because three crates need the same list: the adapter `inv_plate` asks the services, the
//! job runner hands it the keys entered in Settings, and the API lists the services in Settings and
//! suggests the ones that fit a plate an investigation found.

use serde_json::{Map, Value};

/// A service that says which vehicle has a plate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlateService {
    /// The name in results, routes and settings.
    pub id: &'static str,
    pub title: &'static str,
    /// The country's own register or registration authority, not a company that resells data.
    pub official: bool,
    /// ISO 3166-1 alpha-2, upper case.
    pub countries: &'static [&'static str],
    /// What an answer says, for the operator.
    pub returns: &'static str,
    /// What a key costs, for the operator.
    pub terms: &'static str,
    /// Where to read about the service and get a key.
    pub url: &'static str,
    /// The field of `inv_plate`'s `[config]` that holds its key; `None` when it needs none.
    pub key: Option<&'static str>,
}

/// Every service, in the order they are asked: a country's own register first.
pub const SERVICES: [PlateService; 10] = [
    PlateService {
        id: "rdw",
        title: "RDW open data",
        official: true,
        countries: &["NL"],
        returns: "Make, model, colour, body, fuel, first registration, inspection expiry, insurance and open recalls",
        terms: "Free, no key",
        url: "https://opendata.rdw.nl/",
        key: None,
    },
    PlateService {
        id: "gov_il",
        title: "Israel's vehicle register (data.gov.il)",
        official: true,
        countries: &["IL"],
        returns: "Make, model, year, colour, fuel, chassis number, last inspection and licence expiry",
        terms: "Free, no key",
        url: "https://data.gov.il/",
        key: None,
    },
    PlateService {
        id: "opencar_gr",
        title: "Greece's OpenCar (data.gov.gr)",
        official: true,
        countries: &["GR"],
        returns: "Make, model, colour, engine, chassis number, first registration, inspection, insurance and status",
        terms: "Free, no key",
        url: "https://opencar.data.gov.gr/",
        key: None,
    },
    PlateService {
        id: "dvla",
        title: "DVLA Vehicle Enquiry Service",
        official: true,
        countries: &["GB"],
        returns: "Make, colour, year, engine size, fuel, tax and MOT status with their dates",
        terms: "Free key, on application",
        url: "https://developer-portal.driver-vehicle-licensing.api.gov.uk/",
        key: Some("dvla_api_key"),
    },
    PlateService {
        id: "vegvesen",
        title: "Statens vegvesen",
        official: true,
        countries: &["NO"],
        returns: "Make, model, colour, fuel, chassis number, registration status and next inspection",
        terms: "Free key, on application",
        url: "https://www.vegvesen.no/kjoretoy/kjop-og-salg/kjoretoyopplysninger/api-er-for-tekniske-kjoretoyopplysninger/api-for-tekniske-kjoretoyopplysninger/",
        key: Some("vegvesen_api_key"),
    },
    PlateService {
        id: "motorapi",
        title: "MotorAPI",
        official: false,
        countries: &["DK"],
        returns: "Make, model, variant, year, colour, fuel, chassis number, status and inspections",
        terms: "Free for 100 lookups a day, more on a paid plan",
        url: "https://motorapi.dk/",
        key: Some("motorapi_token"),
    },
    PlateService {
        id: "baza_gai",
        title: "baza-gai.com.ua",
        official: false,
        countries: &["UA"],
        returns: "Make, model, year, colour, region, last registration and whether it is reported stolen",
        terms: "Free for 1,000 lookups a month, more on a paid plan",
        url: "https://baza-gai.com.ua/api",
        key: Some("baza_gai_api_key"),
    },
    PlateService {
        id: "carjam",
        title: "CarJam",
        official: false,
        countries: &["NZ"],
        returns: "Make, model, year, colour, body, chassis number, warrant and licence expiry, reported stolen",
        terms: "Paid by lookup",
        url: "https://www.carjam.co.nz/",
        key: Some("carjam_api_key"),
    },
    PlateService {
        id: "carsxe",
        title: "CarsXE",
        official: false,
        countries: &[
            "AE", "AL", "AR", "AU", "BO", "BR", "CA", "CH", "CL", "CN", "CO", "CR", "CY", "CZ", "DE", "DK",
            "EC", "EE", "ES", "FI", "GB", "GR", "HR", "HU", "IE", "IL", "IM", "IN", "IS", "IT", "KZ", "LK",
            "LT", "LV", "MT", "MX", "MY", "NG", "NL", "NO", "NZ", "OM", "PE", "PK", "PL", "PT", "RO", "RU",
            "SE", "SG", "SI", "SK", "TN", "TW", "UA", "US", "ZA",
        ],
        returns: "Make, model, year, colour, body, engine and often the chassis number; it varies by country",
        terms: "Paid, with a trial",
        url: "https://api.carsxe.com/",
        key: Some("carsxe_api_key"),
    },
    PlateService {
        id: "regcheck",
        title: "RegCheck",
        official: false,
        // Not the countries whose answers name the vehicle's keeper: AL, CL, CN, CR, IN, LK, PE, PK.
        countries: &[
            "AE", "AR", "AU", "BE", "BO", "BR", "CA", "CH", "CO", "CY", "CZ", "DK", "EC", "EE", "ES", "FI",
            "FR", "GB", "GR", "HR", "HU", "ID", "IE", "IL", "IS", "IT", "LB", "LT", "LV", "MT", "MX", "MY",
            "NG", "NL", "NO", "NZ", "OM", "PL", "PT", "RO", "RU", "SE", "SG", "SI", "SK", "TN", "TW", "UA",
            "US", "ZA",
        ],
        returns: "Make, model, year and more, such as engine, fuel or chassis number; it varies by country",
        terms: "Paid by lookup, 10 free to try. The key is your account's username",
        url: "https://www.regcheck.org.uk/",
        key: Some("regcheck_api_key"),
    },
];

/// Countries whose plates are given out by a state or province, which has to be named with the plate.
pub const COUNTRIES_WITH_STATES: [&str; 4] = ["AU", "CA", "PK", "US"];

/// What a stored key's name starts with (`secret:plate_dvla`).
const SECRET_PREFIX: &str = "plate_";

pub fn service(id: &str) -> Option<&'static PlateService> {
    SERVICES.iter().find(|s| s.id == id)
}

/// The services that know a country's plates, in the order they are asked.
pub fn services_for(country: &str) -> impl Iterator<Item = &'static PlateService> {
    SERVICES.iter().filter(move |s| s.countries.contains(&country))
}

impl PlateService {
    /// The name its key is stored under in the vault.
    pub fn secret_name(&self) -> String {
        format!("{SECRET_PREFIX}{}", self.id)
    }

    /// The environment variable that sets its key.
    pub fn env_name(&self) -> Option<String> {
        self.key.map(|key| format!("HEIMDALL_ADAPTER__INV_PLATE__{}", key.to_uppercase()))
    }
}

/// `GB` for `gb` and `UK`; `None` for what isn't two letters.
pub fn country_code(text: &str) -> Option<String> {
    let code = text.trim().to_uppercase();
    (code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase()))
        .then(|| if code == "UK" { "GB".to_owned() } else { code })
}

/// The Latin letter a Cyrillic or Greek one on a plate looks like. Plates of Ukraine, Russia and Greece
/// use only letters that both alphabets have, and the services want them in Latin.
fn latin(c: char) -> char {
    match c {
        'А' | 'Α' => 'A',
        'В' | 'Β' => 'B',
        'С' => 'C',
        'Е' | 'Ε' => 'E',
        'Н' | 'Η' => 'H',
        'І' | 'Ι' => 'I',
        'К' | 'Κ' => 'K',
        'М' | 'Μ' => 'M',
        'Ν' => 'N',
        'О' | 'Ο' => 'O',
        'Р' | 'Ρ' => 'P',
        'Т' | 'Τ' => 'T',
        'У' | 'Υ' => 'Y',
        'Х' | 'Χ' => 'X',
        'Ζ' => 'Z',
        other => other,
    }
}

/// A plate's letters and digits, upper case and without spaces, hyphens or dots: `ab12 cde` is
/// `AB12CDE`. `None` without any.
pub fn normalize(text: &str) -> Option<String> {
    let plate: String =
        text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_uppercase).map(latin).collect();
    (!plate.is_empty()).then_some(plate)
}

/// Longest plate read, in letters and digits. The longest in use have 10 (India's `MH12AB1234`).
pub const MAX_PLATE: usize = 12;

/// A plate an investigation read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenPlate {
    /// As [`normalize`] writes it, with `?` for each character that couldn't be read.
    pub plate: String,
    /// The countries it can be from, as far as the clue says; empty when it doesn't.
    pub countries: Vec<String>,
}

impl SeenPlate {
    /// Whether every character was read, so that it can be looked up.
    pub fn complete(&self) -> bool {
        !self.plate.contains('?')
    }
}

/// The marks readers put for a character they can't make out.
fn is_gap(c: char) -> bool {
    matches!(c, '?' | '*' | '_' | '#' | '□' | '�')
}

fn is_joint(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '–' | '·' | '•' | '.' | ':' | '/')
}

/// The whole text as a plate, when it is nothing else.
fn whole(text: &str) -> Option<String> {
    let text = text.trim().trim_matches(|c| matches!(c, '"' | '\'' | '“' | '”' | '«' | '»' | '`'));
    if !text.chars().all(|c| c.is_alphanumeric() || is_gap(c) || is_joint(c)) {
        return None;
    }
    let plate: String = text
        .chars()
        .filter(|c| !is_joint(*c))
        .flat_map(char::to_uppercase)
        .map(|c| if is_gap(c) { '?' } else { latin(c) })
        .collect();
    let read = plate.chars().filter(|c| *c != '?').count();
    let known = plate.chars().any(|c| c.is_numeric()) || plate.contains('?');
    (read >= 2 && known && plate.chars().count() <= MAX_PLATE).then_some(plate)
}

/// The first run of words in a sentence that is written like a plate: capitals and digits, both of
/// them. `a van with the plate AB12 CDE` gives `AB12CDE`.
fn within(text: &str) -> Option<String> {
    let plain = |c: char| (c.is_alphanumeric() && !c.is_lowercase()) || is_gap(c) || matches!(c, '-' | '·');
    let edge = |c: char| !(c.is_alphanumeric() || is_gap(c));
    let mut runs: Vec<Vec<&str>> = vec![Vec::new()];
    for word in text.split_whitespace() {
        let ends = word.ends_with([',', '.', ';', ':', ')', '"', '”']);
        let bare = word.trim_matches(edge);
        // `I` and `A` are words more often than parts of a plate.
        if !bare.is_empty() && bare.chars().all(plain) && !matches!(bare, "I" | "A") {
            if let Some(run) = runs.last_mut() {
                run.push(bare);
            }
            if ends {
                runs.push(Vec::new());
            }
        } else {
            runs.push(Vec::new());
        }
    }
    runs.iter().find_map(|run| {
        let plate = whole(&run.join(" "))?;
        let long_enough = plate.chars().count() >= 4;
        (long_enough && plate.chars().any(char::is_alphabetic)).then_some(plate)
    })
}

/// The plate a `licence_plate` clue names: from its reading, else the words it quotes, else its
/// summary. Its countries are those of its `country_in` constraint, else a country in the reading.
pub fn read_clue(value: &Map<String, Value>, summary: &str, constraints: &[Value]) -> Option<SeenPlate> {
    let text = |key: &&str| value.get(*key).and_then(Value::as_str);
    let read = ["plate", "number", "registration", "text"];
    let plate = read
        .iter()
        .filter_map(text)
        .find_map(|t| whole(t).or_else(|| within(t)))
        .or_else(|| text(&"quote").and_then(|t| whole(t).or_else(|| within(t))))
        .or_else(|| within(summary))?;
    let mut countries: Vec<String> = constraints
        .iter()
        .filter(|c| c.get("kind").and_then(Value::as_str) == Some("country_in"))
        .filter_map(|c| c.get("value").and_then(Value::as_array))
        .flatten()
        .filter_map(|c| country_code(c.as_str()?))
        .collect();
    if countries.is_empty() {
        countries.extend(text(&"country").and_then(country_code));
    }
    let mut seen = std::collections::HashSet::new();
    countries.retain(|c| seen.insert(c.clone()));
    Some(SeenPlate { plate, countries })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::HashSet;

    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    #[test]
    fn inv012_the_services_are_named_once_and_cover_countries_by_their_codes() {
        let ids: HashSet<&str> = SERVICES.iter().map(|s| s.id).collect();
        assert_eq!(ids.len(), SERVICES.len());
        for s in &SERVICES {
            let codes: HashSet<&str> = s.countries.iter().copied().collect();
            assert_eq!(codes.len(), s.countries.len(), "{}", s.id);
            assert!(s.countries.iter().all(|c| country_code(c).as_deref() == Some(*c)), "{}", s.id);
            assert!(s.url.starts_with("https://"));
        }
        let all: HashSet<&str> = SERVICES.iter().flat_map(|s| s.countries).copied().collect();
        assert_eq!(all.len(), 61);
        let british: Vec<&str> = services_for("GB").map(|s| s.id).collect();
        assert_eq!(british, ["dvla", "carsxe", "regcheck"]);
        assert_eq!(services_for("KP").count(), 0);
        let dvla = service("dvla").unwrap();
        assert_eq!(dvla.env_name().unwrap(), "HEIMDALL_ADAPTER__INV_PLATE__DVLA_API_KEY");
        assert_eq!(dvla.secret_name(), "plate_dvla");
    }

    #[test]
    fn inv012_a_plate_is_its_letters_and_digits() {
        for (text, plate) in [
            ("ab12 cde", "AB12CDE"),
            ("12-ABC-3", "12ABC3"),
            ("СА 5510 ІН", "CA5510IH"),
            ("ΙΚΥ-1234", "IKY1234"),
        ] {
            assert_eq!(normalize(text).as_deref(), Some(plate));
        }
        assert_eq!(normalize(" - "), None);
        assert_eq!((country_code("uk").as_deref(), country_code("Poland")), (Some("GB"), None));
    }

    fn read(value: Value, summary: &str, constraints: Value) -> Option<(String, Vec<String>)> {
        let seen = read_clue(value.as_object().unwrap(), summary, constraints.as_array().unwrap())?;
        Some((seen.plate, seen.countries))
    }

    #[test]
    fn inv012_a_clue_names_a_plate_and_its_countries() {
        let poland = json!([{"kind": "country_in", "value": ["pl", "PL"]}]);
        let plate = |p: &str, c: &[&str]| Some((p.to_owned(), c.iter().map(|c| (*c).to_owned()).collect()));
        assert_eq!(
            read(json!({"text": "KR 5AB12"}), "A Polish plate", poland.clone()),
            plate("KR5AB12", &["PL"])
        );
        assert_eq!(read(json!({"text": "KR 5A?1*"}), "", poland), plate("KR5A?1?", &["PL"]));
        assert_eq!(
            read(json!({"plate": "ab12cde", "country": "UK"}), "", json!([])),
            plate("AB12CDE", &["GB"])
        );
        // A case investigation quotes the sentence the plate is in.
        let quote = json!({"quote": "I saw a white van, AB12 CDE, outside the shop in 2024"});
        assert_eq!(read(quote, "", json!([])), plate("AB12CDE", &[]));
        assert_eq!(read(json!({}), "Plate reads W-1234 AB on the taxi", json!([])), plate("W1234AB", &[]));
        for nothing in ["Yellow rear plates", "A plate from the UK", "Seen in 2024", ""] {
            assert_eq!(read(json!({"text": "yellow, EU band"}), nothing, json!([])), None, "{nothing}");
        }
    }
}
