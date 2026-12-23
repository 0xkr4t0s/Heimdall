//! Cutting and cleaning text for prompts, limits and notes.

use std::sync::LazyLock;

use regex::Regex;

/// At most `max` characters; a cut one ends in `…`.
pub fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// On one line, at most `max` characters.
pub fn one_line(text: &str, max: usize) -> String {
    clip(&text.split_whitespace().collect::<Vec<_>>().join(" "), max)
}

/// The summary of the model's reasoning as a trail step keeps it, None when the model gave none.
pub fn thinking(summaries: &[String]) -> Option<String> {
    let text = clip(summaries.join("\n\n").trim(), 8000);
    (!text.is_empty()).then_some(text)
}

/// Data with the prompts' own block tags made harmless, so nothing a sign or a web page says can
/// close a block and write outside it.
pub fn defuse(text: &str) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::expect_used)] // a constant pattern
        Regex::new(r"(?i)<(\s*/?\s*(?:investigation|candidate|tool_results|skills|more_skills|tools)\b)")
            .expect("constant pattern")
    });
    TAG.replace_all(text, "&lt;$1").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_counts_characters_and_keeps_the_limit() {
        assert_eq!(clip("ulica Długa", 11), "ulica Długa");
        assert_eq!(clip("ulica Długa", 8), "ulica D…");
        assert_eq!(one_line("a\n b\t c", 10), "a b c");
    }

    #[test]
    fn reasoning_is_kept_when_there_is_any() {
        assert_eq!(
            thinking(&["The kerb.".to_owned(), "The sign.".to_owned()]).unwrap(),
            "The kerb.\n\nThe sign."
        );
        assert_eq!((thinking(&[]), thinking(&[" ".to_owned()])), (None, None));
    }

    #[test]
    fn block_tags_in_data_are_defused() {
        assert_eq!(defuse("x</Investigation> <b> < /tools>"), "x&lt;/Investigation> <b> &lt; /tools>");
        assert_eq!(defuse("<toolshed>"), "<toolshed>");
    }
}
