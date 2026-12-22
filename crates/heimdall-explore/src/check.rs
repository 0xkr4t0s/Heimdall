//! A query held to the model (docs/03 §1): names that don't exist, dates that aren't dates and
//! sets that go round in a circle are errors with the place they are at, and what is left is a
//! [`Picks`], which [`crate::sql`] can run without another question.
//!
//! The errors are written for whoever wrote the query, a person or a model: they name the value and
//! say what would work.

use std::collections::{BTreeMap, BTreeSet};

use heimdall_ftm::props::NOT_PIVOTS;
use heimdall_ftm::{PropertyType, Schema, model, pivot_forms, value_norm};
use heimdall_graph::edges::edge_schemata;
use heimdall_graph::routes::input::datetime;
use heimdall_http::FieldError;
use heimdall_http::problem::LocPart;
use time::macros::format_description;
use time::{Date, OffsetDateTime, Time};

use crate::query::{
    Bound, Chains, Count, CountField, CountKey, Direction, LinkTest, Mark, Of, Per, Set, Sort, SortField,
    SortKey, Span, Start, Test, TypeTest, ValueTest, View,
};

/// Tests in one query, those of the saved sets it uses included.
pub const MAX_TESTS: usize = 100;
/// Sets and tests inside each other.
pub const MAX_DEPTH: usize = 12;
/// Values one test compares with.
pub const MAX_VALUES: usize = 1000;
/// Entities named one by one, in a query or a fixed list.
pub const MAX_IDS: usize = 10_000;
pub const MAX_COLUMNS: usize = 30;
pub const MAX_SORT: usize = 3;
pub const MAX_COUNTS: usize = 10;
const MAX_TEXT: usize = 1000;

type Loc = Vec<LocPart>;

/// A saved set a query uses, as read from the database.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedSet {
    pub name: String,
    /// The case it belongs to, which it never reaches outside of.
    pub case_id: Option<String>,
    /// What it finds; `None` for a fixed list.
    pub query: Option<Set>,
}

/// A checked [`Set`].
#[derive(Debug, Clone, PartialEq)]
pub enum Picks {
    Ids(Vec<String>),
    /// The members of a fixed list.
    List(String),
    Find {
        of: Of,
        tests: Vec<Is>,
    },
    /// Only what belongs to the case.
    Within(String, Box<Picks>),
}

/// A checked [`Test`].
#[derive(Debug, Clone, PartialEq)]
pub enum Is {
    Schema(Vec<String>),
    Case(Vec<String>),
    Value(Box<Value>),
    Linked(Box<Linked>),
    Mark(Vec<Mark>),
    In(Picks),
    All(Vec<Is>),
    Any(Vec<Is>),
    Not(Box<Is>),
}

