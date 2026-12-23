//! Each service's answer as a [`VehicleRecord`] (pure). A field that isn't there, or has another shape
//! than documented, is left out.

use quick_xml::escape::unescape;
use serde_json::{Map, Value, json};
use time::OffsetDateTime;

use crate::record::VehicleRecord;

/// A text or number, spaces collapsed; `None` for empty ones and the ways to say "none".
fn plain(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(s) => s.split_whitespace().collect::<Vec<_>>().join(" "),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let none = ["", "n/a", "n.v.t.", "null", "unknown", "not available", "niet geregistreerd", "-", "--"];
    (!none.contains(&text.to_lowercase().as_str())).then_some(text)
}

fn at(value: &Value, pointer: &str) -> Option<String> {
    plain(value.pointer(pointer)?)
}

/// `2020-07-09` of `2020-07-09`, `2020-07-09T00:00:00.000`, `20200709` and `09.07.2020`; `2020-07` as
/// it is, and of `2020-7`.
pub fn day(text: &str) -> Option<String> {
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    if digits(text, 8) {
        return Some(format!("{}-{}-{}", &text[..4], &text[4..6], &text[6..]));
    }
    let date = text.split(['T', ' ']).next()?;
    if let [d, m, y] = date.split('.').collect::<Vec<_>>()[..] {
        return (digits(d, 2) && digits(m, 2) && digits(y, 4)).then(|| format!("{y}-{m}-{d}"));
    }
    match date.split('-').collect::<Vec<_>>()[..] {
        [y, m, d] if digits(y, 4) && digits(m, 2) && digits(d, 2) => Some(date.to_owned()),
        [y, m] if digits(y, 4) && (digits(m, 1) || digits(m, 2)) => Some(format!("{y}-{m:0>2}")),
        _ => None,
    }
}

fn day_at(value: &Value, pointer: &str) -> Option<String> {
    day(&at(value, pointer)?)
}

/// A Unix time, which CarJam gives as a number or as text.
fn unix_day(value: &Value, pointer: &str) -> Option<String> {
    let seconds: i64 = at(value, pointer)?.parse().ok()?;
    let at = OffsetDateTime::from_unix_timestamp(seconds).ok().filter(|_| seconds != 0)?.date();
    Some(format!("{:04}-{:02}-{:02}", at.year(), u8::from(at.month()), at.day()))
}

/// The Netherlands: the vehicle's row and those of its fuels. `None` for a plate without a row.
pub fn rdw(vehicles: &Value, fuels: &Value) -> Option<VehicleRecord> {
    let v = vehicles.get(0)?;
    let fuels: Vec<String> =
        fuels.as_array().into_iter().flatten().filter_map(|f| at(f, "/brandstof_omschrijving")).collect();
    let mut out = VehicleRecord {
        make: at(v, "/merk"),
        model: at(v, "/handelsbenaming"),
        colour: at(v, "/eerste_kleur"),
        vehicle_type: at(v, "/voertuigsoort"),
        body: at(v, "/inrichting"),
        fuel: (!fuels.is_empty()).then(|| fuels.join(" / ")),
        engine_size: at(v, "/cilinderinhoud"),
        first_registered: day_at(v, "/datum_eerste_toelating"),
        inspection_until: day_at(v, "/vervaldatum_apk"),
        ..VehicleRecord::default()
    };
    out.year = out.first_registered.as_ref().map(|d| d[..4].to_owned());
    out.detail("Seats", at(v, "/aantal_zitplaatsen"));
    out.detail("Insured", at(v, "/wam_verzekerd"));
    out.detail("Registered to its present keeper on", day_at(v, "/datum_tenaamstelling"));
    out.detail("Open recall", at(v, "/openstaande_terugroepactie_indicator"));
    out.detail("Exported", at(v, "/export_indicator"));
    out.detail("Taxi", at(v, "/taxi_indicator"));
    Some(out)
}

