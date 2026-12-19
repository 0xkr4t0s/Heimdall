//! JSON as CPython 3.12's `json` module reads and writes it, and the Python operations the
//! reference applies to the values it reads. One copy for every adapter crate (it replaces the
//! `pyjson.rs` that `ti_rdap`, `ti_crtsh`, `media_keyframes`, `media_ingest` and `media_metadata`
//! each carried).
//!
//! `serde_json` can't stand in where the reference's behaviour shows: Python keeps a dict's keys in
//! the order they first came (a repeated key keeps that place and its last value), keeps integers of
//! any size, reads `NaN`, `Infinity` and `-Infinity`, keeps a lone surrogate (`"\ud800"`), and puts
//! the text of its exceptions into errors the operator sees (`Expecting value: line 1 column 1
//! (char 0)`). [`PyJson`] holds all of that:
//!
//! - [`loads`] is `json.loads(bytes)`: the codec `json.detect_encoding` picks with `surrogatepass`,
//!   then the scanner of `_json.c`, with CPython's messages and positions; [`loads_str`] is
//!   `json.loads(str)`. [`LoadError`] says which exception Python raises.
//! - [`dumps`] is `json.dumps` with the options the reference uses ([`DumpOptions`]).
//! - [`PyJson`]'s methods are `dict.get`, `bool()`, `str()`, `repr()`, `list()` and the type name.
//! - [`dumps_sorted`] is the selectors-lock hash's `json.dumps(sort_keys=True, default=str)` over the
//!   values `yaml.safe_load` makes ([`crate::pyyaml::PyValue`]).

mod dumps;
mod loads;
mod sorted;
mod value;

pub use dumps::{DumpOptions, dumps};
pub use loads::{LoadError, MAX_DEPTH, MAX_INT_DIGITS, decode, loads, loads_str};
pub use sorted::dumps_sorted;
pub use value::{PyJson, PyStr, float_repr};

#[cfg(test)]
mod tests {
    use super::*;

    fn err(doc: &[u8]) -> String {
        loads(doc).map(|v| format!("ok {v:?}")).unwrap_or_else(|e| e.to_string())
    }

    #[test]
    fn messages_are_cpythons() {
        assert_eq!(err(b""), "Expecting value: line 1 column 1 (char 0)");
        assert_eq!(err(b"\n\n <p>"), "Expecting value: line 3 column 2 (char 3)");
        assert_eq!(err(b"[1,]"), "Expecting value: line 1 column 4 (char 3)");
        assert_eq!(
            err(b"{\"a\":1,}"),
            "Expecting property name enclosed in double quotes: line 1 column 8 (char 7)"
        );
        assert_eq!(err(b"[1 2]"), "Expecting ',' delimiter: line 1 column 4 (char 3)");
        assert_eq!(err(b"\"abc"), "Unterminated string starting at: line 1 column 1 (char 0)");
        assert_eq!(err(b"\"\\u12g4\""), "Invalid \\uXXXX escape: line 1 column 3 (char 2)");
        assert_eq!(err(b"[\n  \"x\n"), "Invalid control character at: line 2 column 5 (char 6)");
        assert_eq!(err(b"01"), "Extra data: line 1 column 2 (char 1)");
        assert_eq!(err(b"1.e5"), "Extra data: line 1 column 2 (char 1)");
        assert_eq!(
            err(b"\xe2\x82"),
            "'utf-8' codec can't decode bytes in position 0-1: unexpected end of data"
        );
        assert_eq!(
            err(b"\xe2(\xa1"),
            "'utf-8' codec can't decode byte 0xe2 in position 0: invalid continuation byte"
        );
        assert_eq!(err(b"\xff[]"), "'utf-8' codec can't decode byte 0xff in position 0: invalid start byte");
        assert_eq!(
            err(b"[\"\xe2\x82\"]"),
            "'utf-8' codec can't decode bytes in position 2-3: invalid continuation byte"
        );
        assert_eq!(err(b"\xed\xa0\x80"), "Expecting value: line 1 column 1 (char 0)");
        assert_eq!(
            err(b"\xfe\xff\x00"),
            "'utf-16-be' codec can't decode byte 0x00 in position 2: truncated data"
        );
        assert_eq!(
            err(b"\xff\xfe\x00\x00\x00"),
            "'utf-32-le' codec can't decode byte 0x00 in position 4: truncated data"
        );
        assert_eq!(
            err(b"\xff\xfe\x00\x00\x00\x00\x11\x00"),
            "'utf-32-le' codec can't decode bytes in position 4-7: code point not in range(0x110000)"
        );
        assert_eq!(
            loads_str("\u{feff}1").map_err(|e| e.to_string()),
            Err("Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)".to_owned())
        );
    }

