//! How well a listed entity fits one of the case, 0 to 1, with what the score is made of. Pure.
//!
//! The better of the best pair of names and a shared identifier, moved by what else both sides
//! say: birth date, country, gender, LEI, numbers in an organisation's name. The rules and numbers
//! are in docs/03 §11; they follow the shape of OpenSanctions' own `logic-v2` matcher (names carry
//! the score, contradictions take from it), not its code.

use std::collections::BTreeSet;

use serde::Serialize;

use heimdall_ftm::{normalize, numbers_are_national};

use crate::names::{Kind, Name, Word};

/// A match below this isn't shown unless asked for.
pub const DEFAULT_MIN_SCORE: f64 = 0.7;

/// The same number on both sides.
const IDENTIFIER: f64 = 0.95;
/// The same number of two organisations in a country without one national register, where another
/// court or state may have given it to somebody else.
const LOCAL_NUMBER: f64 = 0.7;
/// An alias the source calls weak only counts when it is the same, and then for less.
const WEAK_NAME: f64 = 0.8;
/// One word in common while either side has more: "Ali" is no match for "Ali Hassan".
const ONE_WORD: f64 = 0.6;
/// A name of one word shorter than this has to be the same: "Dias" is no match for "DIS".
const SHORT_WORD: usize = 6;
/// Words that sound the same still need this share of letters in common: "Reid" isn't "Ruth".
const SOUND_LETTERS: f64 = 0.5;
/// The same words with other spacing.
const RESPACED: f64 = 0.95;
/// What a word of the case's name weighs when the listed name lacks it, and the other way round.
/// Lists often have more given names than a document does.
const MISSING_HERE: f64 = 0.2;
const MISSING_THERE: f64 = 0.8;

const BIRTH_DATE_AGREES: f64 = 0.05;
const BIRTH_YEAR_DIFFERS: f64 = -0.25;
const BIRTH_DAY_DIFFERS: f64 = -0.1;
const COUNTRY_DIFFERS: f64 = -0.1;
const GENDER_DIFFERS: f64 = -0.2;
const NUMBER_DIFFERS: f64 = -0.3;
/// Two LEIs are two companies, whatever else they share.
const LEI_DIFFERS: f64 = -0.3;

/// What is compared, of the case's entity and of the listed one alike.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub kind: Kind,
    pub names: Vec<Name>,
    pub weak_names: Vec<Name>,
    /// In the form [`identifier`] gives.
    pub identifiers: BTreeSet<String>,
    /// `YYYY`, `YYYY-MM` or `YYYY-MM-DD`, or longer.
    pub birth_dates: Vec<String>,
    /// Lower-case codes.
    pub countries: BTreeSet<String>,
    pub genders: BTreeSet<String>,
}

/// The two names that fit best.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NameFit {
    /// The name in the case.
    pub name: String,
    pub listed: String,
    pub score: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Aspect {
    BirthDate,
    Country,
    Gender,
    Number,
    Lei,
}

/// Something beside the name that moved the score.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Adjustment {
    pub aspect: Aspect,
    pub agrees: bool,
    pub points: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fit {
    pub score: f64,
    pub name: Option<NameFit>,
    /// The identifiers both have.
    pub identifiers: Vec<String>,
    pub adjustments: Vec<Adjustment>,
}

/// An identifier as it is compared: letters and digits only, upper case. `None` for one too short to
/// tell two holders apart.
pub fn identifier(value: &str) -> Option<String> {
    let text: String = value.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_uppercase).collect();
    let digits = text.chars().filter(char::is_ascii_digit).count();
    (text.chars().count() >= 5 && digits >= 2 && text.len() <= 64).then_some(text)
}

