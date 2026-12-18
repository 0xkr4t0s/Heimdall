//! Response bodies written as FastAPI writes a response model (the same writer as
//! `heimdall-evidence`'s, which this layer-3 crate does not depend on) (pydantic's `model_dump_json`):
//! compact separators, text as UTF-8, datetimes in ISO form with `Z` for UTC, and floats in
//! pydantic's own form, which is neither `json.dumps` nor serde's: plain notation for decimal
//! exponents from -5 to 15 (`0.00001`, `1000000000000000.0`), scientific outside it with an
//! unpadded exponent (`1e-6`, `1e+16`), the shortest digits that read back. A NaN or infinity is
//! `null`.

use heimdall_core::canonical::py_float_repr;
use serde_json::Value;
use time::OffsetDateTime;

/// An object written field by field, in the order the model declares them.
pub struct Obj {
    out: String,
    first: bool,
}

impl Default for Obj {
    fn default() -> Self {
        Self::new()
    }
}

impl Obj {
    pub fn new() -> Self {
        Self { out: String::from("{"), first: true }
    }

    fn key(&mut self, name: &str) {
        if !self.first {
            self.out.push(',');
        }
        self.first = false;
        push_str(&mut self.out, name);
        self.out.push(':');
    }

    pub fn raw(mut self, name: &str, json: &str) -> Self {
        self.key(name);
        self.out.push_str(json);
        self
    }

    pub fn str(self, name: &str, value: &str) -> Self {
        let mut text = String::new();
        push_str(&mut text, value);
        self.raw(name, &text)
    }

    pub fn opt_str(self, name: &str, value: Option<&str>) -> Self {
        match value {
            Some(v) => self.str(name, v),
            None => self.raw(name, "null"),
        }
    }

    pub fn int(self, name: &str, value: i64) -> Self {
        self.raw(name, &value.to_string())
    }

    pub fn bool(self, name: &str, value: bool) -> Self {
        self.raw(name, if value { "true" } else { "false" })
    }

    pub fn datetime(self, name: &str, value: OffsetDateTime) -> Self {
        let text = format!("\"{}\"", datetime(value));
        self.raw(name, &text)
    }

    pub fn value(self, name: &str, value: &Value) -> Self {
        let mut text = String::new();
        write_value(&mut text, value);
        self.raw(name, &text)
    }

    pub fn finish(mut self) -> String {
        self.out.push('}');
        self.out
    }
}

/// A list of already written values.
pub fn list(items: impl IntoIterator<Item = String>) -> String {
    let items: Vec<String> = items.into_iter().collect();
    format!("[{}]", items.join(","))
}

/// A string value, quoted and escaped.
pub fn string(text: &str) -> String {
    let mut out = String::new();
    push_str(&mut out, text);
    out
}

fn push_str(out: &mut String, text: &str) {
    // serde_json escapes exactly what pydantic-core escapes: quotes, backslashes and controls.
    out.push_str(&serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned()));
}

/// pydantic's datetime: `2026-12-18T17:21:27Z`, microseconds only when not zero, `Z` for UTC.
pub fn datetime(at: OffsetDateTime) -> String {
    let mut out = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    );
    let micros = at.microsecond();
    if micros != 0 {
        out.push_str(&format!(".{micros:06}"));
    }
    let offset = at.offset();
    if offset.is_utc() {
        out.push('Z');
    } else {
        let (h, m, s) = offset.as_hms();
        let sign = if offset.is_negative() { '-' } else { '+' };
        out.push_str(&format!("{sign}{:02}:{:02}", h.unsigned_abs(), m.unsigned_abs()));
        if s != 0 {
            out.push_str(&format!(":{:02}", s.unsigned_abs()));
        }
    }
    out
}

pub fn write_value(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => out.push_str(&i.to_string()),
            (None, Some(u), _) => out.push_str(&u.to_string()),
            (_, _, Some(f)) => out.push_str(&float(f)),
            _ => out.push_str("null"),
        },
        Value::String(s) => push_str(out, s),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_str(out, k);
                out.push(':');
                write_value(out, v);
            }
            out.push('}');
        }
    }
}

/// A float as pydantic writes it.
pub fn float(value: f64) -> String {
    if !value.is_finite() {
        return "null".to_owned();
    }
    let repr = py_float_repr(value);
    let (negative, body) = match repr.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, repr.as_str()),
    };
    let sign = if negative { "-" } else { "" };
    // The shortest digits and the decimal exponent of the first: value = d.ddd × 10^exp.
    let (digits, exp) = match body.split_once('e') {
        Some((mantissa, e)) => (mantissa.replace('.', ""), e.parse::<i32>().unwrap_or(0)),
        None => {
            let (int, frac) = body.split_once('.').unwrap_or((body, ""));
            let all = format!("{int}{frac}");
            let lead = all.bytes().take_while(|&b| b == b'0').count();
            if lead == all.len() {
                return format!("{sign}0.0");
            }
            (all[lead..].to_owned(), int.len() as i32 - 1 - lead as i32)
        }
    };
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    if (-5..16).contains(&exp) {
        if exp >= 0 {
            let split = exp as usize + 1;
            let (int, frac) = if digits.len() > split {
                (digits[..split].to_owned(), digits[split..].to_owned())
            } else {
                (format!("{digits}{}", "0".repeat(split - digits.len())), "0".to_owned())
            };
            format!("{sign}{int}.{frac}")
        } else {
            format!("{sign}0.{}{digits}", "0".repeat((-exp - 1) as usize))
        }
    } else {
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() { String::new() } else { format!(".{rest}") };
        let e_sign = if exp > 0 { "+" } else { "-" };
        format!("{sign}{first}{rest}e{e_sign}{}", exp.unsigned_abs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Written by pydantic 2.13 (`model_dump_json`) for these values.
    #[test]
    fn floats_are_written_as_pydantic_writes_them() {
        let cases = [
            (1e-05, "0.00001"),
            (1e-07, "1e-7"),
            (1.5e-10, "1.5e-10"),
            (0.0001, "0.0001"),
            (123456789.0, "123456789.0"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.5e16, "1.5e+16"),
            (1.2345678901234567e19, "1.2345678901234567e+19"),
            (1e22, "1e+22"),
            (2.5e-5, "0.000025"),
            (-0.0, "-0.0"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e300, "1e+300"),
            (5e-324, "5e-324"),
            (1e-6, "1e-6"),
            (1.234e-6, "1.234e-6"),
            (9.99e-7, "9.99e-7"),
            (9999999999999998.0, "9999999999999998.0"),
            (1.0, "1.0"),
            (100.0, "100.0"),
            (0.5, "0.5"),
            (1.5e-5, "0.000015"),
            (123e-9, "1.23e-7"),
            (f64::INFINITY, "null"),
            (-2.5, "-2.5"),
        ];
        for (value, written) in cases {
            assert_eq!(float(value), written, "{value:e}");
        }
    }

    #[test]
    fn datetimes_end_in_z() {
        use time::macros::datetime as dt;
        assert_eq!(datetime(dt!(2026-12-18 17:21:27 UTC)), "2026-12-18T17:21:27Z");
        assert_eq!(datetime(dt!(2026-12-18 17:21:27.000120 UTC)), "2026-12-18T17:21:27.000120Z");
    }
}
