//! The pure parts of `media_transcribe` (04 §3 rule 2), port of `parse.py`: ffprobe's, ffmpeg's and
//! the engine's arguments, ffprobe's answer, the engine's JSON lines as segments, ffmpeg's progress
//! lines and the transcript as WebVTT. Where the reference raises an exception its caller doesn't
//! catch, the function returns a [`Crash`] naming it.

use heimdall_adapter_sdk::pyjson::{self, PyJson};
use heimdall_adapter_sdk::{pyfloat, pystr};
use serde::Serialize;

/// An exception the reference doesn't catch (`OverflowError`, `AttributeError`, ...): the Python
/// runner records the run as crashed. The text names the exception.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crash(pub String);

/// One piece of speech: the adapter's `Segment`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Segment {
    pub start_s: f64,
    pub end_s: f64,
    pub text: String,
    /// Whisper's mean token log-probability; below about -1 is often wrong.
    pub avg_logprob: f64,
    pub no_speech_prob: f64,
}

/// What ffprobe says about the media.
#[derive(Debug, Clone, PartialEq)]
pub struct Probe {
    pub has_audio: bool,
    pub duration_s: Option<f64>,
}

/// The engine's first line: the language, detected or as given, and the audio's length.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    pub language: String,
    pub language_probability: f64,
    pub duration_s: f64,
    /// The likeliest languages with their shares, when the engine was given models of their own
    /// (`--own-model`) and detected the language.
    pub candidates: Vec<(String, f64)>,
    /// `used` or `missing`, for a language with a model of its own.
    pub own_model: Option<String>,
}

/// An `error` line of the engine (`kind` is `language` or `audio`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineError {
    pub kind: String,
    pub message: String,
}

/// One engine line, read.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Info(Info),
    Segment(Segment),
    /// Not the engine's JSON, a blank segment, another type: the reference's `None`.
    Nothing,
}

/// Why an engine line gave no item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineError {
    /// An `error` line (`EngineError`).
    Engine(EngineError),
    /// A `KeyError`, `TypeError` or `ValueError`, which the adapter skips the line on.
    Skipped(String),
    /// Another exception (`OverflowError` from `float()` of a huge int), which ends the run.
    Crash(Crash),
}

/// `LANGUAGE`: Whisper's codes, two or three lowercase ASCII letters.
pub fn is_language(text: &str) -> bool {
    (2..=3).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_lowercase())
}

fn owned(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|&a| a.to_owned()).collect()
}

/// `probe_argv`.
pub fn probe_argv(ffprobe: &str, media: &str) -> Vec<String> {
    owned(&[
        ffprobe,
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-show_entries",
        "stream=index,codec_type:format=duration",
        "-of",
        "json",
        media,
    ])
}

/// `decode_argv`: the first audio track as the 16 kHz mono 16-bit PCM Whisper works on. Hostile
/// media can't make ffmpeg fetch anything (`-protocol_whitelist`, 06 §8).
pub fn decode_argv(ffmpeg: &str, media: &str, wav: &str) -> Vec<String> {
    owned(&[
        ffmpeg,
        "-hide_banner",
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-i",
        media,
        "-map",
        "0:a:0",
        "-vn",
        "-ac",
        "1",
        "-ar",
        "16000",
        "-c:a",
        "pcm_s16le",
        "-progress",
        "pipe:1",
        "-y",
        wav,
    ])
}

/// The engine's options, as the adapter gives them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineOptions<'a> {
    pub language: Option<&'a str>,
    pub task: &'a str,
    pub compute_type: &'a str,
    pub threads: i64,
    pub beam_size: i64,
    pub vad: bool,
    /// Languages with a model of their own and its directory, None where it isn't on this machine
    /// (ADR-0077; the reference had none).
    pub own_models: Vec<(&'a str, Option<String>)>,
}

/// `engine_argv`, started as `heimdall-transcribe` (card R24) where the reference starts
/// `python -I engine.py`: the same arguments after the program.
pub fn engine_argv(engine: &str, model: &str, wav: &str, options: &EngineOptions<'_>) -> Vec<String> {
    let mut argv =
        owned(&[engine, "--model", model, "--task", options.task, "--compute-type", options.compute_type]);
    argv.extend(["--threads".to_owned(), options.threads.to_string()]);
    argv.extend(["--beam-size".to_owned(), options.beam_size.to_string()]);
    argv.extend(["--vad".to_owned(), if options.vad { "on" } else { "off" }.to_owned()]);
    if let Some(language) = options.language.filter(|l| !l.is_empty()) {
        argv.extend(["--language".to_owned(), language.to_owned()]);
    }
    for (language, dir) in &options.own_models {
        argv.extend(["--own-model".to_owned(), format!("{language}={}", dir.as_deref().unwrap_or_default())]);
    }
    argv.push(wav.to_owned());
    argv
}