/// How well `listed` fits `mine`; `None` when neither a name nor an identifier links them.
pub fn fit(mine: &Profile, listed: &Profile) -> Option<Fit> {
    let name = best_name(mine, listed);
    let (my_countries, their_countries) = (countries(mine), countries(listed));
    let countries_differ = differ(&my_countries, &their_countries);
    let leis_differ = differ(&leis(mine), &leis(listed));
    // An LEI is unique in the world, other numbers only within a country; and a register number that
    // two LEIs were filed under names neither (as entity resolution has it, 03 §5).
    let identifiers: Vec<String> = mine
        .identifiers
        .intersection(&listed.identifiers)
        .filter(|id| is_lei(id) || !(countries_differ || leis_differ))
        .cloned()
        .collect();
    let local = mine.kind == Kind::Organisation
        && my_countries.union(&their_countries).any(|c| !numbers_are_national(c))
        && !identifiers.iter().any(|id| is_lei(id));
    let linked = match (identifiers.is_empty(), local) {
        (true, _) => 0.0,
        (false, true) => LOCAL_NUMBER,
        (false, false) => IDENTIFIER,
    };
    let main = name.as_ref().map_or(0.0, |n| n.score).max(linked);
    if main <= 0.0 {
        return None;
    }
    let mut adjustments = Vec::new();
    let mut adjust = |aspect, points: f64| {
        adjustments.push(Adjustment { aspect, agrees: points > 0.0, points });
    };
    if let Some(points) = birth_dates(&mine.birth_dates, &listed.birth_dates) {
        adjust(Aspect::BirthDate, points);
    }
    if countries_differ {
        adjust(Aspect::Country, COUNTRY_DIFFERS);
    }
    if differ(&mine.genders, &listed.genders) {
        adjust(Aspect::Gender, GENDER_DIFFERS);
    }
    if mine.kind == Kind::Organisation
        && let Some(n) = &name
        && numbers_differ(&n.name, &n.listed)
    {
        adjust(Aspect::Number, NUMBER_DIFFERS);
    }
    if leis_differ {
        adjust(Aspect::Lei, LEI_DIFFERS);
    }
    let moved: f64 = adjustments.iter().map(|a| a.points).sum();
    let score = ((main + moved).clamp(0.0, 1.0) * 1000.0).round() / 1000.0;
    Some(Fit { score, name, identifiers, adjustments })
}

fn is_lei(identifier: &str) -> bool {
    normalize::lei(identifier).is_ok()
}

fn leis(profile: &Profile) -> BTreeSet<&str> {
    profile.identifiers.iter().map(String::as_str).filter(|id| is_lei(id)).collect()
}

/// The countries, without a part of one (`us-de` is `us`).
fn countries(profile: &Profile) -> BTreeSet<&str> {
    profile.countries.iter().map(|c| c.split_once('-').map_or(c.as_str(), |(country, _)| country)).collect()
}

fn differ<T: Ord>(a: &BTreeSet<T>, b: &BTreeSet<T>) -> bool {
    !a.is_empty() && !b.is_empty() && a.is_disjoint(b)
}

fn best_name(mine: &Profile, listed: &Profile) -> Option<NameFit> {
    let mut best: Option<(f64, &Name, &Name)> = None;
    for a in &mine.names {
        for b in &listed.names {
            let score = names(mine.kind, a, b);
            if score > best.map_or(0.0, |(s, ..)| s) {
                best = Some((score, a, b));
            }
        }
    }
    let weak = |a: &Name, b: &Name| !a.joined.is_empty() && a.joined == b.joined;
    let pairs = mine
        .names
        .iter()
        .flat_map(|a| listed.weak_names.iter().map(move |b| (a, b)))
        .chain(mine.weak_names.iter().flat_map(|a| listed.names.iter().map(move |b| (a, b))));
    for (a, b) in pairs {
        if weak(a, b) && WEAK_NAME > best.map_or(0.0, |(s, ..)| s) {
            best = Some((WEAK_NAME, a, b));
        }
    }
    best.map(|(score, a, b)| NameFit {
        name: a.original.clone(),
        listed: b.original.clone(),
        score: (score * 1000.0).round() / 1000.0,
    })
}

/// How alike two names are. Word order doesn't count.
fn names(kind: Kind, mine: &Name, listed: &Name) -> f64 {
    if mine.words.is_empty() || listed.words.is_empty() {
        return 0.0;
    }
    if mine.joined == listed.joined {
        return if mine.words.len() == listed.words.len() { 1.0 } else { RESPACED };
    }
    // The best pairs first, each word used once.
    let mut pairs: Vec<(f64, usize, usize)> = Vec::new();
    for (i, a) in mine.words.iter().enumerate() {
        for (j, b) in listed.words.iter().enumerate() {
            let alike = words(kind, a, b);
            if alike > 0.0 {
                pairs.push((alike, i, j));
            }
        }
    }
    pairs.sort_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    let mut used = (vec![false; mine.words.len()], vec![false; listed.words.len()]);
    let (mut alike, mut total, mut telling) = (0.0, 0.0, 0);
    let mut short_slip = false;
    for (score, i, j) in pairs {
        if used.0[i] || used.1[j] {
            continue;
        }
        (used.0[i], used.1[j]) = (true, true);
        let weight = mine.words[i].weight.min(listed.words[j].weight);
        alike += score * weight;
        total += weight;
        if weight >= 1.0 {
            telling += 1;
            let chars = |word: &Word| word.text.chars().count();
            short_slip |= score < 1.0 && chars(&mine.words[i]).min(chars(&listed.words[j])) < SHORT_WORD;
        }
    }
    if total == 0.0 {
        return 0.0;
    }
    let missing = |words: &[Word], used: &[bool]| -> (f64, bool) {
        let left = words.iter().zip(used).filter(|(_, used)| !**used).map(|(w, _)| w.weight);
        left.fold((0.0, false), |(sum, telling), w| (sum + w, telling || w >= 1.0))
    };
    let (there, there_telling) = missing(&mine.words, &used.0);
    let (here, here_telling) = missing(&listed.words, &used.1);
    let score = alike / (total + there * MISSING_THERE + here * MISSING_HERE);
    if telling <= 1 && (there_telling || here_telling || short_slip) { score.min(ONE_WORD) } else { score }
}

