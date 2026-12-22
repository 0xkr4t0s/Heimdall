//! The types offered to the model, written from the FollowTheMoney model so that every property named
//! exists. The form offers all types; these are the ones spreadsheets are about.

use std::fmt::Write as _;
use std::sync::LazyLock;

use heimdall_ftm::{PropertyType, Schema, model};

pub const OFFERED: [&str; 26] = [
    "Person",
    "LegalEntity",
    "Company",
    "Organization",
    "PublicBody",
    "UserAccount",
    "BankAccount",
    "CryptoWallet",
    "HdDomain",
    "HdIpAddress",
    "Address",
    "RealEstate",
    "Vehicle",
    "Vessel",
    "Airplane",
    "Event",
    "Ownership",
    "Directorship",
    "Employment",
    "Membership",
    "Representation",
    "Family",
    "Associate",
    "Occupancy",
    "Payment",
    "UnknownLink",
];

/// Properties that aren't what a spreadsheet's column is about: FollowTheMoney's own bookkeeping and the
/// numbers of single databases. The form offers them all the same.
const LEFT_OUT: &[&str] = &[
    "addressEntity",
    "alephUrl",
    "amountEur",
    "amountUsd",
    "brightQueryId",
    "brightQueryOrgId",
    "bvdId",
    "icijId",
    "indexText",
    "indexUpdatedAt",
    "keywords",
    "modifiedAt",
    "namesMentioned",
    "opencorporatesUrl",
    "previousName",
    "programId",
    "proof",
    "publisher",
    "publisherUrl",
    "recordId",
    "retrievedAt",
    "riskSource",
    "sayariId",
    "topics",
    "weakAlias",
    "wikidataId",
    "wikipediaUrl",
];

/// The properties a link's two ends are named by, where the type is a link.
pub fn ends(schema: &Schema) -> Option<[&str; 2]> {
    if !schema.edge {
        return None;
    }
    Some([schema.edge_source.as_deref()?, schema.edge_target.as_deref()?])
}

static TEXT: LazyLock<String> = LazyLock::new(|| {
    let mut text = String::new();
    for schema in OFFERED.iter().filter_map(|name| model().get(name)) {
        let props = schema
            .properties()
            .filter(|p| !p.stub && !p.hidden && !p.deprecated && !LEFT_OUT.contains(&p.name.as_str()))
            .map(|p| match p.prop_type {
                PropertyType::Entity => format!("{} ({})", p.name, p.range.as_deref().unwrap_or("Thing")),
                PropertyType::Date | PropertyType::Country | PropertyType::Number => {
                    format!("{} ({})", p.name, p.prop_type.name())
                }
                _ => p.name.clone(),
            });
        let props = props.collect::<Vec<_>>().join(", ");
        let link = ends(schema).map(|[a, b]| format!(", a link from \"{a}\" to \"{b}\"")).unwrap_or_default();
        let _ = writeln!(text, "- {}{link}: {props}", schema.name);
    }
    text.trim_end().to_owned()
});

/// One line for each type: its ends when it is a link, and its properties.
pub fn text() -> &'static str {
    &TEXT
}
