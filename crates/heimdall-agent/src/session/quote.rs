//! Whether evidence says what a finding claims (AI-009): the cited passage has to be in the text, and the
//! value in the passage. The model saw the text through the reader, on one line and without invisible
//! characters, so a passage is looked for in that form.

use heimdall_ftm::types::PropertyType;

use crate::guard::text::{Plain, invisible};

/// Where the passage is in the text, in characters, the end not included.
pub fn find(text: &str, passage: &str) -> Option<(usize, usize)> {
    let (text, at) = folded(text);
    let (passage, _) = folded(passage);
    if passage.is_empty() {
        return None;
    }
    let from = text.windows(passage.len()).position(|w| w == passage)?;
    Some((at[from], at[from + passage.len() - 1] + 1))
}

/// The characters that show, each run of space as one, with the place each comes from.
fn folded(text: &str) -> (Vec<char>, Vec<usize>) {
    let (mut out, mut at): (Vec<char>, Vec<usize>) = (Vec::new(), Vec::new());
    for (n, c) in text.chars().enumerate().filter(|(_, c)| !invisible(*c)) {
        let space = c.is_whitespace() || c.is_control();
        if space && out.last().is_none_or(|last| *last == ' ') {
            continue;
        }
        out.push(if space { ' ' } else { c });
        at.push(n);
    }
    if out.last() == Some(&' ') {
        out.pop();
        at.pop();
    }
    (out, at)
}

/// Whether the passage holds a property's value. A code (a country, a language) and a description are the
/// model's reading of it, and a date can be written in many ways: the operator compares those.
pub fn says(kind: PropertyType, value: &str, passage: &str) -> bool {
    use PropertyType as T;
    match kind {
        T::Country | T::Language | T::Gender | T::Topic | T::Mimetype | T::Text => true,
        T::Date | T::Number => {
            let groups = |t: &str| -> Vec<String> {
                let parts = t.split(|c: char| !c.is_ascii_digit()).map(|g| g.trim_start_matches('0'));
                parts.filter(|g| !g.is_empty()).map(str::to_owned).collect()
            };
            let said = groups(passage);
            groups(value).first().is_some_and(|first| said.contains(first))
        }
        T::Phone => {
            let digits = |t: &str| t.chars().filter(char::is_ascii_digit).collect::<String>();
            let (value, said) = (digits(value), digits(passage));
            // Its last digits: the prefix is written in many ways.
            let tail = &value[value.len().saturating_sub(7)..];
            tail.len() >= 5 && said.contains(tail)
        }
        _ => {
            let (value, said) = (Plain::new(value), Plain::new(passage));
            said.has(&value)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai009_a_passage_is_found_as_the_reader_showed_it() {
        let text = "Über uns:\n  Jane\u{200b} Doe,\tdirector  since 2019 ";
        assert_eq!(find(text, "Jane Doe, director since 2019"), Some((12, 43)));
        let found: String = text.chars().skip(12).take(43 - 12).collect();
        assert!(found.starts_with("Jane") && found.ends_with("2019"), "{found:?}");
        assert_eq!(find(text, "Über uns: Jane"), Some((0, 16)));
        for not in ["", " \n", "Jane Roe", "jane doe"] {
            assert_eq!(find(text, not), None, "{not}");
        }
    }

    #[test]
    fn ai009_a_value_has_to_be_in_its_passage() {
        use PropertyType as T;
        let said = "Call Jörg Müller, +49 (0)30 1234567, since 3 May 2019";
        assert!(says(T::Name, "jorg muller", said) && !says(T::Name, "Jane Doe", said));
        assert!(says(T::Phone, "+49301234567", said) && !says(T::Phone, "+49307654321", said));
        assert!(says(T::Date, "2019-05-03", said) && !says(T::Date, "2018-05-03", said));
        assert!(says(T::Country, "de", said) && says(T::Text, "He answers the phone", said));
        assert!(!says(T::Email, "jorg@muller.test", said) && !says(T::Name, "", said));
        assert!(!says(T::Phone, "12", "12"));
    }
}