/// How alike two words are: 1 for the same, 0 for unrelated ones.
fn words(kind: Kind, a: &Word, b: &Word) -> f64 {
    if a.text == b.text {
        return 1.0;
    }
    if a.has_digit() || b.has_digit() {
        return 0.0;
    }
    let (x, y): (Vec<char>, Vec<char>) = (a.text.chars().collect(), b.text.chars().collect());
    let (short, long) = (x.len().min(y.len()), x.len().max(y.len()));
    if short == 1 {
        // An initial.
        return if kind == Kind::Person && x[0] == y[0] { 0.5 } else { 0.0 };
    }
    let edits = distance(&x, &y);
    let same = 1.0 - edits as f64 / long as f64;
    // Spelled differently, sounds the same.
    let sounds_alike = !a.sound.is_empty() && a.sound == b.sound && same >= SOUND_LETTERS;
    let sound = if sounds_alike { 0.2 + 0.8 * same } else { 0.0 };
    let allowed = if short < 4 { 0 } else { (short / 4).min(3) };
    let slip = if edits <= allowed { 1.0 - 1.5 * edits as f64 / long as f64 } else { 0.0 };
    sound.max(slip)
}

/// Edits between two words, a swap of neighbours counting as one.
fn distance(a: &[char], b: &[char]) -> usize {
    let width = b.len() + 1;
    let mut rows = vec![0_usize; width * (a.len() + 1)];
    for (j, cell) in rows.iter_mut().take(width).enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        rows[i * width] = i;
        for j in 1..=b.len() {
            let at = i * width + j;
            let change = rows[at - width - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut best = change.min(rows[at - 1] + 1).min(rows[at - width] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[at - 2 * width - 2] + 1);
            }
            rows[at] = best;
        }
    }
    rows[width * (a.len() + 1) - 1]
}

/// The kindest reading of two sets of birth dates; `None` when one is empty.
fn birth_dates(mine: &[String], listed: &[String]) -> Option<f64> {
    let mut best: Option<f64> = None;
    for a in mine {
        for b in listed {
            let (Some(year_a), Some(year_b)) = (a.get(..4), b.get(..4)) else { continue };
            let points = if year_a != year_b {
                BIRTH_YEAR_DIFFERS
            } else {
                match (a.get(5..10), b.get(5..10)) {
                    // Lists hold dates with day and month swapped.
                    (Some(x), Some(y)) if x == y || (x.get(..2), x.get(3..)) == (y.get(3..), y.get(..2)) => {
                        BIRTH_DATE_AGREES
                    }
                    (Some(_), Some(_)) => BIRTH_DAY_DIFFERS,
                    // Only the year is known on one side: no contradiction, and little support.
                    _ => 0.0,
                }
            };
            best = Some(best.map_or(points, |b| b.max(points)));
        }
    }
    best.filter(|points| *points != 0.0)
}