// ---------- Python's conversions ----------

/// What `float(x)` raised.
enum FloatError {
    /// `TypeError` or `ValueError`.
    Caught(String),
    /// `OverflowError`.
    Overflow,
}

/// `float(text)` of a `str`: Unicode digits and whitespace read as ASCII first, as CPython does.
pub fn float_of_text(text: &str) -> Option<f64> {
    let ascii: Option<String> = text
        .chars()
        .map(|c| {
            if c.is_ascii() {
                Some(c)
            } else if pystr::is_space(c) {
                Some(' ')
            } else {
                pystr::digit_value(c).and_then(|d| char::from_digit(d, 10))
            }
        })
        .collect();
    pyfloat::parse(&ascii?)
}

/// `float(int)`: correctly rounded, `OverflowError` past the largest float.
fn float_of_int(digits: &str) -> Result<f64, FloatError> {
    match digits.parse::<f64>() {
        Ok(f) if f.is_finite() => Ok(f),
        _ => Err(FloatError::Overflow),
    }
}

/// `float(value)` of a JSON value.
fn float_of(value: &PyJson) -> Result<f64, FloatError> {
    match value {
        PyJson::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        PyJson::Int(digits) => float_of_int(digits),
        PyJson::Float(f) => Ok(*f),
        PyJson::Str(text) => float_of_text(text).ok_or_else(|| {
            FloatError::Caught(format!(
                "ValueError: could not convert string to float: {}",
                pystr::repr(text)
            ))
        }),
        other => Err(FloatError::Caught(format!(
            "TypeError: float() argument must be a string or a real number, not '{}'",
            other.type_name()
        ))),
    }
}

/// `str(float)`: `repr`, with `inf` and `nan` as Python writes them.
pub fn float_str(f: f64) -> String {
    pyjson::float_repr(f)
}

/// `str(value)` of a JSON value.
pub fn str_of(value: &PyJson) -> String {
    value.py_str()
}

fn is_str(value: Option<&PyJson>, want: &str) -> bool {
    matches!(value, Some(PyJson::Str(text)) if *text == *want)
}

// ---------- ffprobe ----------

/// What `parse_probe` raised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeError {
    /// A `ValueError` (the answer isn't JSON): the adapter's "unexpected ffprobe output".
    Value(String),
    Crash(Crash),
}

fn crash(text: impl Into<String>) -> Crash {
    Crash(text.into())
}

/// `parse_probe`: whether there is an audio stream, and the duration.
pub fn parse_probe(out: &str) -> Result<Probe, ProbeError> {
    let info = pyjson::loads_str(out).map_err(|e| {
        if e.is_value_error() {
            ProbeError::Value(e.to_string())
        } else {
            ProbeError::Crash(crash(format!("{}: {e}", e.exception())))
        }
    })?;
    if !matches!(info, PyJson::Dict(_)) {
        return Err(ProbeError::Crash(crash(format!(
            "AttributeError: '{}' object has no attribute 'get'",
            info.type_name()
        ))));
    }
    let streams = info.get("streams").filter(|s| s.truthy());
    let raw = match info.get("format").filter(|f| f.truthy()) {
        None => None,
        Some(format @ PyJson::Dict(_)) => format.get("duration"),
        Some(other) => {
            return Err(ProbeError::Crash(crash(format!(
                "AttributeError: '{}' object has no attribute 'get'",
                other.type_name()
            ))));
        }
    };
    let duration = match raw {
        None | Some(PyJson::Null) => None,
        Some(value) if is_str(Some(value), "N/A") => None,
        Some(value) => match float_of(value) {
            Ok(f) => Some(f),
            Err(FloatError::Caught(e)) if e.starts_with("ValueError") => None,
            Err(FloatError::Caught(e)) => return Err(ProbeError::Crash(crash(e))),
            Err(FloatError::Overflow) => {
                return Err(ProbeError::Crash(crash("OverflowError: int too large to convert to float")));
            }
        },
    };
    let has_audio = match streams {
        None => false,
        Some(PyJson::List(items)) => {
            let mut found = false;
            for s in items {
                if !matches!(s, PyJson::Dict(_)) {
                    return Err(ProbeError::Crash(crash(format!(
                        "AttributeError: '{}' object has no attribute 'get'",
                        s.type_name()
                    ))));
                }
                if is_str(s.get("codec_type"), "audio") {
                    found = true;
                    break;
                }
            }
            found
        }
        // A non-empty dict or str iterates keys or characters, which have no `.get`.
        Some(PyJson::Dict(_) | PyJson::Str(_)) => {
            return Err(ProbeError::Crash(crash("AttributeError: 'str' object has no attribute 'get'")));
        }
        Some(other) => {
            return Err(ProbeError::Crash(crash(format!(
                "TypeError: '{}' object is not iterable",
                other.type_name()
            ))));
        }
    };
    Ok(Probe { has_audio, duration_s: duration })
}

