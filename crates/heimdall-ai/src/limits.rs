//! The spend caps and the price table (AI-011), ported from the pydantic models and pure functions of
//! `heimdall/ai/ledger.py`: prices by model, micro-dollars, why a call would be refused, and the
//! request bodies the Settings routes check (`SpendLimits`, `AnthropicKeyIn`) with pydantic's
//! errors.

use std::collections::BTreeMap;

use heimdall_core::config::AiSettings;
use heimdall_http::params::{FIELD_REQUIRED, FLOAT_PARSING, INT_PARSING, PyInt, parse_float, parse_int};
use heimdall_http::{FieldError, LocPart};
use serde_json::{Map, Value, json};

use crate::ojson::OJson;
use crate::pydantic;
use crate::pystr::{is_py_space, py_strip};

pub const MICROS: i64 = 1_000_000;
const MAX_TOKENS: i64 = 10_000_000_000_000;
const MAX_USD: f64 = 10_000_000.0;
const MAX_PRICE: f64 = 100_000.0;
pub(crate) const MAX_PRICES: usize = 50;

/// USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TokenPrice {
    pub input: f64,
    pub output: f64,
}

impl TokenPrice {
    /// USD per million tokens times tokens is micro-dollars, rounded as Python's `round` does.
    pub fn micros(&self, input_tokens: i64, output_tokens: i64) -> i64 {
        let total = input_tokens as f64 * self.input + output_tokens as f64 * self.output;
        total.round_ties_even() as i64
    }
}

/// The caps and the price table. `None` = no cap. `prices` keeps the order its names came in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpendLimits {
    pub case_tokens: Option<i64>,
    pub day_tokens: Option<i64>,
    pub case_usd: Option<f64>,
    pub day_usd: Option<f64>,
    pub prices: Vec<(String, TokenPrice)>,
}

impl SpendLimits {
    pub fn capped(&self) -> bool {
        self.case_tokens.is_some()
            || self.day_tokens.is_some()
            || self.case_usd.is_some()
            || self.day_usd.is_some()
    }

    /// The limits for a call that runs on the operator's subscription: its tokens count, and it costs
    /// nothing beyond the plan, so the dollar caps have no say (AI-014).
    #[must_use]
    pub fn on_a_plan(&self) -> Self {
        Self { case_usd: None, day_usd: None, prices: Vec::new(), ..self.clone() }
    }

    /// The model's price: its exact id, else the longest listed id it starts with (so
    /// `claude-opus-5-6` prices `claude-opus-5-6-20261221`).
    pub fn price_for(&self, model: &str) -> Option<TokenPrice> {
        if let Some((_, p)) = self.prices.iter().find(|(name, _)| name == model) {
            return Some(*p);
        }
        let mut best: Option<&(String, TokenPrice)> = None;
        for entry in &self.prices {
            if !entry.0.is_empty()
                && model.starts_with(entry.0.as_str())
                && best.is_none_or(|b| entry.0.len() > b.0.len())
            {
                best = Some(entry);
            }
        }
        best.map(|(_, p)| *p)
    }

    /// The limits for a call to another company's API (AI-017): only the price under the model's own id
    /// counts. There `gpt-9-pro` costs many times what `gpt-9` does, so one is no price for the other.
    #[must_use]
    pub fn for_api_model(&self, model: &str) -> Self {
        let prices = self.prices.iter().filter(|(name, _)| name == model).cloned().collect();
        Self { prices, ..self.clone() }
    }

    /// Put a model's price in the table. False when the table is full.
    #[must_use]
    pub fn set_price(&mut self, model: &str, price: TokenPrice) -> bool {
        if let Some((_, p)) = self.prices.iter_mut().find(|(name, _)| name == model) {
            *p = price;
        } else if self.prices.len() < MAX_PRICES {
            self.prices.push((model.to_owned(), price));
        } else {
            return false;
        }
        true
    }

    /// The limits from `HEIMDALL_AI__CAP_*` and `HEIMDALL_AI__PRICES`.
    pub fn from_env(ai: &AiSettings) -> Self {
        Self {
            case_tokens: ai.cap_case_tokens.map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
            day_tokens: ai.cap_day_tokens.map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
            case_usd: ai.cap_case_usd,
            day_usd: ai.cap_day_usd,
            prices: ai
                .prices
                .iter()
                .map(|(name, p)| (name.clone(), TokenPrice { input: p.input, output: p.output }))
                .collect(),
        }
    }

    /// `model_dump(mode="json")`, for storing and for the audit details.
    pub fn to_value(&self) -> Value {
        let prices: Map<String, Value> = self
            .prices
            .iter()
            .map(|(name, p)| (name.clone(), json!({"input": p.input, "output": p.output})))
            .collect();
        json!({
            "case_tokens": self.case_tokens,
            "day_tokens": self.day_tokens,
            "case_usd": self.case_usd,
            "day_usd": self.day_usd,
            "prices": prices,
        })
    }

