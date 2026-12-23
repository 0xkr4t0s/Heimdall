//! What the services say, in one shape: the run's results.

use serde::Serialize;

/// How each service answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServiceState {
    pub service: &'static str,
    pub title: &'static str,
    /// `found`, `nothing`, `not_asked` or `failed`.
    pub status: &'static str,
    pub detail: Option<String>,
    /// Its key is missing or can't be read, so entering one in Settings would let it be asked.
    pub needs_key: bool,
}

/// The first result of a run: what each service for the country did with the plate. One that failed or
/// was not asked is named here, so its silence is not read as "no such vehicle".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlateLookup {
    pub plate: String,
    pub country: String,
    pub state: Option<String>,
    pub services: Vec<ServiceState>,
    pub vehicles: usize,
}

/// A line of an answer that has no field of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Detail {
    pub label: &'static str,
    pub value: String,
}

/// The vehicle as one service has it. It never says who keeps the vehicle: no service here is asked
/// for that, and what one adds on its own is left out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct VehicleRecord {
    pub service: &'static str,
    pub title: &'static str,
    pub plate: String,
    pub country: String,
    pub state: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub variant: Option<String>,
    pub year: Option<String>,
    pub colour: Option<String>,
    pub vehicle_type: Option<String>,
    pub body: Option<String>,
    pub fuel: Option<String>,
    /// In cm³, or as the service writes it.
    pub engine_size: Option<String>,
    pub vin: Option<String>,
    /// `YYYY-MM-DD` or `YYYY-MM`.
    pub first_registered: Option<String>,
    /// Whether it is registered, in the service's words.
    pub status: Option<String>,
    /// The day its inspection runs out, or is due.
    pub inspection_until: Option<String>,
    /// Where it is registered: a region, not an address.
    pub region: Option<String>,
    pub reported_stolen: Option<bool>,
    pub details: Vec<Detail>,
    pub evidence_sha256: Option<String>,
}

impl VehicleRecord {
    /// `Ford Focus`, or what there is of it.
    pub fn name(&self) -> Option<String> {
        let words: Vec<&str> = [&self.make, &self.model].into_iter().flatten().map(String::as_str).collect();
        match words.as_slice() {
            [] => None,
            // `BMW` and `BMW 320D`
            [make, model] if model.to_lowercase().starts_with(&make.to_lowercase()) => {
                Some((*model).to_owned())
            }
            words => Some(words.join(" ")),
        }
    }

    pub(crate) fn detail(&mut self, label: &'static str, value: Option<String>) {
        self.details.extend(value.map(|value| Detail { label, value }));
    }
}