// ---------- the engine's lines ----------

fn key<'a>(obj: &'a PyJson, name: &str) -> Result<&'a PyJson, LineError> {
    obj.get(name).ok_or_else(|| LineError::Skipped(format!("KeyError: {}", pystr::repr(name))))
}

fn float_field(obj: &PyJson, name: &str) -> Result<f64, LineError> {
    float_of(key(obj, name)?).map_err(|e| match e {
        FloatError::Caught(text) => LineError::Skipped(text),
        FloatError::Overflow => LineError::Crash(crash("OverflowError: int too large to convert to float")),
    })
}

/// `[["bn", 0.4], ...]`, leaving out what isn't in that form.
fn candidates(value: Option<&PyJson>) -> Vec<(String, f64)> {
    let Some(PyJson::List(items)) = value else { return Vec::new() };
    let read = |item: &PyJson| match item {
        PyJson::List(pair) => match pair.as_slice() {
            [PyJson::Str(code), share] => Some((str_of(&PyJson::Str(code.clone())), float_of(share).ok()?)),
            _ => None,
        },
        _ => None,
    };
    items.iter().filter_map(read).collect()
}

/// `parse_line`: one line of engine output. Blank segments (Whisper sometimes emits them) and
/// anything that isn't the engine's JSON (a library warning, say) are [`Line::Nothing`]; an `error`
/// line is [`LineError::Engine`].
pub fn parse_line(line: &str) -> Result<Line, LineError> {
    let obj = match pyjson::loads_str(line) {
        Ok(obj) => obj,
        Err(e) if e.is_value_error() => return Ok(Line::Nothing),
        // `RecursionError` isn't caught, by `parse_line` or the adapter's callback.
        Err(e) => return Err(LineError::Crash(crash(format!("{}: {e}", e.exception())))),
    };
    if !matches!(obj, PyJson::Dict(_)) {
        return Ok(Line::Nothing);
    }
    let kind = obj.get("type");
    if is_str(kind, "error") {
        let text = |name: &str| obj.get(name).map_or_else(String::new, str_of);
        return Err(LineError::Engine(EngineError { kind: text("kind"), message: text("message") }));
    }
    if is_str(kind, "info") {
        let language = str_of(key(&obj, "language")?);
        let language_probability = float_field(&obj, "language_probability")?;
        let duration_s = float_field(&obj, "duration")?;
        let own_model = obj.get("own_model").filter(|v| matches!(v, PyJson::Str(_))).map(str_of);
        let candidates = candidates(obj.get("candidates"));
        return Ok(Line::Info(Info { language, language_probability, duration_s, candidates, own_model }));
    }
    if is_str(kind, "segment") {
        let raw = str_of(key(&obj, "text")?);
        let text = raw.split(pystr::is_space).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return Ok(Line::Nothing);
        }
        return Ok(Line::Segment(Segment {
            start_s: float_field(&obj, "start")?,
            end_s: float_field(&obj, "end")?,
            text,
            avg_logprob: float_field(&obj, "avg_logprob")?,
            no_speech_prob: float_field(&obj, "no_speech_prob")?,
        }));
    }
    Ok(Line::Nothing)
}

// ---------- ffmpeg's progress ----------