    /// As FastAPI writes it in a response: fields in order, prices in their order, pydantic floats.
    pub fn to_json(&self) -> String {
        let opt_int = |v: Option<i64>| v.map_or_else(|| "null".to_owned(), |i| i.to_string());
        let opt_float = |v: Option<f64>| v.map_or_else(|| "null".to_owned(), pydantic::float);
        let mut prices = String::from("{");
        for (i, (name, p)) in self.prices.iter().enumerate() {
            if i > 0 {
                prices.push(',');
            }
            prices.push_str(&serde_json::to_string(name).unwrap_or_default());
            prices.push_str(&format!(
                r#":{{"input":{},"output":{}}}"#,
                pydantic::float(p.input),
                pydantic::float(p.output)
            ));
        }
        prices.push('}');
        pydantic::Obj::new()
            .raw("case_tokens", &opt_int(self.case_tokens))
            .raw("day_tokens", &opt_int(self.day_tokens))
            .raw("case_usd", &opt_float(self.case_usd))
            .raw("day_usd", &opt_float(self.day_usd))
            .raw("prices", &prices)
            .finish()
    }

    /// `SpendLimits.model_validate(value)`: the limits, or pydantic's errors with `loc` under
    /// `prefix` (`["body"]` for a request body).
    pub fn validate(value: &OJson, prefix: &[LocPart]) -> Result<Self, Vec<FieldError>> {
        let mut errors = Vec::new();
        let at = |rest: &[LocPart]| -> Vec<LocPart> { prefix.iter().chain(rest).cloned().collect() };
        let OJson::Object(pairs) = value else {
            return Err(vec![FieldError { loc: at(&[]), msg: NOT_AN_OBJECT.to_owned() }]);
        };
        let field = |name: &str| pairs.iter().find(|(k, _)| k == name).map(|(_, v)| v);
        let mut limits = SpendLimits::default();
        let int_field = |name: &str, errors: &mut Vec<FieldError>| -> Option<i64> {
            match field(name).map(|v| opt_int(v, 0, MAX_TOKENS)) {
                None | Some(Ok(None)) => None,
                Some(Ok(Some(v))) => Some(v),
                Some(Err(msg)) => {
                    errors.push(FieldError { loc: at(&[LocPart::from(name)]), msg: msg.to_owned() });
                    None
                }
            }
        };
        limits.case_tokens = int_field("case_tokens", &mut errors);
        limits.day_tokens = int_field("day_tokens", &mut errors);
        let float_field = |name: &str, errors: &mut Vec<FieldError>| -> Option<f64> {
            match field(name).map(|v| opt_float(v, MAX_USD)) {
                None | Some(Ok(None)) => None,
                Some(Ok(Some(v))) => Some(v),
                Some(Err(msg)) => {
                    errors.push(FieldError { loc: at(&[LocPart::from(name)]), msg: msg.to_owned() });
                    None
                }
            }
        };
        limits.case_usd = float_field("case_usd", &mut errors);
        limits.day_usd = float_field("day_usd", &mut errors);
        if let Some(prices) = field("prices") {
            match prices {
                OJson::Object(items) => {
                    let mut item_errors = Vec::new();
                    for (name, price) in items {
                        match token_price(
                            price,
                            &at(&[LocPart::from("prices"), LocPart::from(name.as_str())]),
                        ) {
                            Ok(p) => limits.prices.push((name.clone(), p)),
                            Err(mut e) => item_errors.append(&mut e),
                        }
                    }
                    if !item_errors.is_empty() {
                        errors.append(&mut item_errors);
                    } else if items.len() > MAX_PRICES {
                        errors.push(FieldError {
                            loc: at(&[LocPart::from("prices")]),
                            msg: format!(
                                "Dictionary should have at most {MAX_PRICES} items after validation, not {}",
                                items.len()
                            ),
                        });
                    }
                }
                _ => errors.push(FieldError {
                    loc: at(&[LocPart::from("prices")]),
                    msg: "Input should be a valid dictionary".to_owned(),
                }),
            }
        }
        for (key, _) in pairs {
            if !["case_tokens", "day_tokens", "case_usd", "day_usd", "prices"].contains(&key.as_str()) {
                errors.push(FieldError {
                    loc: at(&[LocPart::from(key.as_str())]),
                    msg: EXTRA_FORBIDDEN.to_owned(),
                });
            }
        }
        if errors.is_empty() { Ok(limits) } else { Err(errors) }
    }

    /// The stored limits, as `SpendLimits.model_validate(row.value)` reads them.
    pub fn from_stored(text: &str) -> Option<Self> {
        Self::validate(&OJson::parse(text)?, &[]).ok()
    }
}

