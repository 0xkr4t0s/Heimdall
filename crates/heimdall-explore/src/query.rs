//! The query: which entities, as data (ADR-0056). Everything that asks the graph a question says
//! it in these types: the Explorer, a saved set, a chain's two ends, a model's step.
//!
//! A [`Set`] says which entities; a [`View`] says how to show them. Each enum is written as an
//! object with one key that names the variant (`{"type": {"is": ["Person"]}}`), so a new kind of
//! set or test is a new key and changes none of the old ones. Unknown keys are refused.
//!
//! These types only have a shape. [`crate::check`] holds them to the FollowTheMoney model and
//! turns them into what [`crate::sql`] can run.

use serde::{Deserialize, Serialize};

fn no(value: &bool) -> bool {
    !*value
}

fn one(value: &u32) -> bool {
    *value == 1
}

fn once() -> u32 {
    1
}

/// Which entities.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Set {
    /// These. One that was merged into another counts as the other; an unknown id counts for
    /// nothing.
    Ids(Vec<String>),
    /// A saved set, as it is when the query runs.
    Saved(String),
    /// Every entity that passes all the tests.
    Find(Find),
    /// The place a search starts from, left open: [`Set::Run`] says what it is. A saved search of
    /// several steps has it at the far end of its links.
    Start(Start),
    /// A set whose start is this.
    Run(Box<Run>),
}

/// What [`Set::Start`] can be.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    /// Schemata, with the kinds of them; anything when empty. Running it from something else is
    /// an error.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub is: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    /// A set with an open start, usually a saved one.
    pub set: Set,
    pub from: Set,
}

/// Every entity that passes all of `where`; with none, every entity there is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Find {
    #[serde(default, skip_serializing_if = "is_things")]
    pub of: Of,
    #[serde(rename = "where", default)]
    pub tests: Vec<Test>,
}

fn is_things(of: &Of) -> bool {
    *of == Of::Things
}

/// FollowTheMoney keeps a relationship (an `Ownership`, a `Directorship`) as an entity of its own.
/// The graph draws those as lines, and a list leaves them out unless it asks for them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Of {
    #[default]
    Things,
    Links,
}

/// Something that is true or false of one entity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Test {
    /// What kind of thing it is.
    Type(TypeTest),
    /// It belongs to one of these cases.
    Case(Vec<String>),
    /// It holds a value like this.
    Value(Box<ValueTest>),
    /// It is linked to something in another set.
    Linked(LinkTest),
    /// It carries one of these marks.
    Mark(Vec<Mark>),
    /// It is in this set too.
    In(Set),
    /// Every one of these holds.
    All(Vec<Test>),
    /// At least one of these holds.
    Any(Vec<Test>),
    /// This doesn't hold.
    Not(Box<Test>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypeTest {
    /// Schemata. One covers the kinds of it: `LegalEntity` is people, companies and organisations.
    pub is: Vec<String>,
    /// Only the schemata named, without the kinds of them.
    #[serde(default, skip_serializing_if = "no")]
    pub exact: bool,
}

/// The entity has one value of which everything given here is true. It is one and the same value:
/// "an email that ti_rdap gave" is one test, "an email, and something from ti_rdap" is two.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValueTest {
    /// It is of one of these properties (`email`, `birthDate`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub props: Vec<String>,
    /// It is of one of these kinds of value, whatever the property: `name` covers aliases,
    /// `country` covers nationality and jurisdiction.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<String>,
    /// It is one of these, compared the way entities are matched (docs/03 §3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub is: Vec<String>,
    /// It has this text in it, in any case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contains: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts_with: Option<String>,
    /// A date (as exact as it is known: `1980`, `1980-05`) or a number; both ends count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Bound>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Bound>,
    /// Take a date that is only known roughly when it could lie in the range (`1980` for May
    /// 1980). Without it, a date has to lie in the range for certain.
    #[serde(default, skip_serializing_if = "no")]
    pub maybe: bool,
    /// One of these says so: a tool (`ti_rdap`), or `operator` or `ai`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    /// It cites one of these evidence items (SHA-256).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    /// One of these runs stated it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<String>,
    /// When Heimdall first had it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_seen: Option<Span>,
    /// When Heimdall last saw it stated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<Span>,
    /// From 0 to 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_confidence: Option<f64>,
}

/// One end of a range: a JSON number for numbers, text for dates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, expecting = "expected a number, or a date as text")]
pub enum Bound {
    Number(serde_json::Number),
    Date(String),
}

/// A stretch of time, both ends included: a day (`2026-12-22`, all of it, in UTC) or a time with
/// its zone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Span {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