/// A checked [`ValueTest`]: what one live statement has to be.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Value {
    pub props: Vec<String>,
    pub kinds: Vec<&'static str>,
    pub is: Option<Same>,
    /// Folded, for the values kept in a folded form; as given, for long text.
    pub contains: Option<(String, String)>,
    pub starts_with: Option<(String, String)>,
    pub range: Option<Range>,
    pub sources: Vec<String>,
    pub evidence: Vec<String>,
    pub runs: Vec<String>,
    pub first_seen: (Option<OffsetDateTime>, Option<OffsetDateTime>),
    pub last_seen: (Option<OffsetDateTime>, Option<OffsetDateTime>),
    pub min_confidence: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Same {
    /// One of the pivot forms, or, for values that have none, the text itself.
    Value { forms: Vec<String>, exact: Vec<String> },
    /// One of these entities, or what they were merged into.
    Entity(Vec<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Range {
    /// Decimal digits, which Postgres reads.
    Number { from: Option<String>, to: Option<String> },
    /// ISO 8601 prefixes.
    Date { from: Option<String>, to: Option<String>, maybe: bool },
}

/// A checked [`LinkTest`].
#[derive(Debug, Clone, PartialEq)]
pub struct Linked {
    pub to: Option<Picks>,
    pub by: Vec<By>,
    pub direction: Direction,
    pub link: Option<Picks>,
    pub at_least: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum By {
    /// Relationships of these schemata.
    Relation(Vec<String>),
    /// This property, held by an entity of these schemata, or of any.
    Prop(String, Option<Vec<String>>),
}

/// The saved sets a query names, those they use in turn left out.
pub fn saved_in(set: &Set) -> BTreeSet<String> {
    fn of_set(set: &Set, out: &mut BTreeSet<String>) {
        match set {
            Set::Ids(_) => {}
            Set::Saved(id) => {
                out.insert(id.clone());
            }
            Set::Find(find) => find.tests.iter().for_each(|test| of_test(test, out)),
            Set::Start(_) => {}
            Set::Run(run) => {
                of_set(&run.set, out);
                of_set(&run.from, out);
            }
        }
    }
    fn of_test(test: &Test, out: &mut BTreeSet<String>) {
        match test {
            Test::Type(_) | Test::Case(_) | Test::Value(_) | Test::Mark(_) => {}
            Test::In(set) => of_set(set, out),
            Test::Not(inner) => of_test(inner, out),
            Test::All(tests) | Test::Any(tests) => tests.iter().for_each(|test| of_test(test, out)),
            Test::Linked(link) => {
                if let Some(to) = &link.to {
                    of_set(to, out);
                }
                link.link.iter().for_each(|test| of_test(test, out));
            }
        }
    }
    let mut out = BTreeSet::new();
    of_set(set, &mut out);
    out
}

/// The cases a query names, with where.
pub fn cases_in(picks: &Picks) -> BTreeSet<String> {
    fn of_picks(picks: &Picks, out: &mut BTreeSet<String>) {
        match picks {
            Picks::Ids(_) | Picks::List(_) => {}
            Picks::Find { tests, .. } => tests.iter().for_each(|is| of_is(is, out)),
            Picks::Within(_, inner) => of_picks(inner, out),
        }
    }
    fn of_is(is: &Is, out: &mut BTreeSet<String>) {
        match is {
            Is::Case(ids) => out.extend(ids.iter().cloned()),
            Is::Schema(_) | Is::Value(_) | Is::Mark(_) => {}
            Is::In(picks) => of_picks(picks, out),
            Is::Not(inner) => of_is(inner, out),
            Is::All(all) | Is::Any(all) => all.iter().for_each(|is| of_is(is, out)),
            Is::Linked(link) => link.to.iter().chain(&link.link).for_each(|picks| of_picks(picks, out)),
        }
    }
    let mut out = BTreeSet::new();
    of_picks(picks, &mut out);
    out
}

/// The types a set with an open start can be run from, empty for any; `None` when it has no open
/// start. `saved` has the sets it uses; one that is missing has none.
pub fn starts_from(set: &Set, saved: &BTreeMap<String, SavedSet>) -> Option<BTreeSet<String>> {
    // What each saved set answers, `None` while it is being asked.
    type Known = BTreeMap<String, Option<BTreeSet<String>>>;
    fn both(a: Option<BTreeSet<String>>, b: Option<BTreeSet<String>>) -> Option<BTreeSet<String>> {
        match (a, b) {
            // Two that each name types: whatever suits one is offered.
            (Some(mut a), Some(b)) => {
                a.extend(b);
                Some(a)
            }
            (a, b) => a.or(b),
        }
    }
    fn of_set(set: &Set, saved: &BTreeMap<String, SavedSet>, known: &mut Known) -> Option<BTreeSet<String>> {
        match set {
            Set::Ids(_) => None,
            Set::Start(start) => Some(start.is.iter().cloned().collect()),
            Set::Run(run) => of_set(&run.from, saved, known),
            Set::Find(find) => {
                find.tests.iter().fold(None, |all, test| both(all, of_test(test, saved, known)))
            }
            Set::Saved(id) => {
                if let Some(answer) = known.get(id) {
                    return answer.clone();
                }
                known.insert(id.clone(), None);
                let answer = saved.get(id)?.query.as_ref().and_then(|query| of_set(query, saved, known));
                known.insert(id.clone(), answer.clone());
                answer
            }
        }
    }
    fn of_test(
        test: &Test,
        saved: &BTreeMap<String, SavedSet>,
        known: &mut Known,
    ) -> Option<BTreeSet<String>> {
        match test {
            Test::Type(_) | Test::Case(_) | Test::Value(_) | Test::Mark(_) => None,
            Test::In(set) => of_set(set, saved, known),
            Test::Not(inner) => of_test(inner, saved, known),
            Test::All(tests) | Test::Any(tests) => {
                tests.iter().fold(None, |all, test| both(all, of_test(test, saved, known)))
            }
            Test::Linked(link) => {
                let to = link.to.as_ref().and_then(|to| of_set(to, saved, known));
                link.link.iter().fold(to, |all, test| both(all, of_test(test, saved, known)))
            }
        }
    }
    of_set(set, saved, &mut BTreeMap::new())
}

/// A set held to the model.
#[derive(Debug, Clone, PartialEq)]
pub struct Checked {
    pub picks: Picks,
    /// What the database still has to say: that what each search starts from is of its types.
    pub starts: Vec<Started>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Started {
    pub from: Picks,
    /// The types as named, for the error.
    pub is: Vec<String>,
    /// With the kinds of them.
    pub schemata: Vec<String>,
    /// Where the request says what it starts from.
    pub loc: Loc,
}

/// Holds `set`, found at `loc` of the request, to the model. `saved` has every set it uses,
/// directly or through another; `inside` is the saved set being written, which it can't use.
/// `open` allows a start that nothing fills, in a search that is only being kept.
pub fn check(
    set: &Set,
    loc: Loc,
    saved: &BTreeMap<String, SavedSet>,
    inside: Option<&str>,
    open: bool,
) -> Result<Checked, Vec<FieldError>> {
    let mut checker = Checker {
        saved,
        reading: inside.map(str::to_owned).into_iter().collect(),
        runs: Vec::new(),
        sound: Vec::new(),
        starts: Vec::new(),
        open,
        tests: 0,
        depth: 0,
        errors: Vec::new(),
    };
    let picks = checker.set(set, &loc);
    if checker.errors.is_empty() {
        Ok(Checked { picks, starts: checker.starts })
    } else {
        Err(checker.errors)
    }
}

struct Checker<'a> {
    saved: &'a BTreeMap<String, SavedSet>,
    /// The saved sets being read, outermost first.
    reading: Vec<String>,
    /// The runs being read, outermost first: each fills the start of what is inside it.
    runs: Vec<Filled<'a>>,
    /// Starts of runs found to have nothing wrong with them, by where they stand. Without this, a
    /// run in a run in a run is read twice as often with each of them.
    sound: Vec<(*const Set, Loc)>,
    starts: Vec<Started>,
    open: bool,
    tests: usize,
    depth: usize,
    errors: Vec<FieldError>,
}

/// What a run starts from, with where that was said.
#[derive(Clone)]
struct Filled<'a> {
    from: &'a Set,
    loc: Loc,
    /// The saved sets being read there, which aren't those being read where the start is.
    reading: Vec<String>,
    /// How deep the run is. What it starts from counts from there, so that a search can start from
    /// the answer of another; [`MAX_TESTS`] holds for all of it together.
    depth: usize,
    used: bool,
}

/// Stands in for a part that has an error, which is reported in its place.
const NOTHING: Picks = Picks::Ids(Vec::new());

fn at(loc: &Loc, part: impl Into<LocPart>) -> Loc {
    let mut loc = loc.clone();
    loc.push(part.into());
    loc
}

impl<'a> Checker<'a> {
    fn error(&mut self, loc: &Loc, message: impl Into<String>) {
        self.errors.push(FieldError { loc: loc.clone(), msg: message.into() });
    }

    /// Goes one level in; false, with the error, when that is too deep.
    fn enter(&mut self, loc: &Loc) -> bool {
        if self.depth == MAX_DEPTH {
            self.error(loc, format!("sets and tests go at most {MAX_DEPTH} levels deep"));
            return false;
        }
        self.depth += 1;
        true
    }

    fn set(&mut self, set: &'a Set, loc: &Loc) -> Picks {
        if !self.enter(loc) {
            return NOTHING;
        }
        let picks = match set {
            Set::Ids(ids) => {
                let loc = at(loc, "ids");
                if ids.len() > MAX_IDS {
                    self.error(&loc, format!("at most {MAX_IDS} entities can be named one by one"));
                }
                self.texts(ids, &loc);
                Picks::Ids(ids.clone())
            }
            Set::Find(find) => {
                let loc = at(&at(loc, "find"), "where");
                Picks::Find { of: find.of, tests: self.tests(&find.tests, &loc) }
            }
            Set::Saved(id) => self.saved_set(id, &at(loc, "saved")),
            Set::Start(start) => self.start(start, &at(loc, "start")),
            Set::Run(run) => {
                let loc = at(loc, "run");
                let from = at(&loc, "from");
                // Once here, for what is wrong with it. It counts where the start is.
                let before = self.errors.len();
                let place = (std::ptr::from_ref::<Set>(&run.from), from.clone());
                if !self.sound.contains(&place) {
                    let (tests, starts) = (self.tests, self.starts.len());
                    self.set(&run.from, &from);
                    self.tests = tests;
                    self.starts.truncate(starts);
                    if self.errors.len() > before {
                        self.depth -= 1;
                        return NOTHING;
                    }
                    self.sound.push(place);
                }
                let reading = self.reading.clone();
                self.runs.push(Filled {
                    from: &run.from,
                    loc: from,
                    reading,
                    depth: self.depth,
                    used: false,
                });
                let picks = self.set(&run.set, &at(&loc, "set"));
                if self.runs.pop().is_some_and(|run| !run.used) && self.errors.len() == before {
                    self.error(&at(&loc, "set"), "has no open start, so it can't be run from something");
                }
                picks
            }
        };
        self.depth -= 1;
        picks
    }

    /// The open place: what the innermost run around it starts from.
    fn start(&mut self, start: &Start, loc: &Loc) -> Picks {
        let schemata = if start.is.is_empty() {
            Vec::new()
        } else {
            self.schemata(&TypeTest { is: start.is.clone(), exact: false }, loc)
        };
        let Some(mut run) = self.runs.pop() else {
            if !self.open {
                self.error(loc, "is open: say what the search starts from, with run");
            }
            return NOTHING;
        };
        run.used = true;
        // What it starts from is read as if it stood where the run is.
        let reading = std::mem::replace(&mut self.reading, run.reading.clone());
        let depth = std::mem::replace(&mut self.depth, run.depth);
        let from = self.set(run.from, &run.loc);
        (self.reading, self.depth) = (reading, depth);
        if !schemata.is_empty() {
            let started =
                Started { from: from.clone(), is: start.is.clone(), schemata, loc: run.loc.clone() };
            if !self.starts.contains(&started) {
                self.starts.push(started);
            }
        }
        self.runs.push(run);
        from
    }

    fn saved_set(&mut self, id: &str, loc: &Loc) -> Picks {
        if self.reading.iter().any(|open| open == id) {
            self.error(loc, "a set can't be made from itself");
            return NOTHING;
        }
        let all = self.saved;
        let Some(saved) = all.get(id) else {
            self.error(loc, "there is no such saved set");
            return NOTHING;
        };
        let picks = match &saved.query {
            None => Picks::List(id.to_owned()),
            Some(query) => {
                self.reading.push(id.to_owned());
                let before = self.errors.len();
                let picks = self.set(query, loc);
                self.reading.pop();
                // Its own places mean nothing in this request.
                if let Some(first) = self.errors.get(before) {
                    let message = format!("the saved set \"{}\" can't be used: {}", saved.name, first.msg);
                    self.errors.truncate(before);
                    self.error(loc, message);
                }
                picks
            }
        };
        match &saved.case_id {
            Some(case_id) => Picks::Within(case_id.clone(), Box::new(picks)),
            None => picks,
        }
    }

    fn tests(&mut self, tests: &'a [Test], loc: &Loc) -> Vec<Is> {
        tests.iter().enumerate().map(|(n, test)| self.test(test, &at(loc, n))).collect()
    }

    fn test(&mut self, test: &'a Test, loc: &Loc) -> Is {
        self.tests += 1;
        if self.tests > MAX_TESTS {
            if self.tests == MAX_TESTS + 1 {
                self.error(loc, format!("a query has at most {MAX_TESTS} tests, saved sets included"));
            }
            return Is::Any(Vec::new());
        }
        if !self.enter(loc) {
            return Is::Any(Vec::new());
        }
        let is = match test {
            Test::Type(test) => Is::Schema(self.schemata(test, &at(loc, "type"))),
            Test::Case(ids) => {
                self.some(ids, &at(loc, "case"));
                Is::Case(ids.clone())
            }
            Test::Value(test) => Is::Value(Box::new(self.value(test, &at(loc, "value")))),
            Test::Linked(test) => Is::Linked(Box::new(self.linked(test, &at(loc, "linked")))),
            Test::Mark(marks) => {
                if marks.is_empty() {
                    self.error(&at(loc, "mark"), "name at least one");
                }
                Is::Mark(marks.iter().copied().collect::<BTreeSet<_>>().into_iter().collect())
            }
            Test::In(set) => Is::In(self.set(set, &at(loc, "in"))),
            Test::All(tests) => Is::All(self.tests(tests, &at(loc, "all"))),
            Test::Any(tests) => {
                let loc = at(loc, "any");
                if tests.is_empty() {
                    self.error(&loc, "name at least one");
                }
                Is::Any(self.tests(tests, &loc))
            }
            Test::Not(inner) => Is::Not(Box::new(self.test(inner, &at(loc, "not")))),
        };
        self.depth -= 1;
        is
    }

    /// Text Postgres can hold, no longer than a value can be.
    fn text(&mut self, text: &str, loc: &Loc) {
        if text.contains('\0') {
            self.error(loc, "text can't contain a null character");
        } else if text.chars().count() > MAX_TEXT {
            self.error(loc, format!("at most {MAX_TEXT} characters"));
        }
    }

    fn texts(&mut self, texts: &[String], loc: &Loc) {
        for (n, text) in texts.iter().enumerate() {
            self.text(text, &at(loc, n));
        }
    }

    /// A list of what to compare with, which can't be empty.
    fn some(&mut self, texts: &[String], loc: &Loc) {
        if texts.is_empty() {
            self.error(loc, "name at least one");
        }
        self.few(texts, loc);
    }

    /// A list that may be left out.
    fn few(&mut self, texts: &[String], loc: &Loc) {
        if texts.len() > MAX_VALUES {
            self.error(loc, format!("at most {MAX_VALUES} values"));
            return;
        }
        self.texts(texts, loc);
    }

    fn schemata(&mut self, test: &TypeTest, loc: &Loc) -> Vec<String> {
        let loc = at(loc, "is");
        self.some(&test.is, &loc);
        let mut out = BTreeSet::new();
        for (n, name) in test.is.iter().enumerate() {
            match model().get(name) {
                None => self.error(&at(&loc, n), no_schema(name)),
                Some(_) if test.exact => {
                    out.insert(name.clone());
                }
                Some(schema) => out.extend(kinds_of(schema)),
            }
        }
        out.into_iter().collect()
    }

    fn value(&mut self, test: &ValueTest, loc: &Loc) -> Value {
        if *test == (ValueTest { maybe: test.maybe, ..ValueTest::default() }) {
            self.error(
                loc,
                "say something about the value: its property, what it is, who says so or since when",
            );
        }
        self.few(&test.props, &at(loc, "props"));
        for (n, name) in test.props.iter().enumerate() {
            if let Err(message) = property(name) {
                self.error(&at(&at(loc, "props"), n), message);
            }
        }
        let mut kinds = Vec::new();
        for (n, name) in test.kinds.iter().enumerate() {
            match PropertyType::from_name(name) {
                Some(kind) => kinds.push(kind),
                None => {
                    let all: Vec<&str> = PropertyType::ALL.iter().map(|kind| kind.name()).collect();
                    let message = format!("no kind of value is called {name}; there are {}", all.join(", "));
                    self.error(&at(&at(loc, "kinds"), n), message);
                }
            }
        }
        // What kinds of value it can be, by its properties and by its kinds. Empty: any.
        let named: BTreeSet<&str> =
            test.props.iter().flat_map(|name| types_of(name)).map(PropertyType::name).collect();
        let entities = named.contains("entity") || kinds.contains(&PropertyType::Entity);
        let only_entities = entities
            && named.iter().all(|kind| *kind == "entity")
            && kinds.iter().all(|k| *k == PropertyType::Entity);

        let is = (!test.is.is_empty()).then(|| {
            self.few(&test.is, &at(loc, "is"));
            if only_entities {
                return Same::Entity(test.is.clone());
            }
            self.same(test, &kinds)
        });
        let contains = self.part(test.contains.as_deref(), &at(loc, "contains"), only_entities);
        let starts_with = self.part(test.starts_with.as_deref(), &at(loc, "starts_with"), only_entities);
        let range = self.range(test, loc);
        if let Some(range) = &range {
            // Some numbers are kept as plain text (`percentage`).
            let (kinds, holds, write): (&[&str], _, _) = match range {
                Range::Number { .. } => {
                    (&["number", "string"], "numbers", "dates are written as text, such as \"2026-12\"")
                }
                Range::Date { .. } => (&["date"], "dates", "numbers are written without quotes"),
            };
            for (n, name) in test.props.iter().enumerate() {
                if property(name).is_ok() && !types_of(name).any(|t| kinds.contains(&t.name())) {
                    self.error(&at(&at(loc, "props"), n), format!("{name} doesn't hold {holds}; {write}"));
                }
            }
        } else if test.maybe {
            self.error(&at(loc, "maybe"), "goes with a range of dates");
        }
        for (name, list) in [("sources", &test.sources), ("evidence", &test.evidence), ("runs", &test.runs)] {
            self.few(list, &at(loc, name));
        }
        if test.min_confidence.is_some_and(|c| !(0.0..=1.0).contains(&c)) {
            self.error(&at(loc, "min_confidence"), "from 0 to 1");
        }
        Value {
            props: test.props.clone(),
            kinds: kinds.into_iter().map(PropertyType::name).collect(),
            is,
            contains,
            starts_with,
            range,
            sources: test.sources.clone(),
            evidence: test.evidence.clone(),
            runs: test.runs.clone(),
            first_seen: self.span(test.first_seen.as_ref(), &at(loc, "first_seen")),
            last_seen: self.span(test.last_seen.as_ref(), &at(loc, "last_seen")),
            min_confidence: test.min_confidence,
        }
    }

    /// The forms the values can be stored in. With the property named, those of its own rule, so
    /// that a value taken from a count finds what was counted; without, those of every rule.
    fn same(&self, test: &ValueTest, kinds: &[PropertyType]) -> Same {
        let mut forms = BTreeSet::new();
        let mut exact = BTreeSet::new();
        for text in &test.is {
            // "Russia" is stored as "ru".
            let types = test.props.iter().flat_map(|name| types_of(name)).chain(kinds.iter().copied());
            let mut given: BTreeSet<String> = types.filter_map(|kind| kind.clean(text)).collect();
            given.insert(text.clone());
            for text in given {
                if test.props.is_empty() {
                    forms.extend(pivot_forms(&text));
                } else {
                    for name in &test.props {
                        let holders = model().schemata().filter_map(|s| Some((s, s.get(name)?)));
                        forms.extend(holders.filter_map(|(schema, prop)| value_norm(schema, prop, &text)));
                    }
                }
                exact.insert(text);
            }
        }
        Same::Value { forms: forms.into_iter().collect(), exact: exact.into_iter().collect() }
    }

    fn part(&mut self, text: Option<&str>, loc: &Loc, only_entities: bool) -> Option<(String, String)> {
        let text = text?;
        self.text(text, loc);
        if only_entities {
            self.error(loc, "this property names another entity: use linked, or is with the entity's id");
        }
        let folded = folded(text);
        if folded.is_empty() {
            self.error(loc, "needs some text");
        }
        Some((folded, text.to_owned()))
    }

    fn range(&mut self, test: &ValueTest, loc: &Loc) -> Option<Range> {
        let ends = [("from", &test.from), ("to", &test.to)];
        if ends.iter().all(|(_, bound)| bound.is_none()) {
            return None;
        }
        let number = |bound: &Option<Bound>| matches!(bound, Some(Bound::Number(_)));
        let date = |bound: &Option<Bound>| matches!(bound, Some(Bound::Date(_)));
        if ends.iter().any(|(_, b)| number(b)) && ends.iter().any(|(_, b)| date(b)) {
            self.error(loc, "from and to are both numbers, or both dates as text");
            return None;
        }
        if ends.iter().any(|(_, b)| number(b)) {
            if test.maybe {
                self.error(&at(loc, "maybe"), "goes with a range of dates");
            }
            let [from, to] = ends.map(|(_, bound)| match bound {
                Some(Bound::Number(n)) => Some(n.to_string()),
                _ => None,
            });
            return Some(Range::Number { from, to });
        }
        let [from, to] = ends.map(|(name, bound)| {
            let Some(Bound::Date(text)) = bound else { return None };
            let clean = PropertyType::Date.clean(text);
            if clean.is_none() {
                self.error(
                    &at(loc, name),
                    "write a date as 2026, 2026-12, 2026-12-22 or 2026-12-22T07:18:00",
                );
            }
            clean
        });
        if let (Some(from), Some(to)) = (&from, &to)
            && earliest(from) > latest(to)
        {
            self.error(&at(loc, "to"), "is before from");
        }
        Some(Range::Date { from, to, maybe: test.maybe })
    }

    fn span(&mut self, span: Option<&Span>, loc: &Loc) -> (Option<OffsetDateTime>, Option<OffsetDateTime>) {
        let Some(span) = span else { return (None, None) };
        if span.from.is_none() && span.to.is_none() {
            self.error(loc, "needs from, to or both");
        }
        let mut end = |name: &str, text: &Option<String>, of_day: Time| {
            let text = text.as_deref()?;
            let time = moment(text, of_day);
            if time.is_none() {
                self.error(&at(loc, name), "write a day as 2026-12-22, or a time as 2026-12-22T07:18:00Z");
            }
            time
        };
        let from = end("from", &span.from, Time::MIDNIGHT);
        let to = end("to", &span.to, LAST_OF_DAY);
        if let (Some(from), Some(to)) = (from, to)
            && from > to
        {
            self.error(&at(loc, "to"), "is before from");
        }
        (from, to)
    }

    fn linked(&mut self, test: &'a LinkTest, loc: &Loc) -> Linked {
        let by = check_by(&test.by, &at(loc, "by")).unwrap_or_else(|errors| {
            self.errors.extend(errors);
            Vec::new()
        });
        if test.at_least == 0 {
            self.error(&at(loc, "at_least"), "at least 1; for no link at all, put the test in a not");
        }
        Linked {
            to: test.to.as_ref().map(|to| self.set(to, &at(loc, "to"))),
            by,
            direction: test.direction,
            link: (!test.link.is_empty())
                .then(|| Picks::Find { of: Of::Links, tests: self.tests(&test.link, &at(loc, "link")) }),
            at_least: test.at_least,
        }
    }
}

const LAST_OF_DAY: Time = match Time::from_hms_micro(23, 59, 59, 999_999) {
    Ok(time) => time,
    Err(_) => Time::MIDNIGHT,
};

/// A day, at `of_day` in UTC, or a time.
fn moment(text: &str, of_day: Time) -> Option<OffsetDateTime> {
    if let Ok(day) = Date::parse(text, format_description!("[year]-[month]-[day]")) {
        return Some(day.with_time(of_day).assume_utc());
    }
    text.contains(':').then(|| datetime(text).ok()).flatten()
}

const EARLIEST: &str = "0000-01-01T00:00:00";
const LATEST: &str = "9999-12-31T23:59:59";

/// The first moment a date known as `text` can be, as text that sorts by time.
pub fn earliest(text: &str) -> String {
    format!("{text}{}", EARLIEST.get(text.len()..).unwrap_or_default())
}

/// The last.
pub fn latest(text: &str) -> String {
    format!("{text}{}", LATEST.get(text.len()..).unwrap_or_default())
}

/// Folded as `value_norm` folds a name: case and runs of spaces don't count.
pub fn folded(text: &str) -> String {
    let name = model().get("Thing").and_then(|schema| Some((schema, schema.get("name")?)));
    name.and_then(|(schema, prop)| value_norm(schema, prop, text)).unwrap_or_default()
}

/// The schema's name and those of the kinds of it.
fn kinds_of(schema: &Schema) -> Vec<String> {
    schema.descendants.iter().chain([&schema.name]).cloned().collect()
}

fn no_schema(name: &str) -> String {
    match model().schemata().find(|s| s.name.eq_ignore_ascii_case(name) || s.label.eq_ignore_ascii_case(name))
    {
        Some(near) => format!("no type is called {name}; did you mean {}?", near.name),
        None => format!("no type is called {name}"),
    }
}

/// The kinds of value a property holds: one, or more when schemata use the name differently.
fn types_of(name: &str) -> impl Iterator<Item = PropertyType> {
    let mut seen = Vec::new();
    for prop in model().schemata().filter_map(|schema| schema.get(name)).filter(|prop| !prop.stub) {
        if !seen.contains(&prop.prop_type) {
            seen.push(prop.prop_type);
        }
    }
    seen.into_iter()
}

/// Whether some schema has this property, and holds values in it.
fn property(name: &str) -> Result<(), String> {
    let mut stub = None;
    for prop in model().schemata().filter_map(|schema| schema.get(name)) {
        if !prop.stub {
            return Ok(());
        }
        stub = stub.or(prop.reverse.as_deref());
    }
    if let Some(other) = stub {
        return Err(format!("{name} is {other} seen from the other side, and holds no values: use linked"));
    }
    let near = model().schemata().flat_map(|schema| schema.properties()).find(|prop| {
        !prop.stub && (prop.name.eq_ignore_ascii_case(name) || prop.label.eq_ignore_ascii_case(name))
    });
    Err(match near {
        Some(near) => format!("no property is called {name}; did you mean {}?", near.name),
        None => format!("no property is called {name}"),
    })
}

/// What `by` names: `Ownership`, `owner` or `UserAccount:owner`.
fn relation(name: &str) -> Result<By, String> {
    let schema_of = |name: &str| model().get(name).ok_or_else(|| no_schema(name));
    let (schema, prop) = match name.split_once(':') {
        Some((schema, prop)) => (Some(schema_of(schema)?), prop),
        None if name.starts_with(|c: char| c.is_ascii_uppercase()) => {
            let edges = edge_schemata();
            let mut kinds = kinds_of(schema_of(name)?);
            kinds.retain(|kind| edges.contains(kind));
            if kinds.is_empty() {
                return Err(format!(
                    "{name} isn't a relationship; name one (Ownership), or a property that names an entity (owner)"
                ));
            }
            return Ok(By::Relation(kinds));
        }
        None => (None, name),
    };
    property(prop)?;
    let holders: Vec<&Schema> = match schema {
        Some(schema) => model().schemata().filter(|s| s.is_a(&schema.name)).collect(),
        None => model().schemata().collect(),
    };
    let held: Vec<&Schema> = holders
        .into_iter()
        .filter(|s| s.get(prop).is_some_and(|p| !p.stub && p.prop_type == PropertyType::Entity))
        .collect();
    if held.is_empty() {
        return Err(match schema {
            Some(schema) => format!("{} has no property {prop} that names an entity", schema.name),
            None => format!("{prop} doesn't name another entity"),
        });
    }
    // The two ends of a relationship are the relationship's, not a property's.
    let end =
        |s: &&Schema| s.edge && [&s.edge_source, &s.edge_target].into_iter().flatten().any(|end| end == prop);
    if held.iter().all(end) {
        let whole = schema.map_or(held[0].name.as_str(), |s| s.name.as_str());
        return Err(format!(
            "{prop} is one end of a relationship: name the relationship ({whole}) and a direction"
        ));
    }
    Ok(By::Prop(prop.to_owned(), schema.map(kinds_of)))
}

/// A checked [`Sort`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    pub by: OrderBy,
    pub desc: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrderBy {
    Field(SortField),
    Number(String),
    Date(String),
    Text(String),
}

/// Newest change first.
pub const DEFAULT_ORDER: Order = Order { by: OrderBy::Field(SortField::Updated), desc: true };

/// Holds the columns and the order to the model; the order comes back checked, the default filled in.
pub fn check_view(view: &View, loc: &Loc) -> Result<Vec<Order>, Vec<FieldError>> {
    let mut errors = Vec::new();
    let mut error = |loc: Loc, msg: String| errors.push(FieldError { loc, msg });
    if view.columns.len() > MAX_COLUMNS {
        error(at(loc, "columns"), format!("at most {MAX_COLUMNS} columns"));
    }
    for (n, name) in view.columns.iter().enumerate() {
        if let Err(message) = property(name) {
            error(at(&at(loc, "columns"), n), message);
        }
    }
    if view.sort.len() > MAX_SORT {
        error(at(loc, "sort"), format!("at most {MAX_SORT} keys"));
    }
    let mut order = Vec::new();
    for (n, Sort { by, desc }) in view.sort.iter().enumerate() {
        let by = match by {
            SortKey::Field(field) => OrderBy::Field(*field),
            SortKey::Prop(name) => {
                let loc = at(&at(&at(&at(loc, "sort"), n), "by"), "prop");
                if let Err(message) = property(name) {
                    error(loc, message);
                    continue;
                }
                match types_of(name).next() {
                    Some(PropertyType::Entity) => {
                        error(loc, format!("{name} names another entity, which has no order"));
                        continue;
                    }
                    Some(PropertyType::Number) => OrderBy::Number(name.clone()),
                    Some(PropertyType::Date) => OrderBy::Date(name.clone()),
                    _ => OrderBy::Text(name.clone()),
                }
            }
        };
        order.push(Order { by, desc: *desc });
    }
    if order.is_empty() {
        order.push(DEFAULT_ORDER);
    }
    if errors.is_empty() { Ok(order) } else { Err(errors) }
}

/// A checked [`Count`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tally {
    Field(CountField, Per),
    Prop {
        name: String,
        /// Its values are entities.
        entity: bool,
        per: Option<Per>,
    },
}

pub fn check_counts(counts: &[Count], loc: &Loc) -> Result<Vec<Tally>, Vec<FieldError>> {
    let mut errors = Vec::new();
    let mut error = |loc: Loc, msg: String| errors.push(FieldError { loc, msg });
    if counts.is_empty() {
        error(loc.clone(), "name at least one".to_owned());
    }
    if counts.len() > MAX_COUNTS {
        error(loc.clone(), format!("at most {MAX_COUNTS} at once"));
    }
    let mut tallies = Vec::new();
    for (n, Count { by, per }) in counts.iter().enumerate() {
        let loc = at(loc, n);
        let dated = match by {
            CountKey::Field(field) => {
                tallies.push(Tally::Field(*field, per.unwrap_or(Per::Day)));
                matches!(field, CountField::FirstSeen | CountField::LastSeen)
            }
            CountKey::Prop(name) => {
                if let Err(message) = property(name) {
                    error(at(&at(&loc, "by"), "prop"), message);
                    continue;
                }
                let kind = types_of(name).next();
                tallies.push(Tally::Prop {
                    name: name.clone(),
                    entity: kind == Some(PropertyType::Entity),
                    per: *per,
                });
                kind == Some(PropertyType::Date)
            }
        };
        if per.is_some() && !dated {
            error(at(&loc, "per"), "goes with dates".to_owned());
        }
    }
    if errors.is_empty() { Ok(tallies) } else { Err(errors) }
}

/// The links a search may use, by name.
pub fn check_by(names: &[String], loc: &Loc) -> Result<Vec<By>, Vec<FieldError>> {
    if names.len() > MAX_VALUES {
        return Err(vec![FieldError { loc: loc.clone(), msg: format!("at most {MAX_VALUES} values") }]);
    }
    let mut errors = Vec::new();
    let mut by = Vec::new();
    for (n, name) in names.iter().enumerate() {
        match relation(name) {
            Ok(relation) => by.push(relation),
            Err(msg) => errors.push(FieldError { loc: at(loc, n), msg }),
        }
    }
    if errors.is_empty() { Ok(by) } else { Err(errors) }
}

impl By {
    /// Whether it names a link that says `schema` and, for a property, `prop`.
    pub fn names(&self, schema: &str, prop: Option<&str>) -> bool {
        match (self, prop) {
            (Self::Relation(schemata), None) => schemata.iter().any(|s| s == schema),
            (Self::Prop(name, holders), Some(prop)) => {
                name == prop && holders.as_ref().is_none_or(|holders| holders.iter().any(|s| s == schema))
            }
            _ => false,
        }
    }
}

pub const MAX_LINKS: usize = 8;
pub const MAX_LONGER: usize = 2;
pub const MAX_CHAINS: usize = 100;
/// Links a thing can have before chains go round it.
pub const HUB: usize = 100;
const MAX_HUB: usize = 100_000;

/// The properties whose values belong to one person or thing, or to few: two entities that hold
/// the same one have something to do with each other. Names, dates and countries don't, and
/// `sourceUrl` says where a value is from, not what it is about.
pub const SHARED: [&str; 34] = [
    "accountNumber",
    "address",
    "callSign",
    "canonicalUrl",
    "contentHash",
    "contextEmail",
    "contextPhone",
    "cryptoAddress",
    "email",
    "emailMentioned",
    "full",
    "iban",
    "ibanMentioned",
    "icao24",
    "idNumber",
    "imoNumber",
    "innCode",
    "ipAddress",
    "ipMentioned",
    "leiCode",
    "licenseNumber",
    "mmsi",
    "ogrnCode",
    "onionAddress",
    "passportNumber",
    "phone",
    "phoneMentioned",
    "publicKey",
    "registrableDomain",
    "registrationNumber",
    "taxNumber",
    "username",
    "vatCode",
    "website",
];

/// How to look for chains: a checked [`Chains`], its sets left out.
#[derive(Debug, Clone, PartialEq)]
pub struct Way {
    pub max_links: usize,
    pub longer: usize,
    pub by: Vec<By>,
    pub shared: Vec<String>,
    pub across: bool,
    pub hub: usize,
    pub limit: usize,
}

pub fn check_chains(asked: &Chains, loc: &Loc) -> Result<Way, Vec<FieldError>> {
    let mut errors = Vec::new();
    let mut number = |name: &str, value: Option<i64>, default: usize, from: usize, to: usize| {
        let Some(value) = value else { return default };
        usize::try_from(value).ok().filter(|n| (from..=to).contains(n)).unwrap_or_else(|| {
            errors.push(FieldError { loc: at(loc, name), msg: format!("from {from} to {to}") });
            default
        })
    };
    let max_links = number("max_links", asked.max_links, 5, 1, MAX_LINKS);
    let longer = number("longer", asked.longer, 0, 0, MAX_LONGER);
    let hub = number("hub", asked.hub, HUB, 1, MAX_HUB);
    let limit = number("limit", asked.limit, 10, 1, MAX_CHAINS);
    let by = check_by(&asked.by, &at(loc, "by")).unwrap_or_else(|wrong| {
        errors.extend(wrong);
        Vec::new()
    });
    let shared = match &asked.shared {
        Some(names) => names.clone(),
        None if asked.by.is_empty() => SHARED.map(str::to_owned).to_vec(),
        None => Vec::new(),
    };
    if shared.len() > MAX_VALUES {
        errors.push(FieldError { loc: at(loc, "shared"), msg: format!("at most {MAX_VALUES} values") });
    }
    for (n, name) in shared.iter().enumerate().take(MAX_VALUES) {
        let compared = |kind: PropertyType| kind != PropertyType::Entity && !NOT_PIVOTS.contains(&kind);
        let wrong = match property(name) {
            Err(message) => message,
            Ok(()) if types_of(name).any(compared) => continue,
            Ok(()) => format!("the values of {name} aren't compared"),
        };
        errors.push(FieldError { loc: at(&at(loc, "shared"), n), msg: wrong });
    }
    if asked.through.len() > MAX_IDS {
        errors.push(FieldError { loc: at(loc, "through"), msg: format!("at most {MAX_IDS} entities") });
    }
    if asked.through.iter().any(|id| id.contains('\0')) {
        errors
            .push(FieldError { loc: at(loc, "through"), msg: "text can't contain a null character".into() });
    }
    if errors.is_empty() {
        Ok(Way { max_links, longer, by, shared, across: asked.across, hub, limit })
    } else {
        Err(errors)
    }
}
