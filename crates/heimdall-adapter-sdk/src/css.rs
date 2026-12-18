//! CSS selectors over a parsed [`Document`], as lexbor matches them: type, `*`, `#id`, `.class`,
//! attribute selectors with every operator and the `i`/`s` flags, the four combinators, selector
//! lists, `:not`, `:is`, `:where`, `:has`, `:first-child`, `:last-child`, `:only-child`, the `-of-type`
//! forms, `:nth-child`, `:nth-last-child`, `:nth-of-type`, `:nth-last-of-type`, `:empty` and `:root`.
//!
//! Anything else (Playwright's `text=` and `:has-text()`, namespaces, pseudo-elements, other
//! pseudo-classes) is refused when the selector is parsed, as lexbor refuses what it can't parse.
//! The selectors in `selectors.yaml` that `extract_items` runs are plain CSS (04 §5.2).

use crate::html::{Document, Kind};

/// HTML attributes whose values match without regard to ASCII case (HTML §4.16.2).
const CASE_INSENSITIVE_ATTRS: [&str; 46] = [
    "accept",
    "accept-charset",
    "align",
    "alink",
    "axis",
    "bgcolor",
    "charset",
    "checked",
    "clear",
    "codetype",
    "color",
    "compact",
    "declare",
    "defer",
    "dir",
    "direction",
    "disabled",
    "enctype",
    "face",
    "frame",
    "hreflang",
    "http-equiv",
    "lang",
    "language",
    "link",
    "media",
    "method",
    "multiple",
    "nohref",
    "noresize",
    "noshade",
    "nowrap",
    "readonly",
    "rel",
    "rev",
    "rules",
    "scope",
    "scrolling",
    "selected",
    "shape",
    "target",
    "text",
    "type",
    "valign",
    "valuetype",
    "vlink",
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum AttrOp {
    Exists,
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Simple {
    Type(String),
    Universal,
    Id(String),
    Class(String),
    Attr { name: String, op: AttrOp, value: String, case: Option<bool> },
    Not(SelectorList),
    Is(SelectorList),
    Has(Vec<Relative>),
    Nth { a: i64, b: i64, last: bool, of_type: bool },
    OnlyChild { of_type: bool },
    Empty,
    Root,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    Descendant,
    Child,
    Next,
    Later,
}

/// A compound selector and the combinator that leads to it from the one before.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Complex {
    /// Left to right; the first has no combinator.
    parts: Vec<(Option<Combinator>, Vec<Simple>)>,
}

/// A `:has()` argument: a complex selector relative to the element.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Relative {
    first: Combinator,
    complex: Complex,
}

/// A parsed selector list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectorList(Vec<Complex>);

/// A selector this module can't parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("can't parse CSS selector {0:?}")]
pub struct SelectorError(pub String);

impl SelectorList {
    pub fn parse(text: &str) -> Result<Self, SelectorError> {
        let fail = || SelectorError(text.to_owned());
        let mut p = P { s: text.chars().collect(), i: 0 };
        let list = p.list(false).ok_or_else(fail)?;
        p.ws();
        if p.i != p.s.len() {
            return Err(fail());
        }
        Ok(list)
    }

    pub fn matches(&self, doc: &Document, el: usize) -> bool {
        self.0.iter().any(|c| matches_complex(doc, el, c))
    }
}

// ---------- parsing ----------

struct P {
    s: Vec<char>,
    i: usize,
}