/// "School 5" and "School 6".
fn numbers_differ(a: &str, b: &str) -> bool {
    let numbers = |text: &str| -> BTreeSet<String> {
        Name::new(text, Kind::Organisation)
            .words
            .into_iter()
            .filter(Word::has_digit)
            .map(|w| w.text)
            .collect()
    };
    differ(&numbers(a), &numbers(b))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn profile(kind: Kind, names: &[&str]) -> Profile {
        Profile {
            kind,
            names: names.iter().map(|n| Name::new(n, kind)).collect(),
            weak_names: Vec::new(),
            identifiers: BTreeSet::new(),
            birth_dates: Vec::new(),
            countries: BTreeSet::new(),
            genders: BTreeSet::new(),
        }
    }

    fn person(name: &str) -> Profile {
        profile(Kind::Person, &[name])
    }

    fn score(kind: Kind, mine: &str, listed: &str) -> f64 {
        fit(&profile(kind, &[mine]), &profile(kind, &[listed])).map_or(0.0, |f| f.score)
    }

    fn set(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|v| (*v).to_owned()).collect()
    }

    #[test]
    fn inv006_the_same_name_is_a_full_match_in_any_order_or_script() {
        for (mine, listed) in [
            ("Sergey Shchukin", "SHCHUKIN, Sergey"),
            ("Сергей Щукин", "Sergey Shchukin"),
            ("José Müller", "Jose Muller"),
            ("王小明", "王小明"),
        ] {
            assert_eq!(score(Kind::Person, mine, listed), 1.0, "{mine} / {listed}");
        }
        assert_eq!(score(Kind::Person, "Abd al-Rahman Doe", "Abdalrahman Doe"), RESPACED);
        assert_eq!(score(Kind::Organisation, "Northwind Ltd.", "The Northwind Company LLC"), 1.0);
    }

    #[test]
    fn inv006_other_spellings_and_slips_stay_above_the_default() {
        for (mine, listed) in [
            ("Mohammed Fulani", "Muhammad Fulani"),
            ("Sergei Schukin", "Sergey Shchukin"),
            ("Ivan Petrovski", "Ivan Petrovsky"),
            ("Ivan Petrvoski", "Ivan Petrovski"),
            ("Ivan Petrovski", "Ivan Sergeyevich Petrovski"),
            ("Yusuf Fulani", "Youssef Fulani"),
            ("Mohammed Gadafi", "Mohammed Qadhafi"),
        ] {
            let score = score(Kind::Person, mine, listed);
            assert!((DEFAULT_MIN_SCORE..1.0).contains(&score), "{mine} / {listed}: {score}");
        }
    }

    #[test]
    fn inv006_what_only_shares_a_part_stays_below_the_default() {
        for (kind, mine, listed) in [
            (Kind::Person, "John Doe", "John Roe"),
            (Kind::Person, "Fulani", "Mohammed Fulani"),
            (Kind::Person, "Mohammed Fulani", "Mohammed"),
            (Kind::Person, "J. Doe", "John Roe"),
            (Kind::Person, "Ivan Petrovski", "Petra Ivanova"),
            (Kind::Person, "Li Wei", "Lu Wen"),
            // The same sound, few letters in common.
            (Kind::Person, "Ruth Doe", "Doe Reid"),
            (Kind::Person, "Tracy Roe", "Darius Roe"),
            (Kind::Organisation, "Dias Ltd.", "DIS"),
            (Kind::Organisation, "Marty", "Martha"),
            (
                Kind::Organisation,
                "International Trading Company Alpha",
                "International Trading Company Omega",
            ),
            (Kind::Organisation, "National Development Bank", "National Bank Rosebud"),
            (Kind::Organisation, "Factory 5", "Factory 6"),
        ] {
            let score = score(kind, mine, listed);
            assert!(score < DEFAULT_MIN_SCORE, "{mine} / {listed}: {score}");
        }
    }

    #[test]
    fn inv006_birth_dates_countries_and_genders_move_the_score() {
        let mut mine = person("Mohammed Fulani");
        let mut listed = person("Muhammad Fulani");
        let base = fit(&mine, &listed).unwrap().score;
        let with = |mine: &Profile, listed: &Profile| {
            let found = fit(mine, listed).unwrap();
            (((found.score - base) * 100.0).round() / 100.0, found.adjustments)
        };
        mine.birth_dates = vec!["1970-03-04".to_owned()];
        for (date, points) in [
            ("1970-03-04", BIRTH_DATE_AGREES),
            ("1970-04-03", BIRTH_DATE_AGREES),
            ("1970-08-09", BIRTH_DAY_DIFFERS),
            ("1971", BIRTH_YEAR_DIFFERS),
        ] {
            listed.birth_dates = vec![date.to_owned()];
            let (moved, why) = with(&mine, &listed);
            assert_eq!(moved, points, "{date}");
            assert_eq!(why, [Adjustment { aspect: Aspect::BirthDate, agrees: points > 0.0, points }]);
        }
        // Only the year, and it fits: nothing to say.
        listed.birth_dates = vec!["1970".to_owned()];
        assert_eq!(with(&mine, &listed), (0.0, vec![]));
        // One of several fits.
        listed.birth_dates = vec!["1960".to_owned(), "1970-03-04".to_owned()];
        assert_eq!(with(&mine, &listed).0, BIRTH_DATE_AGREES);

        listed.birth_dates.clear();
        mine.countries = set(&["de"]);
        listed.countries = set(&["ru", "by"]);
        mine.genders = set(&["male"]);
        listed.genders = set(&["female"]);
        assert_eq!(with(&mine, &listed).0, -0.3);
        listed.countries = set(&["ru", "de"]);
        listed.genders = set(&["male"]);
        assert_eq!(with(&mine, &listed), (0.0, vec![]));
    }

    #[test]
    fn inv006_an_identifier_links_what_no_name_does() {
        let mut mine = profile(Kind::Organisation, &["Northwind"]);
        let mut listed = profile(Kind::Organisation, &["Romashka"]);
        assert_eq!(fit(&mine, &listed), None);
        mine.identifiers = set(&["1027700000000"]);
        listed.identifiers = set(&["1027700000000", "7700000000"]);
        let found = fit(&mine, &listed).unwrap();
        assert_eq!(
            (found.score, found.name, found.identifiers),
            (IDENTIFIER, None, vec!["1027700000000".to_owned()])
        );
        // A register of one state or court may not be the other's.
        mine.countries = set(&["us-de"]);
        listed.countries = set(&["us"]);
        assert_eq!(fit(&mine, &listed).unwrap().score, LOCAL_NUMBER);
        // The same number in two countries' registers is two companies.
        mine.countries = set(&["gb"]);
        listed.countries = set(&["ru"]);
        assert_eq!(fit(&mine, &listed), None);
    }

    #[test]
    fn inv006_identifiers_are_compared_without_their_punctuation() {
        assert_eq!(identifier("10-277 000/00a").as_deref(), Some("1027700000A"));
        assert_eq!((identifier("1234"), identifier("ABCDEF"), identifier("")), (None, None, None));
    }

    #[test]
    fn inv006_two_leis_are_two_companies_whatever_their_register_number() {
        const ONE: &str = "529900T8BM49AURSDO55";
        const OTHER: &str = "5493001KJTIIGC8Y1R12";
        let company = |name: &str, country: &str, ids: &[&str]| {
            let mut out = profile(Kind::Organisation, &[name]);
            out.countries = set(&[country]);
            out.identifiers = set(ids);
            out
        };
        let mine = company("Northwind", "gb", &[ONE, "00445790"]);
        assert_eq!(fit(&mine, &company("Romashka", "gb", &[OTHER, "00445790"])), None);
        // Of the same name, it is still worth a look, and says why it may be wrong.
        let found = fit(&mine, &company("Northwind", "gb", &[OTHER, "00445790"])).unwrap();
        assert_eq!((found.score, found.identifiers), (0.7, vec![]));
        assert_eq!(
            found.adjustments,
            [Adjustment { aspect: Aspect::Lei, agrees: false, points: LEI_DIFFERS }]
        );
        // One LEI is one company in any country, and one side without an LEI goes by the number.
        assert_eq!(fit(&mine, &company("Romashka", "cy", &[ONE])).unwrap().score, 0.85);
        assert_eq!(fit(&mine, &company("Romashka", "gb", &["00445790"])).unwrap().score, IDENTIFIER);
    }

    #[test]
    fn inv006_a_weak_alias_counts_only_when_it_is_the_same() {
        let mine = person("Abu Fulan");
        let mut listed = person("Ivan Petrovski");
        listed.weak_names = vec![Name::new("Abu Fulan", Kind::Person)];
        assert_eq!(fit(&mine, &listed).unwrap().score, WEAK_NAME);
        listed.weak_names = vec![Name::new("Abu Fulaan", Kind::Person)];
        assert_eq!(fit(&mine, &listed), None);
    }

    #[test]
    fn inv006_different_numbers_in_two_names_count_against_them() {
        let found = fit(
            &profile(Kind::Organisation, &["Rosebud Repair Plant 121"]),
            &profile(Kind::Organisation, &["Rosebud Repair Plant 712"]),
        )
        .unwrap();
        assert_eq!(
            found.adjustments,
            [Adjustment { aspect: Aspect::Number, agrees: false, points: NUMBER_DIFFERS }]
        );
        assert!(found.score < DEFAULT_MIN_SCORE);
    }
}