/// `int(text)` as decimal digits with an optional `-` (no bound; None where Python raises
/// `ValueError`, past 4,300 digits too).
pub fn int_digits(text: &str) -> Option<String> {
    let text = pystr::strip(text);
    let (negative, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let chars: Vec<char> = body.chars().collect();
    let mut digits = String::new();
    let mut previous_digit = false;
    for (i, c) in chars.iter().enumerate() {
        if *c == '_' {
            let next_digit = chars.get(i + 1).is_some_and(|n| pystr::digit_value(*n).is_some());
            if !previous_digit || !next_digit {
                return None;
            }
            previous_digit = false;
            continue;
        }
        digits.push(char::from_digit(pystr::digit_value(*c)?, 10)?);
        previous_digit = true;
    }
    if digits.is_empty() || digits.len() > 4300 {
        return None;
    }
    let trimmed = digits.trim_start_matches('0');
    let trimmed = if trimmed.is_empty() { "0" } else { trimmed };
    Some(if negative && trimmed != "0" { format!("-{trimmed}") } else { trimmed.to_owned() })
}

/// `out_time_s`: how far decoding got, from an ffmpeg `-progress` line (`int(us) / 1e6`: the int
/// is made a float first, `OverflowError` past the largest float).
pub fn out_time_s(line: &str) -> Result<Option<f64>, Crash> {
    let Some(rest) = line.strip_prefix("out_time_us=") else {
        return Ok(None);
    };
    let Some(digits) = int_digits(rest) else {
        return Ok(None);
    };
    match digits.parse::<f64>() {
        Ok(f) if f.is_finite() => Ok(Some(f / 1e6)),
        _ => Err(crash("OverflowError: int too large to convert to float")),
    }
}

// ---------- whole seconds of any size ----------

/// An integer of any size: sign and decimal digits (no leading zeros; zero is not negative).
#[derive(Debug, Clone, PartialEq, Eq)]
struct BigInt {
    negative: bool,
    digits: Vec<u8>,
}

impl BigInt {
    /// The integer a whole float holds (Rust prints a float's exact decimal digits).
    fn of_whole(f: f64) -> Self {
        let text = format!("{:.0}", f.abs());
        Self::of_magnitude(f.is_sign_negative(), text.bytes().map(|b| b - b'0').collect())
    }

    fn of_magnitude(negative: bool, digits: Vec<u8>) -> Self {
        let first = digits.iter().position(|&d| d != 0).unwrap_or(digits.len());
        let digits = digits[first..].to_vec();
        Self { negative: negative && !digits.is_empty(), digits }
    }

    fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    /// `divmod(self, d)`: Python's floor division, the remainder in `0..d`.
    fn divmod(&self, d: u64) -> (Self, u64) {
        let mut quotient = Vec::with_capacity(self.digits.len());
        let mut rem: u64 = 0;
        for &digit in &self.digits {
            let cur = rem * 10 + u64::from(digit);
            #[allow(clippy::cast_possible_truncation)] // cur / d < 10
            quotient.push((cur / d) as u8);
            rem = cur % d;
        }
        if self.negative && rem != 0 {
            // -(q + 1), remainder d - r
            let mut carry = true;
            for digit in quotient.iter_mut().rev() {
                if !carry {
                    break;
                }
                if *digit == 9 {
                    *digit = 0;
                } else {
                    *digit += 1;
                    carry = false;
                }
            }
            if carry {
                quotient.insert(0, 1);
            }
            (Self::of_magnitude(true, quotient), d - rem)
        } else {
            (Self::of_magnitude(self.negative, quotient), rem)
        }
    }

    /// `f"{n:02d}"` (`width` 0 for plain `str`).
    fn format(&self, width: usize) -> String {
        let body: String = if self.is_zero() {
            "0".to_owned()
        } else {
            self.digits.iter().map(|d| char::from(b'0' + d)).collect()
        };
        let sign = if self.negative { "-" } else { "" };
        let pad = width.saturating_sub(body.len() + sign.len());
        format!("{sign}{}{body}", "0".repeat(pad))
    }
}

/// `timestamp`: `HH:MM:SS.mmm`, from `round(seconds * 1000)` milliseconds (half to even), never
/// below zero. `round` of NaN is a `ValueError` and of infinity an `OverflowError`, which the
/// reference doesn't catch.
pub fn timestamp(seconds: f64) -> Result<String, Crash> {
    let x = seconds * 1000.0;
    if x.is_nan() {
        return Err(crash("ValueError: cannot convert float NaN to integer"));
    }
    if x.is_infinite() {
        return Err(crash("OverflowError: cannot convert float infinity to integer"));
    }
    let r = x.round_ties_even();
    let ms = if r > 0.0 { BigInt::of_whole(r) } else { BigInt::of_magnitude(false, Vec::new()) };
    let (h, ms) = ms.divmod(3_600_000);
    let (m, ms) = (ms / 60_000, ms % 60_000);
    let (s, ms) = (ms / 1000, ms % 1000);
    Ok(format!("{}:{m:02}:{s:02}.{ms:03}", h.format(2)))
}

/// The adapter's `_clock`: `M:SS`, or `H:MM:SS` from an hour, of `int(seconds)` (Python's floor
/// `divmod`, so -3.5 s is `-1:59:57`).
pub fn clock(seconds: f64) -> Result<String, Crash> {
    if seconds.is_nan() {
        return Err(crash("ValueError: cannot convert float NaN to integer"));
    }
    if seconds.is_infinite() {
        return Err(crash("OverflowError: cannot convert float infinity to integer"));
    }
    let n = BigInt::of_whole(seconds.trunc());
    let (m, s) = n.divmod(60);
    let (h, m) = m.divmod(60);
    Ok(if h.is_zero() { format!("{m}:{s:02}") } else { format!("{}:{m:02}:{s:02}", h.format(0)) })
}

/// `to_vtt`: WebVTT, which plays as captions under the video in a browser and stays readable as
/// text. A cue's text may not hold the arrow, so `-->` becomes `->`.
pub fn to_vtt(segments: &[Segment]) -> Result<String, Crash> {
    let mut cues = Vec::with_capacity(segments.len());
    for s in segments {
        cues.push(format!(
            "{} --> {}\n{}",
            timestamp(s.start_s)?,
            timestamp(s.end_s)?,
            s.text.replace("-->", "->")
        ));
    }
    Ok(format!("WEBVTT\n\n{}\n", cues.join("\n\n")))
}

/// `text_of`: the segments' text, a line each.
pub fn text_of(segments: &[Segment]) -> String {
    segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn big_divmod_floors() {
        let n = BigInt::of_whole(-3.0);
        assert_eq!(n.divmod(60), (BigInt::of_whole(-1.0), 57));
        assert_eq!(BigInt::of_whole(-60.0).divmod(60), (BigInt::of_whole(-1.0), 0));
        assert_eq!(BigInt::of_whole(-0.0).format(2), "00");
        assert_eq!(clock(-3.5).unwrap(), "-1:59:57");
        assert_eq!(clock(-0.5).unwrap(), "0:00");
        assert_eq!(clock(3723.9).unwrap(), "1:02:03");
        assert_eq!(clock(59.0).unwrap(), "0:59");
        assert_eq!(clock(1e20).unwrap(), "27777777777777777:46:40");
    }

    #[test]
    fn timestamps_round_half_to_even() {
        assert_eq!(timestamp(3723.4567).unwrap(), "01:02:03.457");
        assert_eq!(timestamp(0.0005).unwrap(), "00:00:00.000");
        assert_eq!(timestamp(0.0015).unwrap(), "00:00:00.002");
        assert_eq!(timestamp(-5.0).unwrap(), "00:00:00.000");
        assert_eq!(timestamp(1e20).unwrap(), "27777777777777775:26:51.392");
        assert!(timestamp(f64::NAN).is_err());
    }

    #[test]
    fn ints_and_progress() {
        assert_eq!(int_digits(" +1_000 "), Some("1000".to_owned()));
        assert_eq!(int_digits("-0"), Some("0".to_owned()));
        assert_eq!(int_digits("\u{661}\u{660}"), Some("10".to_owned()));
        assert_eq!(int_digits("1__0"), None);
        assert_eq!(out_time_s("out_time_us=15000000"), Ok(Some(15.0)));
        assert_eq!(out_time_s("out_time_us=N/A"), Ok(None));
        assert!(out_time_s(&format!("out_time_us={}", "9".repeat(400))).is_err());
    }

    #[test]
    fn str_of_values() {
        let v = pyjson::loads_str(r#"[1, "a'b", {"k": null}, 1.5, true, 1e999]"#).unwrap();
        assert_eq!(str_of(&v), r#"[1, "a'b", {'k': None}, 1.5, True, inf]"#);
    }
}