/// Israel's register of private and light commercial vehicles.
pub fn gov_il(answer: &Value) -> Option<VehicleRecord> {
    let v = answer.pointer("/result/records/0")?;
    let mut out = VehicleRecord {
        make: at(v, "/tozeret_nm"),
        model: at(v, "/kinuy_mishari").or_else(|| at(v, "/degem_nm")),
        variant: at(v, "/ramat_gimur"),
        year: at(v, "/shnat_yitzur"),
        colour: at(v, "/tzeva_rechev"),
        fuel: at(v, "/sug_delek_nm"),
        vin: at(v, "/misgeret"),
        first_registered: day_at(v, "/moed_aliya_lakvish"),
        inspection_until: day_at(v, "/tokef_dt"),
        ..VehicleRecord::default()
    };
    out.detail("Kind of ownership", at(v, "/baalut"));
    out.detail("Last inspected", day_at(v, "/mivchan_acharon_dt"));
    out.detail("Engine model", at(v, "/degem_manoa"));
    Some(out)
}

pub fn opencar_gr(v: &Value) -> VehicleRecord {
    let mut out = VehicleRecord {
        make: at(v, "/make"),
        model: at(v, "/model"),
        colour: at(v, "/color"),
        vehicle_type: at(v, "/vehicle_type"),
        engine_size: at(v, "/engine_cc"),
        vin: at(v, "/chassis_number"),
        first_registered: day_at(v, "/first_registration_abroad_date")
            .or_else(|| day_at(v, "/first_registration_date")),
        status: at(v, "/vehicle_status"),
        inspection_until: day_at(v, "/kteo_next_due"),
        ..VehicleRecord::default()
    };
    out.year = out.first_registered.as_ref().map(|d| d[..4].to_owned());
    out.detail("Use", at(v, "/usage_type"));
    out.detail("Insured", at(v, "/is_insured"));
    out.detail("First registered in Greece", day_at(v, "/first_registration_date"));
    out.detail("Last inspected", day_at(v, "/kteo_inspection_date"));
    out.detail("Odometer (km)", at(v, "/odometer_km"));
    out
}

pub fn dvla(v: &Value) -> VehicleRecord {
    let mut out = VehicleRecord {
        make: at(v, "/make"),
        year: at(v, "/yearOfManufacture"),
        colour: at(v, "/colour"),
        fuel: at(v, "/fuelType"),
        engine_size: at(v, "/engineCapacity"),
        first_registered: day_at(v, "/monthOfFirstRegistration"),
        inspection_until: day_at(v, "/motExpiryDate"),
        ..VehicleRecord::default()
    };
    out.detail("Tax", at(v, "/taxStatus"));
    out.detail("Tax due", day_at(v, "/taxDueDate"));
    out.detail("MOT", at(v, "/motStatus"));
    out.detail("Wheels and axles", at(v, "/wheelplan"));
    out.detail("Last registration document issued", day_at(v, "/dateOfLastV5CIssued"));
    if v.get("markedForExport") == Some(&Value::Bool(true)) {
        out.detail("Exported", Some("Yes".to_owned()));
    }
    out
}

pub fn vegvesen(answer: &Value) -> Option<VehicleRecord> {
    let v = answer.pointer("/kjoretoydataListe/0")?;
    let approval = v.pointer("/godkjenning/tekniskGodkjenning").unwrap_or(&Value::Null);
    let data = approval.pointer("/tekniskeData").unwrap_or(&Value::Null);
    let mut out = VehicleRecord {
        make: at(data, "/generelt/merke/0/merke"),
        model: at(data, "/generelt/handelsbetegnelse/0"),
        colour: at(data, "/karosseriOgLasteplan/rFarge/0/kodeNavn"),
        vehicle_type: at(approval, "/kjoretoyklassifisering/beskrivelse"),
        fuel: at(data, "/miljodata/miljoOgdrivstoffGruppe/0/drivstoffKodeMiljodata/kodeNavn"),
        vin: at(v, "/kjoretoyId/understellsnummer"),
        first_registered: day_at(v, "/forstegangsregistrering/registrertForstegangNorgeDato"),
        status: at(v, "/registrering/registreringsstatus/kodeBeskrivelse"),
        inspection_until: day_at(v, "/periodiskKjoretoyKontroll/kontrollfrist"),
        ..VehicleRecord::default()
    };
    out.detail("Seats", at(data, "/persontall/sitteplasserTotalt"));
    out.detail("Last inspected", day_at(v, "/periodiskKjoretoyKontroll/sistGodkjent"));
    Some(out)
}