impl P {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn ws(&mut self) -> bool {
        let start = self.i;
        while self.peek().is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')) {
            self.i += 1;
        }
        self.i > start
    }

    fn list(&mut self, relative: bool) -> Option<SelectorList> {
        let _ = relative;
        let mut out = Vec::new();
        loop {
            self.ws();
            out.push(self.complex()?);
            self.ws();
            if !self.eat(',') {
                break;
            }
        }
        Some(SelectorList(out))
    }

    fn relative_list(&mut self) -> Option<Vec<Relative>> {
        let mut out = Vec::new();
        loop {
            self.ws();
            let first = self.combinator_symbol().unwrap_or(Combinator::Descendant);
            self.ws();
            out.push(Relative { first, complex: self.complex()? });
            self.ws();
            if !self.eat(',') {
                break;
            }
        }
        Some(out)
    }

    fn combinator_symbol(&mut self) -> Option<Combinator> {
        let c = match self.peek()? {
            '>' => Combinator::Child,
            '+' => Combinator::Next,
            '~' => Combinator::Later,
            _ => return None,
        };
        self.i += 1;
        Some(c)
    }

    fn complex(&mut self) -> Option<Complex> {
        let mut parts = vec![(None, self.compound()?)];
        loop {
            let save = self.i;
            let had_ws = self.ws();
            let combinator = match self.combinator_symbol() {
                Some(c) => {
                    self.ws();
                    c
                }
                None if had_ws && self.peek().is_some_and(|c| c != ',' && c != ')') => Combinator::Descendant,
                None => {
                    self.i = save;
                    break;
                }
            };
            parts.push((Some(combinator), self.compound()?));
        }
        Some(Complex { parts })
    }

    fn compound(&mut self) -> Option<Vec<Simple>> {
        let mut out = Vec::new();
        if self.eat('*') {
            out.push(Simple::Universal);
        } else if self.peek().is_some_and(is_name_start) {
            out.push(Simple::Type(self.ident()?.to_ascii_lowercase()));
        }
        loop {
            match self.peek() {
                Some('#') => {
                    self.i += 1;
                    out.push(Simple::Id(self.name()?));
                }
                Some('.') => {
                    self.i += 1;
                    out.push(Simple::Class(self.ident()?));
                }
                Some('[') => {
                    self.i += 1;
                    out.push(self.attribute()?);
                }
                Some(':') => {
                    self.i += 1;
                    out.push(self.pseudo()?);
                }
                _ => break,
            }
        }
        if out.is_empty() { None } else { Some(out) }
    }

    fn attribute(&mut self) -> Option<Simple> {
        self.ws();
        let name = self.ident()?.to_ascii_lowercase();
        self.ws();
        if self.eat(']') {
            return Some(Simple::Attr { name, op: AttrOp::Exists, value: String::new(), case: None });
        }
        let op = match self.peek()? {
            '=' => AttrOp::Equals,
            '~' => AttrOp::Includes,
            '|' => AttrOp::DashMatch,
            '^' => AttrOp::Prefix,
            '$' => AttrOp::Suffix,
            '*' => AttrOp::Substring,
            _ => return None,
        };
        self.i += 1;
        if op != AttrOp::Equals && !self.eat('=') {
            return None;
        }
        self.ws();
        let value = match self.peek()? {
            '"' | '\'' => self.string()?,
            _ => self.ident()?,
        };
        self.ws();
        let case = match self.peek() {
            Some('i' | 'I') => {
                self.i += 1;
                Some(true)
            }
            Some('s' | 'S') => {
                self.i += 1;
                Some(false)
            }
            _ => None,
        };
        self.ws();
        if !self.eat(']') {
            return None;
        }
        Some(Simple::Attr { name, op, value, case })
    }

    fn pseudo(&mut self) -> Option<Simple> {
        if self.peek() == Some(':') {
            return None; // pseudo-elements
        }
        let name = self.ident()?.to_ascii_lowercase();
        if self.eat('(') {
            self.ws();
            let simple = match name.as_str() {
                "not" => Simple::Not(self.list(false)?),
                "is" | "where" | "matches" => Simple::Is(self.list(false)?),
                "has" => Simple::Has(self.relative_list()?),
                "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                    let (a, b) = self.nth()?;
                    Simple::Nth { a, b, last: name.contains("last"), of_type: name.ends_with("of-type") }
                }
                _ => return None,
            };
            self.ws();
            if !self.eat(')') {
                return None;
            }
            return Some(simple);
        }
        Some(match name.as_str() {
            "first-child" => Simple::Nth { a: 0, b: 1, last: false, of_type: false },
            "last-child" => Simple::Nth { a: 0, b: 1, last: true, of_type: false },
            "first-of-type" => Simple::Nth { a: 0, b: 1, last: false, of_type: true },
            "last-of-type" => Simple::Nth { a: 0, b: 1, last: true, of_type: true },
            "only-child" => Simple::OnlyChild { of_type: false },
            "only-of-type" => Simple::OnlyChild { of_type: true },
            "empty" => Simple::Empty,
            "root" => Simple::Root,
            _ => return None,
        })
    }

    /// `an+b`, `odd`, `even`.
    fn nth(&mut self) -> Option<(i64, i64)> {
        let mut text = String::new();
        while let Some(c) = self.peek() {
            if c == ')' {
                break;
            }
            text.push(c);
            self.i += 1;
        }
        let t: String = text.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
        match t.as_str() {
            "odd" => return Some((2, 1)),
            "even" => return Some((2, 0)),
            _ => {}
        }
        let Some(n_at) = t.find('n') else {
            return Some((0, t.parse().ok()?));
        };
        let a = match &t[..n_at] {
            "" | "+" => 1,
            "-" => -1,
            other => other.parse().ok()?,
        };
        let rest = &t[n_at + 1..];
        let b = if rest.is_empty() { 0 } else { rest.parse().ok()? };
        Some((a, b))
    }

    fn string(&mut self) -> Option<String> {
        let quote = self.peek()?;
        self.i += 1;
        let mut out = String::new();
        loop {
            let c = self.peek()?;
            self.i += 1;
            if c == quote {
                return Some(out);
            }
            if c == '\\' {
                match self.peek() {
                    Some('\n') => self.i += 1,
                    Some(_) => out.push(self.escape()?),
                    None => return Some(out),
                }
            } else if c == '\n' {
                return None;
            } else {
                out.push(c);
            }
        }
    }

    /// After a backslash.
    fn escape(&mut self) -> Option<char> {
        let mut hex = String::new();
        while hex.len() < 6 && self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
            hex.push(self.peek()?);
            self.i += 1;
        }
        if hex.is_empty() {
            let c = self.peek()?;
            self.i += 1;
            return Some(c);
        }
        if self.peek().is_some_and(|c| matches!(c, ' ' | '\t' | '\n')) {
            self.i += 1;
        }
        let cp = u32::from_str_radix(&hex, 16).ok()?;
        Some(char::from_u32(cp).filter(|c| *c != '\0').unwrap_or('\u{fffd}'))
    }

    fn ident(&mut self) -> Option<String> {
        let mut out = String::new();
        if self.peek() == Some('-') {
            out.push('-');
            self.i += 1;
        }
        let first = self.peek()?;
        if first == '\\' {
            self.i += 1;
            out.push(self.escape()?);
        } else if is_name_start(first) || (out == "-" && first == '-') {
            out.push(first);
            self.i += 1;
        } else {
            return None;
        }
        self.name_rest(&mut out)?;
        Some(out)
    }

    /// An id: any name characters, digits first allowed.
    fn name(&mut self) -> Option<String> {
        let mut out = String::new();
        self.name_rest(&mut out)?;
        if out.is_empty() { None } else { Some(out) }
    }

    fn name_rest(&mut self, out: &mut String) -> Option<()> {
        while let Some(c) = self.peek() {
            if c == '\\' {
                self.i += 1;
                out.push(self.escape()?);
            } else if is_name_char(c) {
                out.push(c);
                self.i += 1;
            } else {
                break;
            }
        }
        Some(())
    }
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || !c.is_ascii() || c == '\\'
}