pub const NOT_AN_OBJECT: &str = "Input should be a valid dictionary or object to extract fields from";
pub const EXTRA_FORBIDDEN: &str = "Extra inputs are not permitted";
const INT_TYPE: &str = "Input should be a valid integer";
const INT_FRACTION: &str = "Input should be a valid integer, got a number with a fractional part";
const INT_TOO_BIG: &str = "Unable to parse input string as an integer, exceeded maximum size";
const FLOAT_TYPE: &str = "Input should be a valid number";
const NOT_FINITE: &str = "Input should be a finite number";

fn le_message(bound: &str) -> String {
    format!("Input should be less than or equal to {bound}")
}

/// An `int | None` field with `ge=0, le=max` in lax mode.
fn opt_int(value: &OJson, ge: i64, le: i64) -> Result<Option<i64>, String> {
    let n: PyInt = match value {
        OJson::Null => return Ok(None),
        OJson::Bool(b) => PyInt::Fits(i64::from(*b)),
        OJson::Int(digits) => parse_int(digits).ok_or_else(|| INT_TYPE.to_owned())?,
        OJson::Float(f) => {
            if !f.is_finite() {
                return Err(NOT_FINITE.to_owned());
            }
            if f.fract() != 0.0 {
                return Err(INT_FRACTION.to_owned());
            }
            if f.abs() >= 9_223_372_036_854_775_808.0 {
                return Err(INT_TOO_BIG.to_owned());
            }
            PyInt::Fits(*f as i64)
        }
        OJson::Str(s) => parse_int(s).ok_or_else(|| INT_PARSING.to_owned())?,
        _ => return Err(INT_TYPE.to_owned()),
    };
    match n {
        PyInt::TooLarge => Err(le_message(&le.to_string())),
        PyInt::TooSmall => Err(format!("Input should be greater than or equal to {ge}")),
        PyInt::Fits(v) if v > le => Err(le_message(&le.to_string())),
        PyInt::Fits(v) if v < ge => Err(format!("Input should be greater than or equal to {ge}")),
        PyInt::Fits(v) => Ok(Some(v)),
    }
}

fn float_of(value: &OJson) -> Result<f64, String> {
    match value {
        OJson::Bool(b) => Ok(f64::from(u8::from(*b))),
        OJson::Int(digits) => digits.parse::<f64>().map_err(|_| FLOAT_TYPE.to_owned()),
        OJson::Float(f) => Ok(*f),
        OJson::Str(s) => parse_float(s).ok_or_else(|| FLOAT_PARSING.to_owned()),
        _ => Err(FLOAT_TYPE.to_owned()),
    }
}

/// A float with `ge=0, le=max` (pydantic checks `le` first, so NaN fails it).
fn bounded_float(value: &OJson, le: f64) -> Result<f64, String> {
    let f = float_of(value)?;
    if f.partial_cmp(&le).is_none_or(|o| o == std::cmp::Ordering::Greater) {
        return Err(le_message(&bound(le)));
    }
    if f < 0.0 {
        return Err("Input should be greater than or equal to 0".to_owned());
    }
    Ok(f)
}

fn opt_float(value: &OJson, le: f64) -> Result<Option<f64>, String> {
    if *value == OJson::Null { Ok(None) } else { bounded_float(value, le).map(Some) }
}

/// A bound as the model wrote it (`le=10**7` is an int, so no `.0`).
fn bound(v: f64) -> String {
    format!("{}", v as i64)
}

pub(crate) fn token_price(value: &OJson, loc: &[LocPart]) -> Result<TokenPrice, Vec<FieldError>> {
    let at = |name: &str| -> Vec<LocPart> { loc.iter().cloned().chain([LocPart::from(name)]).collect() };
    let OJson::Object(pairs) = value else {
        return Err(vec![FieldError { loc: loc.to_vec(), msg: NOT_AN_OBJECT.to_owned() }]);
    };
    let mut errors = Vec::new();
    let mut get = |name: &str| -> f64 {
        match pairs.iter().find(|(k, _)| k == name) {
            None => {
                errors.push(FieldError { loc: at(name), msg: FIELD_REQUIRED.to_owned() });
                0.0
            }
            Some((_, v)) => bounded_float(v, MAX_PRICE).unwrap_or_else(|msg| {
                errors.push(FieldError { loc: at(name), msg });
                0.0
            }),
        }
    };
    let price = TokenPrice { input: get("input"), output: get("output") };
    for (key, _) in pairs {
        if key != "input" && key != "output" {
            errors.push(FieldError { loc: at(key), msg: EXTRA_FORBIDDEN.to_owned() });
        }
    }
    if errors.is_empty() { Ok(price) } else { Err(errors) }
}

