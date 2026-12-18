//! The public suffix list as the Python `publicsuffixlist` package reads it: the domain one
//! label below its public suffix.

use std::collections::HashSet;

use crate::data::PUBLIC_SUFFIXES;

/// Which rules count: every rule, or only the ICANN section (no `github.io`, `herokuapp.com`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    All,
    Icann,
}

struct Rules {
    icann: &'static HashSet<String>,
    private: Option<&'static HashSet<String>>,
    max_labels: usize,
}

impl Rules {
    fn has(&self, rule: &str) -> bool {
        self.icann.contains(rule) || self.private.is_some_and(|private| private.contains(rule))
    }
}

/// How many of the last labels are the public suffix. An unknown top-level domain is one.
fn count_public(labels: &[&str], rules: &Rules) -> usize {
    if labels.len() == 1 {
        return 1;
    }
    // Longest candidate first, so a longer rule wins over a shorter one.
    let start = labels.len().saturating_sub(rules.max_labels + 1);
    for from in start..labels.len() {
        let depth = labels.len() - from;
        let suffix = labels[from..].join(".");
        if rules.has(&format!("!{suffix}")) {
            return depth - 1; // an exception to a wildcard: the wildcard's parent is the suffix
        }
        if rules.has(&format!("*.{suffix}")) {
            return if from > 0 { depth + 1 } else { depth };
        }
        if rules.has(&suffix) {
            return depth;
        }
    }
    1
}

/// `PublicSuffixList(...).privatesuffix(domain)`: the suffix and one more label, `None` when
/// the domain is a public suffix itself or has an empty label.
pub(crate) fn private_suffix(domain: &str, section: Section) -> Option<String> {
    let lowered = domain.strip_suffix('.').unwrap_or(domain).to_lowercase();
    let labels: Vec<&str> = lowered.split('.').collect();
    if labels.contains(&"") {
        return None;
    }
    let data = &*PUBLIC_SUFFIXES;
    let rules = match section {
        Section::All => {
            Rules { icann: &data.icann, private: Some(&data.private), max_labels: data.max_labels }
        }
        Section::Icann => Rules { icann: &data.icann, private: None, max_labels: data.max_labels_icann },
    };
    let public = count_public(&labels, &rules);
    (labels.len() > public).then(|| labels[labels.len() - public - 1..].join("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_rules_apply_in_the_library_order() {
        let all = |domain| private_suffix(domain, Section::All);
        assert_eq!(all("www.example.co.uk").as_deref(), Some("example.co.uk"));
        assert_eq!(all("co.uk"), None);
        assert_eq!(all("a.b.user.github.io").as_deref(), Some("user.github.io"));
        assert_eq!(private_suffix("user.github.io", Section::Icann).as_deref(), Some("github.io"));
        // Wildcard and exception rules (`*.ck`, `!www.ck`).
        assert_eq!(all("a.b.c.ck").as_deref(), Some("b.c.ck"));
        assert_eq!(all("www.ck").as_deref(), Some("www.ck"));
        // An unknown top-level domain is a suffix of one label.
        assert_eq!(all("a.b.example").as_deref(), Some("b.example"));
        assert_eq!(all("example"), None);
    }
}
