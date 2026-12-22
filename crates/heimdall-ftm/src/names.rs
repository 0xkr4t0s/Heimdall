//! Picking the name to show for an entity that has several, as FollowTheMoney's caption does
//! (rigour's `pick_name`): the spelling closest to all the others, preferring one a reader of
//! Latin script can read, in the best-looking case.

use std::collections::HashMap;

use unicode_script::{Script, UnicodeScript};

use crate::data::TRANSLITERATION;
use crate::pystr;

/// Names are compared on their first characters only.
const MAX_NAME_LENGTH: usize = 384;

/// The scripts rigour transliterates to Latin.
pub(crate) fn latinizable(script: Script) -> bool {
    matches!(
        script,
        Script::Latin
            | Script::Cyrillic
            | Script::Greek
            | Script::Armenian
            | Script::Georgian
            | Script::Hangul
    )
}

/// The scripts of the letters and numbers in `text`; punctuation, spaces and digits have none.
pub(crate) fn text_scripts(text: &str) -> Vec<Script> {
    let mut scripts = Vec::new();
    for c in text.chars().filter(|&c| pystr::is_alnum(c)) {
        let script = c.script();
        if !matches!(script, Script::Common | Script::Inherited | Script::Unknown)
            && !scripts.contains(&script)
        {
            scripts.push(script);
        }
    }
    scripts
}

/// How much of the text's letters a reader of Latin script can read: Latin counts in full,
/// Cyrillic and Greek for 0.3.
fn latin_share(text: &str) -> f64 {
    let (mut latin, mut letters) = (0.0, 0_u32);
    for c in text.chars().filter(|c| c.is_alphabetic()) {
        letters += 1;
        latin += match c.script() {
            Script::Latin => 1.0,
            Script::Cyrillic | Script::Greek => 0.3,
            _ => 0.0,
        };
    }
    if letters == 0 { 0.0 } else { latin / f64::from(letters) }
}

/// rigour's `maybe_ascii` for a text in latinizable scripts, one character at a time. That is
/// what ICU does for Latin, Cyrillic and Georgian; Greek, Armenian and Hangul rules also look at
/// the neighbours, so their result here can differ by a letter. [`pick_name`] uses it to let
/// spellings in different scripts vote for each other, `heimdall-sanctions` to compare names.
/// Characters of other scripts stay as they are.
pub fn ascii_form(text: &str) -> String {
    if text.is_ascii() {
        return text.to_owned();
    }
    let table = &*TRANSLITERATION;
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c as u32 {
            syllable @ 0xAC00..=0xD7A3 => {
                let index = (syllable - 0xAC00) as usize;
                for part in [
                    table.hangul_lead.get(index / 588),
                    table.hangul_vowel.get(index % 588 / 28),
                    table.hangul_tail.get(index % 28),
                ] {
                    out.push_str(part.map_or("", String::as_str));
                }
            }
            _ => match table.chars.get(&c) {
                Some(ascii) => out.push_str(ascii),
                None => out.push(c),
            },
        }
    }
    out
}

/// A bad-case penalty per character: a word that doesn't start with a capital costs 2, a capital
/// inside a word 1. Lower is better.
fn case_error_score(text: &str) -> f64 {
    let (mut errors, mut total) = (0.0, 0.0);
    let mut new_word = true;
    for c in text.chars() {
        total += 1.0;
        errors += 1.0;
        if !c.is_alphabetic() {
            new_word = true;
        } else if new_word {
            if !c.is_uppercase() {
                errors += 2.0;
            }
            new_word = false;
        } else if c.is_uppercase() {
            errors += 1.0;
        }
    }
    if total == 0.0 { 0.0 } else { errors / total }
}

fn levenshtein(left: &[char], right: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=right.len()).collect();
    for (i, a) in left.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, b) in right.iter().enumerate() {
            let substitution = diagonal + usize::from(a != b);
            diagonal = row[j + 1];
            row[j + 1] = substitution.min(diagonal + 1).min(row[j] + 1);
        }
    }
    row[right.len()]
}