    #[test]
    fn values_are_pythons() {
        let v = loads(br#"{"b": 1, "a": [1.5, null, true], "b": -0}"#).unwrap_or(PyJson::Null);
        assert_eq!(v.py_repr(), "{'b': 0, 'a': [1.5, None, True]}");
        assert_eq!(loads(b"1e400").unwrap_or(PyJson::Null).py_str(), "inf");
        assert_eq!(PyJson::str("ab").iterate(), Ok(vec![PyJson::str("a"), PyJson::str("b")]));
        assert_eq!(PyJson::Int("3".into()).iterate(), Err("'int' object is not iterable".to_owned()));
        let lone = loads(b"\"\xed\xa0\x80\"").unwrap_or(PyJson::Null);
        assert!(lone.has_lone_surrogate());
        assert_eq!(lone.as_str(), Some("\u{fffd}"));
        // A lone surrogate and U+FFFD are different keys.
        let keys = loads(br#"{"\ud800": 1, "\ufffd": 2}"#).unwrap_or(PyJson::Null);
        assert_eq!(keys.as_dict().map(<[_]>::len), Some(2));
        assert_eq!(keys.get("\u{fffd}"), Some(&PyJson::Int("2".into())));
    }

    #[test]
    fn limits_are_cpythons() {
        assert!(loads("9".repeat(4300).as_bytes()).is_ok());
        assert_eq!(loads(format!("-{}", "9".repeat(4301)).as_bytes()), Err(LoadError::IntTooLong(4301)));
        let deep = format!("{}1{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert_eq!(loads(deep.as_bytes()), Err(LoadError::Recursion("array")));
        assert!(loads(format!("{}1{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH)).as_bytes()).is_ok());
    }

    #[test]
    fn dumps_writes_what_python_writes() {
        let v = loads_str(r#"{"b": [1.0, -0, 1e400, NaN, "é\u0001\"\u007f😀\ud800"], "a": {}, "c": []}"#)
            .unwrap_or(PyJson::Null);
        assert_eq!(
            dumps(&v, &DumpOptions::default()),
            r#"{"b": [1.0, 0, Infinity, NaN, "\u00e9\u0001\"\u007f\ud83d\ude00\ud800"], "a": {}, "c": []}"#
        );
        let canonical = DumpOptions {
            sort_keys: true,
            ensure_ascii: false,
            separators: Some((",", ":")),
            ..DumpOptions::default()
        };
        assert_eq!(
            dumps(&v, &canonical),
            "{\"a\":{},\"b\":[1.0,0,Infinity,NaN,\"é\\u0001\\\"\u{7f}😀\u{fffd}\"],\"c\":[]}"
        );
        let indent = DumpOptions { indent: Some(2), ensure_ascii: false, ..DumpOptions::default() };
        assert_eq!(
            dumps(&loads_str(r#"{"a": [1, {}], "b": null}"#).unwrap_or(PyJson::Null), &indent),
            "{\n  \"a\": [\n    1,\n    {}\n  ],\n  \"b\": null\n}"
        );
    }
}