pub fn motorapi(v: &Value) -> VehicleRecord {
    let mut out = VehicleRecord {
        make: at(v, "/make"),
        model: at(v, "/model"),
        variant: at(v, "/variant"),
        year: at(v, "/model_year"),
        colour: at(v, "/body/colour"),
        vehicle_type: at(v, "/vehicle_type"),
        body: at(v, "/body/type"),
        fuel: at(v, "/engine/fuel_type"),
        engine_size: at(v, "/engine/displacement_cc"),
        vin: at(v, "/vin"),
        first_registered: day_at(v, "/registration/first_registration_date"),
        status: at(v, "/status"),
        inspection_until: day_at(v, "/inspection/next_inspection_date"),
        ..VehicleRecord::default()
    };
    out.detail("Use", at(v, "/registration/use"));
    out.detail("Powertrain", at(v, "/engine/powertrain"));
    out.detail("Last inspected", day_at(v, "/inspection/date"));
    out.detail("Inspection result", at(v, "/inspection/result"));
    out.detail("Odometer (km)", at(v, "/inspection/mileage_km"));
    out
}

/// The fields named in `keep`, where they are plain values.
fn only(answer: &Value, keep: &[&str]) -> Map<String, Value> {
    let known =
        |key: &&str| Some(((*key).to_owned(), answer.get(*key).filter(|v| plain(v).is_some())?.clone()));
    keep.iter().filter_map(known).collect()
}

/// What is kept of a Ukrainian answer: the vehicle and its last registration. Left out are the site's
/// user comments and where the vehicle's keepers registered it.
pub fn baza_gai_kept(answer: &Value) -> Value {
    let mut kept = only(answer, &["digits", "vin", "vendor", "model", "model_year"]);
    kept.extend(
        answer.get("is_stolen").filter(|v| v.is_boolean()).map(|v| ("is_stolen".to_owned(), v.clone())),
    );
    let region = answer.pointer("/region/name_ua").or_else(|| answer.pointer("/region/name"));
    kept.extend(region.filter(|v| v.is_string()).map(|v| ("region".to_owned(), v.clone())));
    let operations = answer.get("operations").and_then(Value::as_array);
    let last = operations.and_then(|all| {
        all.iter().find(|o| o.get("is_last") == Some(&Value::Bool(true))).or_else(|| all.first())
    });
    if let Some(last) = last {
        let mut own = only(last, &["registered_at", "displacement"]);
        for name in ["color", "kind", "operation"] {
            own.extend(at(last, &format!("/{name}/ua")).map(|v| (name.to_owned(), json!(v))));
        }
        kept.insert("last_registration".to_owned(), Value::Object(own));
    }
    Value::Object(kept)
}

pub fn baza_gai(v: &Value) -> VehicleRecord {
    let mut out = VehicleRecord {
        make: at(v, "/vendor"),
        model: at(v, "/model"),
        year: at(v, "/model_year"),
        colour: at(v, "/last_registration/color"),
        vehicle_type: at(v, "/last_registration/kind"),
        engine_size: at(v, "/last_registration/displacement"),
        // Partly hidden (`WBA7########57838`) unless the plan shows it.
        vin: at(v, "/vin").filter(|vin| !vin.contains('#')),
        region: at(v, "/region"),
        reported_stolen: v.get("is_stolen").and_then(Value::as_bool),
        ..VehicleRecord::default()
    };
    out.detail("Last registration", day_at(v, "/last_registration/registered_at"));
    out.detail("Last registration was", at(v, "/last_registration/operation"));
    out
}

/// What is kept of a New Zealand answer. Left out: where the keeper is registered (`tla`, `postcode`)
/// and how many there were.
pub fn carjam_kept(answer: &Value) -> Value {
    Value::Object(only(
        answer,
        &[
            "plate",
            "year_of_manufacture",
            "make",
            "model",
            "submodel",
            "vin",
            "chassis",
            "cc_rating",
            "main_colour",
            "second_colour",
            "body_style",
            "vehicle_type",
            "reported_stolen",
            "country_of_origin",
            "date_of_first_registration_in_nz",
            "no_of_seats",
            "fuel_type",
            "previous_country_of_registration",
            "result_of_latest_wof_inspection",
            "expiry_date_of_last_successful_wof",
            "latest_odometer_reading",
            "licence_expiry_date",
            "transmission",
            "transmission_type",
        ],
    ))
}

