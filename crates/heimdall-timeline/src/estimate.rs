//! Putting the claims about one media item together (docs/03 §7): which of them fit, which
//! contradict each other, and what they leave for the time the media was made. Pure.

use heimdall_graph::routes::output::opt_time;
use serde::Serialize;
use time::OffsetDateTime;

use crate::claim::{Claim, Trust};
use crate::span::{Span, intersect};

/// When the media was made, as far as a set of claims says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Estimate {
    /// `None`: no claim says how old the media can be.
    #[serde(serialize_with = "opt_time")]
    pub earliest: Option<OffsetDateTime>,
    #[serde(serialize_with = "opt_time")]
    pub latest: Option<OffsetDateTime>,
    /// The spans that are left between the two, in order: more than one when a sun check leaves
    /// several.
    pub windows: Vec<Span>,
    /// The lowest trust among the claims it rests on; `None` when it rests on none.
    pub trust: Option<Trust>,
    /// The ids of those claims: without any one of them the estimate would be wider.
    pub basis: Vec<String>,
}

/// The two estimates of an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// From every claim that fits.
    pub best: Estimate,
    /// From the claims of high and medium trust only.
    pub firm: Estimate,
}

/// Takes the claims from the most trusted to the least, and in one trust level by kind
/// ([`crate::claim::Kind`]'s order), then as given. Each narrows what the ones before it left. One
/// that would leave nothing is set aside: it stays on the timeline, marked as not used, with the
/// claims it contradicts. Fills `used` and `conflicts_with`.
pub fn resolve(claims: &mut [Claim]) -> Resolved {
    mark_conflicts(claims);
    let mut order: Vec<usize> = (0..claims.len()).filter(|i| claims[*i].allows.is_some()).collect();
    order.sort_by_key(|i| (claims[*i].trust, claims[*i].kind));

    let mut left = vec![Span::ALWAYS];
    let mut narrowing: Vec<usize> = Vec::new();
    let mut firm: Option<Estimate> = None;
    for i in order {
        if claims[i].trust == Trust::Low && firm.is_none() {
            firm = Some(estimate(claims, &left, &narrowing));
        }
        let next = intersect(&left, claims[i].allows.as_deref().unwrap_or_default());
        if next.is_empty() {
            // It fits each claim on its own but not all of them together.
            if claims[i].conflicts_with.is_empty() {
                claims[i].conflicts_with = basis(claims, &left, &narrowing).0;
            }
            continue;
        }
        claims[i].used = true;
        if next != left {
            narrowing.push(i);
            left = next;
        }
    }
    let best = estimate(claims, &left, &narrowing);
    Resolved { firm: firm.unwrap_or_else(|| best.clone()), best }
}

/// Two claims that have no moment in common name each other.
fn mark_conflicts(claims: &mut [Claim]) {
    for i in 0..claims.len() {
        for j in i + 1..claims.len() {
            let (Some(a), Some(b)) = (&claims[i].allows, &claims[j].allows) else { continue };
            if intersect(a, b).is_empty() {
                let (a, b) = (claims[i].id.clone(), claims[j].id.clone());
                claims[i].conflicts_with.push(b);
                claims[j].conflicts_with.push(a);
            }
        }
    }
}

fn estimate(claims: &[Claim], left: &[Span], narrowing: &[usize]) -> Estimate {
    let (basis, trust) = basis(claims, left, narrowing);
    Estimate {
        earliest: left.first().and_then(|s| s.start),
        latest: left.last().and_then(|s| s.end),
        windows: left.to_vec(),
        trust,
        basis,
    }
}

/// The narrowing claims `left` rests on: those that a later, tighter one made redundant are out.
fn basis(claims: &[Claim], left: &[Span], narrowing: &[usize]) -> (Vec<String>, Option<Trust>) {
    let mut kept = narrowing.to_vec();
    for i in narrowing {
        let without: Vec<usize> = kept.iter().copied().filter(|k| k != i).collect();
        let still = without.iter().fold(vec![Span::ALWAYS], |set, k| {
            intersect(&set, claims[*k].allows.as_deref().unwrap_or_default())
        });
        if still == left {
            kept = without;
        }
    }
    let trust = kept.iter().map(|k| claims[*k].trust).max();
    (kept.iter().map(|k| claims[*k].id.clone()).collect(), trust)
}
