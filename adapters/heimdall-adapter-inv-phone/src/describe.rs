//! From a number to what is known of it (pure).

use heimdall_ftm::phone::{LengthProblem, Number, NumberType};
use heimdall_ftm::territory::countries;
use serde::Serialize;

use crate::PhoneInput;

/// What a run gives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PhoneNumber {
    /// The number as it was given.
    pub searched: String,
    pub e164: String,
    pub calling_code: u32,
    /// The country, as an ISO 3166 code. None when the number belongs to no country (`+800`), or when
    /// several share the calling code and none of them has such a number.
    pub country: Option<String>,
    pub country_name: Option<String>,
    /// When `country` is None: the names of the countries that share the calling code.
    pub possible_countries: Vec<String>,
    /// What the numbering plan uses such numbers for; None when the number isn't valid.
    pub line_type: Option<&'static str>,
    /// Whether the numbering plan has such numbers. It doesn't say the number is in use.
    pub valid: bool,
    /// What is wrong with a number that isn't valid.
    pub problem: Option<&'static str>,
    pub extension: Option<String>,
    /// The ways the number is written, each once, the usual ones first. Without the extension.
    pub variants: Vec<Variant>,
    /// The usual ways as one web search: `"+44 20 7946 0018" OR "020 7946 0018" OR …`.
    pub search_query: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Variant {
    pub style: &'static str,
    pub text: String,
}

/// How many of the variants, from the first, are in the search query. Engines cut long ones.
const IN_QUERY: usize = 6;

const fn line_type(kind: NumberType) -> &'static str {
    match kind {
        NumberType::FixedLine => "fixed_line",
        NumberType::Mobile => "mobile",
        NumberType::FixedLineOrMobile => "fixed_line_or_mobile",
        NumberType::TollFree => "toll_free",
        NumberType::PremiumRate => "premium_rate",
        NumberType::SharedCost => "shared_cost",
        NumberType::Voip => "voip",
        NumberType::PersonalNumber => "personal_number",
        NumberType::Pager => "pager",
        NumberType::Uan => "company_number",
        NumberType::Voicemail => "voicemail",
    }
}

const fn problem(length: Option<LengthProblem>) -> &'static str {
    match length {
        Some(LengthProblem::TooShort) => "too short",
        Some(LengthProblem::TooLong) => "too long",
        Some(LengthProblem::Invalid) => "no number of this country has this length",
        Some(LengthProblem::LocalOnly) => "too short, or its area code is missing",
        None => "the numbering plan has no such number",
    }
}

fn country_name(region: &str) -> String {
    countries().get(region.to_lowercase().as_str()).map_or_else(|| region.to_owned(), |n| (*n).to_owned())
}

/// The digits of a written number in its groups.
fn groups(written: &str) -> Vec<&str> {
    written.split(|c: char| !c.is_ascii_digit()).filter(|g| !g.is_empty()).collect()
}

/// The ways people write the number.
pub fn variants(number: &Number) -> Vec<Variant> {
    let (international, national) = (number.international(), number.national());
    let (code, digits) = (number.country_code(), number.national_number());
    let (abroad, home) = (groups(&international), groups(&national));
    let home_digits = home.concat();
    let mut out: Vec<Variant> = Vec::new();
    let mut add = |style, text: String| {
        if !out.iter().any(|v| v.text == text) {
            out.push(Variant { style, text });
        }
    };
    add("E.164", number.e164());
    add("International", international.clone());
    add("National", national.clone());
    add("National, digits only", home_digits.clone());
    add("National, with hyphens", home.join("-"));
    // `+44 (0)20 …`: the 0 dialled at home only, as many European numbers are printed.
    if home_digits.strip_prefix('0') == Some(digits)
        && let Some(rest) = international.strip_prefix(&format!("+{code} "))
    {
        add("International, with (0)", format!("+{code} (0){rest}"));
    }
    add("National, with dots", home.join("."));
    add("National, with spaces", home.join(" "));
    add("International, with hyphens", format!("+{}", abroad.join("-")));
    add("International, with dots", format!("+{}", abroad.join(".")));
    add("International, digits only", format!("{code}{digits}"));
    add("International, with 00", format!("00{code}{digits}"));
    out
}

pub fn describe(input: &PhoneInput) -> PhoneNumber {
    let number = &input.number;
    let region = number.region();
    let valid = number.is_valid();
    let variants = variants(number);
    let quoted: Vec<String> = variants.iter().take(IN_QUERY).map(|v| format!("\"{}\"", v.text)).collect();
    PhoneNumber {
        searched: input.phone.clone(),
        e164: number.e164(),
        calling_code: number.country_code(),
        country: region.map(str::to_owned),
        country_name: region.map(country_name),
        possible_countries: match region {
            Some(_) => Vec::new(),
            None => number.regions_of_country_code().map(country_name).collect(),
        },
        line_type: number.number_type().map(line_type),
        valid,
        problem: (!valid).then(|| problem(number.length_problem())),
        extension: number.extension().map(str::to_owned),
        variants,
        search_query: quoted.join(" OR "),
    }
}