fn is_name_char(c: char) -> bool {
    is_name_start(c) && c != '\\' || c.is_ascii_digit() || c == '-'
}

// ---------- matching ----------

fn element_children(doc: &Document, parent: usize) -> Vec<usize> {
    doc.nodes[parent].children.iter().copied().filter(|c| doc.is_element(*c)).collect()
}

fn local(doc: &Document, el: usize) -> &str {
    match &doc.nodes[el].kind {
        Kind::Element { local, .. } => local,
        _ => "",
    }
}

fn eq_case(a: &str, b: &str, insensitive: bool) -> bool {
    if insensitive { a.eq_ignore_ascii_case(b) } else { a == b }
}

fn matches_simple(doc: &Document, el: usize, simple: &Simple) -> bool {
    let Kind::Element { local: name, html, attrs } = &doc.nodes[el].kind else {
        return false;
    };
    match simple {
        Simple::Universal => true,
        Simple::Type(t) => name.eq_ignore_ascii_case(t),
        Simple::Id(id) => doc.attr(el, "id").is_some_and(|v| eq_case(v, id, doc.quirks)),
        Simple::Class(class) => doc.attr(el, "class").is_some_and(|v| {
            v.split([' ', '\t', '\n', '\r', '\x0c']).any(|c| !c.is_empty() && eq_case(c, class, doc.quirks))
        }),
        Simple::Attr { name: attr, op, value, case } => {
            let Some(actual) = attrs.iter().find(|(k, _)| k == attr).map(|(_, v)| v.as_str()) else {
                return false;
            };
            let insensitive = case.unwrap_or(*html && CASE_INSENSITIVE_ATTRS.contains(&attr.as_str()));
            let (actual, value) = if insensitive {
                (actual.to_ascii_lowercase(), value.to_ascii_lowercase())
            } else {
                (actual.to_owned(), value.clone())
            };
            match op {
                AttrOp::Exists => true,
                AttrOp::Equals => actual == value,
                AttrOp::Includes => {
                    !value.is_empty() && actual.split([' ', '\t', '\n', '\r', '\x0c']).any(|w| w == value)
                }
                AttrOp::DashMatch => actual == value || actual.starts_with(&format!("{value}-")),
                AttrOp::Prefix => !value.is_empty() && actual.starts_with(&value),
                AttrOp::Suffix => !value.is_empty() && actual.ends_with(&value),
                AttrOp::Substring => !value.is_empty() && actual.contains(&value),
            }
        }
        Simple::Not(list) => !list.matches(doc, el),
        Simple::Is(list) => list.matches(doc, el),
        Simple::Has(relatives) => relatives.iter().any(|r| has(doc, el, r)),
        Simple::Nth { a, b, last, of_type } => {
            let Some(parent) = doc.nodes[el].parent else {
                return false;
            };
            let mut siblings = element_children(doc, parent);
            if *of_type {
                siblings.retain(|s| local(doc, *s).eq_ignore_ascii_case(name));
            }
            if *last {
                siblings.reverse();
            }
            let Some(pos) = siblings.iter().position(|s| *s == el) else {
                return false;
            };
            let n = pos as i64 + 1;
            if *a == 0 { n == *b } else { (n - b) % a == 0 && (n - b) / a >= 0 }
        }
        Simple::OnlyChild { of_type } => {
            let Some(parent) = doc.nodes[el].parent else {
                return false;
            };
            let siblings = element_children(doc, parent);
            if *of_type {
                siblings.iter().filter(|s| local(doc, **s).eq_ignore_ascii_case(name)).count() == 1
            } else {
                siblings.len() == 1
            }
        }
        Simple::Empty => doc.nodes[el].children.iter().all(|c| match &doc.nodes[*c].kind {
            Kind::Element { .. } => false,
            Kind::Text(t) => t.is_empty(),
            _ => true,
        }),
        Simple::Root => doc.nodes[el].parent.is_some_and(|p| matches!(doc.nodes[p].kind, Kind::Document)),
    }
}

