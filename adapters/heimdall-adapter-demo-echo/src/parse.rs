//! Pure functions: raw input to normalised results (04 §3 rule 2). No I/O here. Port of
//! `demo_echo/parse.py`.

use serde::{Deserialize, Serialize};

/// One echoed line: the adapter's result type (`EchoResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EchoResult {
    pub step: i64,
    pub total: i64,
    pub text: String,
}

/// `echo_lines(message, steps, prefix)`: `steps` lines `"<prefix> <i>/<steps>: <message>"`, none
/// when `steps` is below 1.
pub fn echo_lines(message: &str, steps: i64, prefix: &str) -> Vec<EchoResult> {
    if steps < 1 {
        return Vec::new();
    }
    (1..=steps)
        .map(|i| EchoResult { step: i, total: steps, text: format!("{prefix} {i}/{steps}: {message}") })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_count_up_to_steps() {
        let lines = echo_lines("m", 2, "p");
        assert_eq!(lines[1], EchoResult { step: 2, total: 2, text: "p 2/2: m".to_owned() });
        assert!(echo_lines("m", -1, "p").is_empty());
    }
}