/// The body of `PUT /api/ai/anthropic-key`, checked as `AnthropicKeyIn` is: the key with Python's
/// whitespace stripped, 20 to 500 characters and none of them whitespace.
pub fn validate_api_key(value: &OJson, prefix: &[LocPart]) -> Result<String, Vec<FieldError>> {
    let at = |rest: &[LocPart]| -> Vec<LocPart> { prefix.iter().chain(rest).cloned().collect() };
    let OJson::Object(_) = value else {
        return Err(vec![FieldError { loc: at(&[]), msg: NOT_AN_OBJECT.to_owned() }]);
    };
    let key = match value.get("api_key") {
        None => {
            return Err(vec![FieldError {
                loc: at(&[LocPart::from("api_key")]),
                msg: FIELD_REQUIRED.to_owned(),
            }]);
        }
        Some(OJson::Str(s)) => s,
        Some(_) => {
            return Err(vec![FieldError {
                loc: at(&[LocPart::from("api_key")]),
                msg: "Input should be a valid string".to_owned(),
            }]);
        }
    };
    let key = py_strip(key);
    let len = key.chars().count();
    if !(20..=500).contains(&len) || key.chars().any(is_py_space) {
        return Err(vec![FieldError {
            loc: at(&[]),
            msg: "Value error, that doesn't look like an API key".to_owned(),
        }]);
    }
    Ok(key.to_owned())
}

/// What the ledger holds against the caps: see [`crate::ledger::Totals`].
pub use crate::ledger::Totals;

fn group_thousands(digits: &str) -> String {
    let (sign, digits) = digits.strip_prefix('-').map_or(("", digits), |d| ("-", d));
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{sign}{out}")
}

/// `f"{n:,}"`.
pub fn thousands(n: i64) -> String {
    group_thousands(&n.to_string())
}

/// `f"${micros / MICROS:,.2f}"`.
pub fn usd(micros: i64) -> String {
    let text = format!("{:.2}", micros as f64 / MICROS as f64);
    let (int, frac) = text.split_once('.').unwrap_or((&text, "00"));
    format!("${}.{frac}", group_thousands(int))
}

/// Why a hosted call of about `input_tokens` to `model` would be refused now, or `None`.
pub fn refusal(
    limits: &SpendLimits,
    case: &Totals,
    day: &Totals,
    model: &str,
    input_tokens: i64,
) -> Option<String> {
    if !limits.capped() {
        return None;
    }
    let checks = [
        ("this case", limits.case_tokens, limits.case_usd, case),
        ("today (UTC)", limits.day_tokens, limits.day_usd, day),
    ];
    let price = limits.price_for(model);
    for (scope, cap_tokens, cap_usd, used) in checks {
        if let Some(cap) = cap_tokens
            && used.hosted_tokens + input_tokens > cap
        {
            return Some(format!(
                "the AI token cap for {scope} is reached: {} of {} tokens used, and this call needs about {} more; \
                 raise the cap in Settings",
                thousands(used.hosted_tokens),
                thousands(cap),
                thousands(input_tokens)
            ));
        }
        if let Some(cap_usd) = cap_usd {
            let Some(price) = price else {
                return Some(format!(
                    "a dollar cap is set but there is no price for {model}; add its price in Settings, or remove the \
                     dollar cap"
                ));
            };
            let cap_micros = (cap_usd * MICROS as f64).round_ties_even() as i64;
            if used.cost_micros + price.micros(input_tokens, 0) > cap_micros {
                return Some(format!(
                    "the AI spend cap for {scope} is reached: {} of {} used; raise the cap in Settings",
                    usd(used.cost_micros),
                    usd(cap_micros)
                ));
            }
        }
    }
    None
}

/// Why a hosted call of about `input_tokens` would be refused by its job's own limit (CORE-016), or `None`.
/// Without a price the limit can't be kept, so nothing runs.
pub fn job_refusal(
    max_micros: i64,
    spent_micros: i64,
    price: Option<TokenPrice>,
    model: &str,
    input_tokens: i64,
) -> Option<String> {
    let Some(price) = price else {
        return Some(format!(
            "this job may spend {} and there is no price for {model}; add its price in Settings",
            usd(max_micros)
        ));
    };
    (spent_micros + price.micros(input_tokens, 0) > max_micros).then(|| {
        format!(
            "what this job may spend on AI is used up: {} of {}; the rule that started it sets the limit",
            usd(spent_micros),
            usd(max_micros)
        )
    })
}

/// Prices by name, for tests and callers that hold a map.
pub fn prices_from(map: &BTreeMap<String, TokenPrice>) -> Vec<(String, TokenPrice)> {
    map.iter().map(|(k, v)| (k.clone(), *v)).collect()
}