fn matches_compound(doc: &Document, el: usize, compound: &[Simple]) -> bool {
    compound.iter().all(|s| matches_simple(doc, el, s))
}

fn previous_element(doc: &Document, el: usize) -> Option<usize> {
    let parent = doc.nodes[el].parent?;
    let siblings = element_children(doc, parent);
    let pos = siblings.iter().position(|s| *s == el)?;
    pos.checked_sub(1).map(|p| siblings[p])
}

fn element_parent(doc: &Document, el: usize) -> Option<usize> {
    doc.nodes[el].parent.filter(|p| doc.is_element(*p))
}

/// Does `el` match parts[..=k], with parts[k] at `el`?
fn matches_from(doc: &Document, el: usize, parts: &[(Option<Combinator>, Vec<Simple>)], k: usize) -> bool {
    if !matches_compound(doc, el, &parts[k].1) {
        return false;
    }
    let Some(combinator) = parts[k].0 else {
        return true;
    };
    match combinator {
        Combinator::Child => element_parent(doc, el).is_some_and(|p| matches_from(doc, p, parts, k - 1)),
        Combinator::Descendant => {
            let mut cur = element_parent(doc, el);
            while let Some(p) = cur {
                if matches_from(doc, p, parts, k - 1) {
                    return true;
                }
                cur = element_parent(doc, p);
            }
            false
        }
        Combinator::Next => previous_element(doc, el).is_some_and(|p| matches_from(doc, p, parts, k - 1)),
        Combinator::Later => {
            let mut cur = previous_element(doc, el);
            while let Some(p) = cur {
                if matches_from(doc, p, parts, k - 1) {
                    return true;
                }
                cur = previous_element(doc, p);
            }
            false
        }
    }
}

fn matches_complex(doc: &Document, el: usize, complex: &Complex) -> bool {
    matches_from(doc, el, &complex.parts, complex.parts.len() - 1)
}