pub fn carjam(v: &Value) -> VehicleRecord {
    let mut out = VehicleRecord {
        make: at(v, "/make"),
        model: at(v, "/model"),
        variant: at(v, "/submodel"),
        year: at(v, "/year_of_manufacture"),
        colour: at(v, "/main_colour"),
        body: at(v, "/body_style"),
        engine_size: at(v, "/cc_rating"),
        vin: at(v, "/vin").or_else(|| at(v, "/chassis")),
        first_registered: unix_day(v, "/date_of_first_registration_in_nz"),
        inspection_until: unix_day(v, "/expiry_date_of_last_successful_wof"),
        reported_stolen: match at(v, "/reported_stolen").as_deref() {
            Some("Y") => Some(true),
            Some("N") => Some(false),
            _ => None,
        },
        ..VehicleRecord::default()
    };
    out.detail("Second colour", at(v, "/second_colour"));
    out.detail("Licence expiry", unix_day(v, "/licence_expiry_date"));
    out.detail("Country of origin", at(v, "/country_of_origin"));
    out.detail("Seats", at(v, "/no_of_seats"));
    out.detail("Transmission", at(v, "/transmission"));
    out.detail("Latest odometer reading", at(v, "/latest_odometer_reading"));
    out
}

pub fn carsxe_kept(answer: &Value) -> Value {
    Value::Object(only(
        answer,
        &[
            "description",
            "make",
            "model",
            "trim",
            "vin",
            "year",
            "registration_year",
            "style",
            "body_style",
            "color",
            "engine",
            "engine_size",
            "fuel_type",
            "drive_type",
            "transmission",
            "assembly",
        ],
    ))
}

pub fn carsxe(v: &Value) -> VehicleRecord {
    let mut out = VehicleRecord {
        make: at(v, "/make"),
        model: at(v, "/model").or_else(|| at(v, "/description")),
        variant: at(v, "/trim"),
        year: at(v, "/year").or_else(|| at(v, "/registration_year")),
        colour: at(v, "/color"),
        body: at(v, "/body_style").or_else(|| at(v, "/style")),
        fuel: at(v, "/fuel_type"),
        engine_size: at(v, "/engine_size").or_else(|| at(v, "/engine")),
        vin: at(v, "/vin"),
        ..VehicleRecord::default()
    };
    out.detail("Drive", at(v, "/drive_type"));
    out.detail("Transmission", at(v, "/transmission"));
    out.detail("Assembled in", at(v, "/assembly"));
    out
}

/// RegCheck's operation for a country.
pub fn regcheck_operation(country: &str) -> Option<&'static str> {
    Some(match country {
        "AE" => "CheckUAE",
        "AR" => "CheckArgentina",
        "AU" => "CheckAustralia",
        "BE" => "CheckBelgium",
        "BO" => "CheckBolivia",
        "BR" => "CheckBrazil",
        "CA" => "CheckCanada",
        "CH" => "CheckSwitzerland",
        "CO" => "CheckColombia",
        "CY" => "CheckCyprus",
        "CZ" => "CheckCzechRepublic",
        "DK" => "CheckDenmark",
        "EC" => "CheckEcuador",
        "EE" => "CheckEstonia",
        "ES" => "CheckSpain",
        "FI" => "CheckFinland",
        "FR" => "CheckFrance",
        "GB" => "Check",
        "GR" => "CheckGreece",
        "HR" => "CheckCroatia",
        "HU" => "CheckHungary",
        "ID" => "CheckIndonesia",
        "IE" => "CheckIreland",
        "IL" => "CheckIsrael",
        "IS" => "CheckIceland",
        "IT" => "CheckItaly",
        "LB" => "CheckLebanon",
        "LT" => "CheckLithuania",
        "LV" => "CheckLatvia",
        "MT" => "CheckMalta",
        "MX" => "CheckMexico",
        "MY" => "CheckMalaysia",
        "NG" => "CheckNigeria",
        "NL" => "CheckNetherlands",
        "NO" => "CheckNorway",
        "NZ" => "CheckNewZealand",
        "OM" => "CheckOman",
        "PL" => "CheckPoland",
        "PT" => "CheckPortugal",
        "RO" => "CheckRomania",
        "RU" => "CheckRussia",
        "SE" => "CheckSweden",
        "SG" => "CheckSingapore",
        "SI" => "CheckSlovenia",
        "SK" => "CheckSlovakia",
        "TN" => "CheckTunisia",
        "TW" => "CheckTaiwan",
        "UA" => "CheckUkraine",
        "US" => "CheckUSA",
        "ZA" => "CheckSouthAfrica",
        _ => return None,
    })
}