/// The forms ordered by how close each is to all the others, weighted: the centroid first. Ties
/// keep the order the forms were first seen in.
fn levenshtein_pick(forms: &[(String, f64)]) -> Vec<usize> {
    let chars: Vec<Vec<char>> =
        forms.iter().map(|(form, _)| form.chars().take(MAX_NAME_LENGTH).collect()).collect();
    let mut scores = vec![0.0; forms.len()];
    for i in 0..forms.len() {
        for j in i + 1..forms.len() {
            let distance = levenshtein(&chars[i], &chars[j]);
            let base = chars[i].len().max(chars[j].len()).max(1);
            let similarity = 1.0 - distance as f64 / base as f64;
            scores[i] += similarity * forms[i].1;
            scores[j] += similarity * forms[j].1;
        }
    }
    let mut order: Vec<usize> = (0..forms.len()).collect();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    order
}

/// rigour's `pick_name`: the best name to display out of several spellings of one name, `None`
/// when every one is blank.
pub fn pick_name<S: AsRef<str>>(names: &[S]) -> Option<String> {
    let mut sorted: Vec<&str> = names.iter().map(AsRef::as_ref).collect();
    sorted.sort_unstable();

    // Spellings in different scripts vote for the same ASCII form, which only matters when the
    // names are in more than one script.
    let mut scripts = Vec::new();
    for name in &sorted {
        for script in text_scripts(name) {
            if !scripts.contains(&script) {
                scripts.push(script);
            }
        }
    }
    let cross_script = scripts.len() > 1;

    let mut forms: Vec<(String, f64)> = Vec::new();
    let mut form_index: HashMap<String, usize> = HashMap::new();
    let mut candidates: HashMap<String, Vec<&str>> = HashMap::new();
    let mut latin_names: Vec<&str> = Vec::new();
    let mut add = |form: &str, weight: f64| match form_index.get(form) {
        Some(&at) => forms[at].1 += weight,
        None => {
            form_index.insert(form.to_owned(), forms.len());
            forms.push((form.to_owned(), weight));
        }
    };

    for &name in &sorted {
        let form = pystr::casefold(name.trim());
        if form.is_empty() {
            continue;
        }
        let share = latin_share(name);
        if share > 0.85 {
            latin_names.push(name);
        }
        let weight = 1.0 + share;
        add(&form, weight);
        let bucket = candidates.entry(form.clone()).or_default();
        if !bucket.contains(&name) {
            bucket.push(name);
        }
        if cross_script && text_scripts(&form).into_iter().all(latinizable) {
            let norm = ascii_form(&form);
            if norm.chars().count() > 2 {
                add(&norm, weight);
                if norm != form {
                    let bucket = candidates.entry(norm).or_default();
                    if !bucket.contains(&name) {
                        bucket.push(name);
                    }
                }
            }
        }
    }
    if let [only] = latin_names.as_slice() {
        return Some((*only).to_owned());
    }

    for at in levenshtein_pick(&forms) {
        let Some(bucket) = candidates.get(&forms[at].0) else { continue };
        // Readable first, then the best case, then the shorter, then the alphabet.
        let best = bucket.iter().min_by(|a, b| {
            latin_share(b)
                .total_cmp(&latin_share(a))
                .then_with(|| case_error_score(a).total_cmp(&case_error_score(b)))
                .then_with(|| a.chars().count().cmp(&b.chars().count()))
                .then_with(|| a.cmp(b))
        });
        if let Some(best) = best {
            return Some((*best).to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_names_pick_nothing() {
        assert_eq!(pick_name::<&str>(&[]), None);
        assert_eq!(pick_name(&["", "   "]), None);
    }

    #[test]
    fn the_only_latin_name_wins() {
        assert_eq!(
            pick_name(&["Владимир Путин", "Vladimir Putin", "Владимир Путин"]).as_deref(),
            Some("Vladimir Putin")
        );
    }

    #[test]
    fn the_centroid_wins_in_its_best_case() {
        let names = ["GAZPROM", "Gazprom", "gazprom", "Gazprom OAO", "Gasprom"];
        assert_eq!(pick_name(&names).as_deref(), Some("Gazprom"));
    }

    #[test]
    fn edit_distance_counts_single_edits() {
        let d =
            |a: &str, b: &str| levenshtein(&a.chars().collect::<Vec<_>>(), &b.chars().collect::<Vec<_>>());
        assert_eq!((d("kitten", "sitting"), d("", "abc"), d("abc", "abc"), d("flaw", "lawn")), (3, 3, 0, 2));
    }
}
