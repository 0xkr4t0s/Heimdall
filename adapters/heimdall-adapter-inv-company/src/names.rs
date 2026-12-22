//! Whether two company names are the same name.

/// Legal forms, each spelling with the one it stands for.
const FORMS: [(&str, &str); 47] = [
    ("limited", "ltd"),
    ("ltd", "ltd"),
    ("cyfyngedig", "ltd"),
    ("cyf", "ltd"),
    ("public limited company", "plc"),
    ("plc", "plc"),
    ("ccc", "plc"),
    ("limited liability partnership", "llp"),
    ("llp", "llp"),
    ("limited partnership", "lp"),
    ("lp", "lp"),
    ("limited liability company", "llc"),
    ("llc", "llc"),
    ("incorporated", "inc"),
    ("inc", "inc"),
    ("corporation", "corp"),
    ("corp", "corp"),
    ("company", "co"),
    ("co", "co"),
    ("gesellschaft mit beschränkter haftung", "gmbh"),
    ("gmbh", "gmbh"),
    ("aktiengesellschaft", "ag"),
    ("ag", "ag"),
    ("kg", "kg"),
    ("se", "se"),
    ("société anonyme", "sa"),
    ("sociedad anónima", "sa"),
    ("sa", "sa"),
    ("sas", "sas"),
    ("sarl", "sarl"),
    ("sl", "sl"),
    ("spa", "spa"),
    ("srl", "srl"),
    ("bv", "bv"),
    ("nv", "nv"),
    ("ab", "ab"),
    ("aktiebolag", "ab"),
    ("as", "as"),
    ("a s", "as"),
    ("aktieselskab", "as"),
    ("aps", "aps"),
    ("oy", "oy"),
    ("oyj", "oyj"),
    ("sro", "sro"),
    ("sp z o o", "spzoo"),
    ("pty", "pty"),
    ("pte", "pte"),
];

/// A name taken apart: its words, and the legal forms at its end.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Name {
    core: String,
    forms: Vec<&'static str>,
}

fn take_apart(name: &str) -> Name {
    let folded: String = name
        .to_lowercase()
        .replace('&', " and ")
        .chars()
        .filter(|c| !matches!(c, '.' | '\'' | '\u{2019}'))
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let mut words: Vec<&str> = folded.split_whitespace().collect();
    if words.first() == Some(&"the") && words.len() > 1 {
        words.remove(0);
    }
    let mut core = words.join(" ");
    let mut forms = Vec::new();
    loop {
        // The longest spelling first, and never the whole name.
        let found = FORMS
            .iter()
            .filter_map(|(spelling, form)| {
                let rest = core.strip_suffix(spelling)?.strip_suffix(' ')?;
                Some((rest.len(), *form))
            })
            .min();
        let Some((rest, form)) = found else { break };
        core.truncate(rest);
        forms.push(form);
    }
    forms.reverse();
    Name { core, forms }
}

/// `BP` is `BP p.l.c.`, and `Acme Limited` is `ACME LTD` and not `Acme plc`: a legal form counts only
/// when both names give one.
pub fn same_name(a: &str, b: &str) -> bool {
    let (a, b) = (take_apart(a), take_apart(b));
    a.core == b.core && (a.forms.is_empty() || b.forms.is_empty() || a.forms == b.forms)
}

/// The name as it was written, without the legal form at its end: `Siemens` of `Siemens AG`. A search
/// by words finds `Siemens Aktiengesellschaft` with it, and not with the whole name.
pub fn without_form(name: &str) -> String {
    let core = take_apart(name).core;
    let words: Vec<&str> = name.split_whitespace().collect();
    (1..=words.len())
        .map(|n| words[..n].join(" "))
        .find(|start| take_apart(start).core == core)
        .unwrap_or_else(|| name.to_owned())
}

/// Whether the name ends in a legal form no surname looks like, so it is an organisation's.
pub fn is_an_organisation(name: &str) -> bool {
    take_apart(name).forms.iter().any(|form| !matches!(*form, "co" | "sa" | "se" | "as" | "ab" | "sl"))
}