/// The entity is linked to something. Links never leave a case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkTest {
    /// To something in this set; to anything when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Box<Set>>,
    /// By one of these: a relationship (`Ownership`; `Interest` covers the kinds of it), or a
    /// property that names another entity (`owner`, or `UserAccount:owner` for that type's only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by: Vec<String>,
    #[serde(default, skip_serializing_if = "is_either")]
    pub direction: Direction,
    /// The relationship itself passes all of these (`percentage` over 50). Only relationships that
    /// are entities can.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub link: Vec<Test>,
    /// To at least this many different ones of them: 2 finds what they share.
    #[serde(default = "once", skip_serializing_if = "one")]
    pub at_least: u32,
}

/// Which way the link runs, seen from the entity being tested. A link without a direction
/// (`Family`) counts both ways.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    Either,
    /// From it: it is the owner, it holds the property.
    Out,
    /// To it: it is what is owned, the property names it.
    In,
}

fn is_either(direction: &Direction) -> bool {
    *direction == Direction::Either
}

/// The marks of docs/12 §6, for an entity. One can carry several.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    /// A merge suggestion about it is open.
    NeedsYou,
    /// A model proposed a value for it that nobody has looked at.
    NotChecked,
    /// The operator stated or accepted a value of it.
    Checked,
    /// The operator turned down a value proposed for it.
    RuledOut,
}

impl Mark {
    pub const ALL: [Self; 4] = [Self::NeedsYou, Self::NotChecked, Self::Checked, Self::RuledOut];

    pub fn name(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs_you",
            Self::NotChecked => "not_checked",
            Self::Checked => "checked",
            Self::RuledOut => "ruled_out",
        }
    }
}

/// How a page of a set is shown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct View {
    /// Properties to show the values of.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<String>,
    /// First key first; newest change first when left out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sort: Vec<Sort>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sort {
    pub by: SortKey,
    #[serde(default, skip_serializing_if = "no")]
    pub desc: bool,
}

/// What to sort by. An entity without it comes last, whichever way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortKey {
    Field(SortField),
    /// The lowest value of this property, or the highest when sorting down.
    Prop(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortField {
    Caption,
    Type,
    /// The case's title.
    Case,
    /// The first time any value of it was seen.
    FirstSeen,
    /// The last time any value of it was seen.
    LastSeen,
    /// Its last change.
    Updated,
}

/// One way to count a set: how many of its entities have each value of this.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Count {
    pub by: CountKey,
    /// For dates: count whole years, months or days. A property's dates are counted as they are
    /// when it is left out, the days Heimdall saw something by the day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per: Option<Per>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CountKey {
    Field(CountField),
    Prop(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CountField {
    Type,
    Case,
    /// The tools and people that state its values.
    Source,
    Mark,
    /// The properties it has a value of.
    Prop,
    FirstSeen,
    LastSeen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Per {
    Year,
    Month,
    Day,
}

impl Per {
    /// How much of an ISO date it is.
    pub fn digits(self) -> usize {
        match self {
            Self::Year => 4,
            Self::Month => 7,
            Self::Day => 10,
        }
    }
}

/// How two sets are connected: the shortest chains of links from something in `from` to something
/// else in `to` (GRAPH-012).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chains {
    pub from: Set,
    /// `from` itself when left out: how its entities are connected with each other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Set>,
    /// Links in a chain, at most.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_links: Option<i64>,
    /// Also the chains that are up to this many links longer than the shortest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub longer: Option<i64>,
    /// Only links by one of these, named as in [`LinkTest::by`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by: Vec<String>,
    /// Two entities of a case that hold the same value in one of these properties count as linked.
    /// Left out: [`crate::check::SHARED`], or none when `by` names links.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<Vec<String>>,
    /// Go on in another case where an entity of it is the same thing (GRAPH-006).
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub across: bool,
    /// A thing with more links than this, or a value more entities share, connects everything and
    /// says nothing: chains go round it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub: Option<i64>,
    /// Go through these however many links they have.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub through: Vec<String>,
    /// Never go through these.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avoid: Option<Set>,
    /// Chains to list, at most.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

fn yes() -> bool {
    true
}

fn is_yes(value: &bool) -> bool {
    *value
}

/// Which entities of a set have links to the most different things (GRAPH-012).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connected {
    pub set: Set,
    /// Only links to something in this set count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Set>,
    /// Only links by one of these, named as in [`LinkTest::by`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by: Vec<String>,
    #[serde(default, skip_serializing_if = "is_either")]
    pub direction: Direction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}