/// The JSON inside RegCheck's XML answer; `None` when it holds none.
pub fn regcheck_json(xml: &str) -> Result<Option<Value>, String> {
    let Some((_, rest)) = xml.split_once("<vehicleJson>") else { return Ok(None) };
    let (text, _) = rest.split_once("</vehicleJson>").ok_or("vehicleJson has no end")?;
    let text = unescape(text).map_err(|e| e.to_string())?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    Ok(value.is_object().then_some(value))
}

/// What is kept of RegCheck's answer, whose fields differ by country: those named here, each as a
/// plain value. It gives most as `{"CurrentTextValue": …}`.
pub fn regcheck_kept(answer: &Value) -> Value {
    const KEEP: [&str; 34] = [
        "Description",
        "RegistrationYear",
        "Year",
        "MakeDescription",
        "CarMake",
        "Make",
        "ModelDescription",
        "CarModel",
        "Model",
        "Variant",
        "Version",
        "EngineSize",
        "Engine",
        "EngineCC",
        "Power",
        "FuelType",
        "Fuel",
        "Colour",
        "Color",
        "Body",
        "BodyStyle",
        "VehicleType",
        "Type",
        "WheelPlan",
        "Transmission",
        "NumberOfDoors",
        "NumberOfSeats",
        "VehicleIdentificationNumber",
        "VechileIdentificationNumber",
        "VIN",
        "Vin",
        "RegistrationDate",
        "Region",
        "Stolen",
    ];
    let value = |key: &str| {
        let value = answer.get(key)?;
        plain(value).or_else(|| at(value, "/CurrentTextValue")).or_else(|| at(value, "/CurrentValue"))
    };
    Value::Object(KEEP.iter().filter_map(|k| Some(((*k).to_owned(), json!(value(k)?)))).collect())
}

pub fn regcheck(v: &Value) -> VehicleRecord {
    let first = |keys: &[&str]| keys.iter().find_map(|k| at(v, &format!("/{k}")));
    let mut out = VehicleRecord {
        make: first(&["MakeDescription", "CarMake", "Make"]),
        model: first(&["ModelDescription", "CarModel", "Model", "Description"]),
        variant: first(&["Variant", "Version"]),
        year: first(&["RegistrationYear", "Year"]),
        colour: first(&["Colour", "Color"]),
        vehicle_type: first(&["VehicleType", "Type"]),
        body: first(&["Body", "BodyStyle"]),
        fuel: first(&["FuelType", "Fuel"]),
        engine_size: first(&["EngineSize", "EngineCC", "Engine"]),
        vin: first(&["VehicleIdentificationNumber", "VechileIdentificationNumber", "VIN", "Vin"]),
        region: first(&["Region"]),
        ..VehicleRecord::default()
    };
    // Day and month change places between countries, so only a date that can't be misread is one.
    out.first_registered = first(&["RegistrationDate"]).and_then(|d| day(&d));
    if out.first_registered.is_none() {
        out.detail("Registered", first(&["RegistrationDate"]));
    }
    out.detail("Doors", first(&["NumberOfDoors"]));
    out.detail("Seats", first(&["NumberOfSeats"]));
    out.detail("Transmission", first(&["Transmission"]));
    out.detail("Power", first(&["Power"]));
    out.detail("Wheels and axles", first(&["WheelPlan"]));
    out
}

/// The Cyrillic letters of a Ukrainian plate, which RegCheck wants for that country.
pub fn cyrillic(plate: &str) -> String {
    let letter = |c: char| match c {
        'A' => 'А',
        'B' => 'В',
        'C' => 'С',
        'E' => 'Е',
        'H' => 'Н',
        'I' => 'І',
        'K' => 'К',
        'M' => 'М',
        'O' => 'О',
        'P' => 'Р',
        'T' => 'Т',
        'X' => 'Х',
        other => other,
    };
    plate.chars().map(letter).collect()
}