/// `:has(<relative>)`: some element in the relation matches, scoped at `scope`.
fn has(doc: &Document, scope: usize, rel: &Relative) -> bool {
    let candidates: Vec<usize> = match rel.first {
        Combinator::Descendant | Combinator::Child => {
            doc.subtree(scope).into_iter().skip(1).filter(|n| doc.is_element(*n)).collect()
        }
        Combinator::Next | Combinator::Later => {
            let Some(parent) = doc.nodes[scope].parent else {
                return false;
            };
            let siblings = element_children(doc, parent);
            let pos = siblings.iter().position(|s| *s == scope).unwrap_or(0);
            let mut after: Vec<usize> = Vec::new();
            for s in &siblings[pos + 1..] {
                after.extend(doc.subtree(*s).into_iter().filter(|n| doc.is_element(*n)));
            }
            after
        }
    };
    candidates.into_iter().any(|c| relative_match(doc, scope, c, rel))
}

fn relative_match(doc: &Document, scope: usize, el: usize, rel: &Relative) -> bool {
    // Match the complex selector at `el`, then check that its leftmost compound relates to `scope`.
    let parts = &rel.complex.parts;
    leftmost_matches(doc, el, parts, parts.len() - 1, &|left| match rel.first {
        Combinator::Child => element_parent(doc, left) == Some(scope),
        Combinator::Descendant => {
            let mut cur = element_parent(doc, left);
            while let Some(p) = cur {
                if p == scope {
                    return true;
                }
                cur = element_parent(doc, p);
            }
            false
        }
        Combinator::Next => previous_element(doc, left) == Some(scope),
        Combinator::Later => {
            let mut cur = previous_element(doc, left);
            while let Some(p) = cur {
                if p == scope {
                    return true;
                }
                cur = previous_element(doc, p);
            }
            false
        }
    })
}

/// Like `matches_from`, but at the leftmost compound asks `anchor` about the element it landed on.
fn leftmost_matches(
    doc: &Document,
    el: usize,
    parts: &[(Option<Combinator>, Vec<Simple>)],
    k: usize,
    anchor: &dyn Fn(usize) -> bool,
) -> bool {
    if !matches_compound(doc, el, &parts[k].1) {
        return false;
    }
    let Some(combinator) = parts[k].0 else {
        return anchor(el);
    };
    let walk = |start: Option<usize>, next: &dyn Fn(usize) -> Option<usize>, once: bool| {
        let mut cur = start;
        while let Some(p) = cur {
            if leftmost_matches(doc, p, parts, k - 1, anchor) {
                return true;
            }
            if once {
                break;
            }
            cur = next(p);
        }
        false
    };
    match combinator {
        Combinator::Child => walk(element_parent(doc, el), &|p| element_parent(doc, p), true),
        Combinator::Descendant => walk(element_parent(doc, el), &|p| element_parent(doc, p), false),
        Combinator::Next => walk(previous_element(doc, el), &|p| previous_element(doc, p), true),
        Combinator::Later => walk(previous_element(doc, el), &|p| previous_element(doc, p), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(html: &str, sel: &str) -> usize {
        let doc = Document::parse(html);
        doc.select(doc.root(), &SelectorList::parse(sel).unwrap()).len()
    }

    #[test]
    fn selectors_match_as_lexbor_matches_them() {
        let d = "<!DOCTYPE html>";
        assert_eq!(count(&format!("{d}<a rel=X>"), "[rel=x]"), 1);
        assert_eq!(count(&format!("{d}<a data-x=X>"), "[data-x=x]"), 0);
        assert_eq!(count(&format!("{d}<a data-x=X>"), "[data-x=x i]"), 1);
        assert_eq!(count(&format!("{d}<p id=A>"), "#a"), 0);
        assert_eq!(count("<p id=A>", "#a"), 1);
        assert_eq!(count("<svg><Rect></Rect></svg>", "rect"), 1);
        assert_eq!(count("<p></p><p><!--c--></p><p> </p>", "p:empty"), 2);
        assert_eq!(count("<p class=a><b></b></p><p></p>", "p:has(b)"), 1);
        assert_eq!(count("<p class=a><b></b></p><p></p>", "p:nth-child(2n+1)"), 1);
        assert_eq!(count("<ul><li class=r>1</li><li class='r r--ad'>2</li></ul>", "ul .r:not(.r--ad)"), 1);
        assert_eq!(count("<div><a href='/goto?x'>x</a></div>", "div a[href^=\"/goto\"]"), 1);
        assert_eq!(count("<p>a</p><b>b</b><i>c</i>", "p + b, p ~ i"), 2);
    }

    #[test]
    fn playwright_only_syntax_is_refused() {
        for sel in
            ["text=/x/i", "button:has-text(\"Accept\")", "p >> b", "p::before", "a:contains(x)", "", "p,"]
        {
            assert!(SelectorList::parse(sel).is_err(), "{sel}");
        }
    }
}
