//! The graph snapshot: the export's entities and their links, placed and drawn as SVG.
//!
//! The report runs no script, so the drawing is made here. It is the same for the same contents:
//! nodes start on a circle in the order given and move by fixed rules, without chance.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use heimdall_ftm::model;
use heimdall_graph::models::Edge;

use crate::gather::Entity;
use crate::html::esc;

/// Beyond this a printed graph is a blot. The best connected entities are drawn.
pub const MAX_NODES: usize = 120;
const WIDTH: f64 = 1000.0;
const ROUNDS: u32 = 400;
/// Room for a caption at the sides and below.
const MARGIN_X: f64 = 90.0;
const MARGIN_Y: f64 = 34.0;
const RADIUS: f64 = 8.0;
const CAPTION: usize = 26;

/// A drawing, or why there is less of it than there could be.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Drawing {
    /// Empty when nothing is linked.
    pub svg: String,
    pub drawn: usize,
    /// Linked entities over [`MAX_NODES`].
    pub crowded_out: usize,
    /// Entities without a link to another one of the export.
    pub unlinked: usize,
}

/// The five colour families of the app's graph (docs/12 §3, `--chart-1…5`).
fn family(schema: &str) -> usize {
    const FAMILIES: [&[&str]; 4] = [
        &["LegalEntity"],
        &["UserAccount", "HdBreach", "Email", "Phone"],
        &["HdDomain", "HdIpAddress", "HdCertificate", "HdDnsRecord", "HdOnionService"],
        &["Document"],
    ];
    let schema = model().get(schema);
    FAMILIES.iter().position(|names| names.iter().any(|n| schema.is_some_and(|s| s.is_a(n)))).unwrap_or(4)
}

const FAMILY_NAMES: [&str; 5] =
    ["People and organisations", "Accounts and contacts", "Network", "Files and pages", "Other"];

struct Link {
    from: usize,
    to: usize,
    directed: bool,
    labels: BTreeSet<String>,
}

/// Draws the entities that are linked to one another.
pub fn draw(entities: &[Entity], edges: &[Edge]) -> Drawing {
    let nodes: HashMap<&str, &Entity> =
        entities.iter().filter(|e| !e.relationship).map(|e| (e.id.as_str(), e)).collect();
    let mut degree: BTreeMap<&str, usize> = BTreeMap::new();
    for edge in edges {
        let (from, to) = (edge.source_id.as_str(), edge.target_id.as_str());
        if from != to && nodes.contains_key(from) && nodes.contains_key(to) {
            *degree.entry(from).or_default() += 1;
            *degree.entry(to).or_default() += 1;
        }
    }
    let mut order: Vec<(&str, usize)> = degree.into_iter().collect();
    order.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let linked = order.len();
    order.truncate(MAX_NODES);
    let unlinked = nodes.len() - linked;
    if order.is_empty() {
        return Drawing { unlinked, ..Drawing::default() };
    }
    let place: HashMap<&str, usize> = order.iter().enumerate().map(|(i, (id, _))| (*id, i)).collect();
    let mut links: BTreeMap<(usize, usize), Link> = BTreeMap::new();
    for edge in edges {
        let (Some(&from), Some(&to)) =
            (place.get(edge.source_id.as_str()), place.get(edge.target_id.as_str()))
        else {
            continue;
        };
        if from == to {
            continue;
        }
        let link = links.entry((from.min(to), from.max(to))).or_insert_with(|| Link {
            from,
            to,
            directed: edge.directed,
            labels: BTreeSet::new(),
        });
        // Links both ways are one line without an arrow.
        link.directed &= edge.directed && link.from == from;
        link.labels.insert(edge_label(edge));
    }
    let links: Vec<Link> = links.into_values().collect();
    #[allow(clippy::cast_precision_loss)] // at most MAX_NODES
    let height = (220.0 + 11.0 * order.len() as f64).clamp(260.0, 1300.0);
    let points = settle(order.len(), &links, height);
    let shown: Vec<&Entity> = order.iter().filter_map(|(id, _)| nodes.get(id).copied()).collect();
    Drawing {
        svg: svg(&shown, &links, &points, height),
        drawn: order.len(),
        crowded_out: linked - order.len(),
        unlinked,
    }
}

fn edge_label(edge: &Edge) -> String {
    let schema = model().get(&edge.schema);
    match &edge.prop {
        Some(prop) => schema.and_then(|s| s.get(prop)).map_or_else(|| prop.clone(), |p| p.label.clone()),
        None => schema.map_or_else(|| edge.schema.clone(), |s| s.label.clone()),
    }
}

/// Fruchterman and Reingold's rules: every two nodes push each other away, a link pulls its ends
/// together, and each round moves less than the one before.
#[allow(clippy::cast_precision_loss)] // at most MAX_NODES
fn settle(count: usize, links: &[Link], height: f64) -> Vec<(f64, f64)> {
    let (w, h) = (WIDTH - 2.0 * MARGIN_X, height - 2.0 * MARGIN_Y);
    let mut at: Vec<(f64, f64)> = (0..count)
        .map(|i| {
            let angle = std::f64::consts::TAU * i as f64 / count as f64;
            (w / 2.0 + w / 3.0 * angle.cos(), h / 2.0 + h / 3.0 * angle.sin())
        })
        .collect();
    let ideal = 0.8 * (w * h / count as f64).sqrt();
    for round in 0..ROUNDS {
        let mut push = vec![(0.0_f64, 0.0_f64); count];
        for i in 0..count {
            for j in 0..i {
                let (dx, dy) = (at[i].0 - at[j].0, at[i].1 - at[j].1);
                let square = (dx * dx + dy * dy).max(0.01);
                let force = ideal * ideal / square;
                push[i].0 += dx * force;
                push[i].1 += dy * force;
                push[j].0 -= dx * force;
                push[j].1 -= dy * force;
            }
            // Keeps parts that aren't linked to each other from drifting to the edges.
            push[i].0 += (w / 2.0 - at[i].0) * 0.15;
            push[i].1 += (h / 2.0 - at[i].1) * 0.15;
        }
        for link in links {
            let (a, b) = (at[link.from], at[link.to]);
            let (dx, dy) = (a.0 - b.0, a.1 - b.1);
            let force = (dx * dx + dy * dy).sqrt() / ideal;
            push[link.from].0 -= dx * force;
            push[link.from].1 -= dy * force;
            push[link.to].0 += dx * force;
            push[link.to].1 += dy * force;
        }
        let step = w / 8.0 * (1.0 - f64::from(round) / f64::from(ROUNDS)) + 0.1;
        for (point, (dx, dy)) in at.iter_mut().zip(push) {
            let length = (dx * dx + dy * dy).sqrt().max(0.01);
            let reach = length.min(step);
            point.0 += dx / length * reach;
            point.1 += dy / length * reach;
        }
    }
    // Uses the whole drawing.
    let spread = |values: Vec<f64>, room: f64| -> Vec<f64> {
        let low = values.iter().copied().fold(f64::INFINITY, f64::min);
        let high = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if high - low < 1.0 {
            return values.iter().map(|_| room / 2.0).collect();
        }
        values.iter().map(|v| (v - low) / (high - low) * room).collect()
    };
    let xs = spread(at.iter().map(|p| p.0).collect(), w);
    let ys = spread(at.iter().map(|p| p.1).collect(), h);
    let mut at: Vec<(f64, f64)> = xs.into_iter().zip(ys).collect();
    part(&mut at, w, h);
    at.into_iter().map(|(x, y)| (x + MARGIN_X, y + MARGIN_Y)).collect()
}

/// Moves nodes whose captions would lie on each other apart, each time along the shorter way.
fn part(at: &mut [(f64, f64)], w: f64, h: f64) {
    const ROOM: (f64, f64) = (118.0, 32.0);
    for _ in 0..200 {
        let mut moved = false;
        for i in 0..at.len() {
            for j in 0..i {
                let (dx, dy) = (at[i].0 - at[j].0, at[i].1 - at[j].1);
                let (over_x, over_y) = (ROOM.0 - dx.abs(), ROOM.1 - dy.abs());
                if over_x <= 0.5 || over_y <= 0.5 {
                    continue;
                }
                moved = true;
                if over_y <= over_x {
                    let step = over_y / 2.0 * if dy < 0.0 { -1.0 } else { 1.0 };
                    at[i].1 = (at[i].1 + step).clamp(0.0, h);
                    at[j].1 = (at[j].1 - step).clamp(0.0, h);
                } else {
                    let step = over_x / 2.0 * if dx < 0.0 { -1.0 } else { 1.0 };
                    at[i].0 = (at[i].0 + step).clamp(0.0, w);
                    at[j].0 = (at[j].0 - step).clamp(0.0, w);
                }
            }
        }
        if !moved {
            break;
        }
    }
}

pub(crate) fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.truncate(out.trim_end().len());
    out.push('…');
    out
}

fn svg(entities: &[&Entity], links: &[Link], points: &[(f64, f64)], height: f64) -> String {
    let mut out = format!(
        "<svg class=\"graph\" viewBox=\"0 0 {WIDTH} {height:.0}\" role=\"img\" aria-label=\"Graph of {} linked entities\">\
         <defs><marker id=\"arrow\" viewBox=\"0 0 8 8\" refX=\"8\" refY=\"4\" markerWidth=\"7\" markerHeight=\"7\" \
         orient=\"auto\"><path d=\"M0 0 8 4 0 8z\"/></marker></defs>",
        entities.len()
    );
    // Writing to a string doesn't fail.
    for link in links {
        let (a, b) = (points[link.from], points[link.to]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length = (dx * dx + dy * dy).sqrt().max(0.01);
        let gap = (RADIUS + 2.0).min(length / 2.0);
        let (ux, uy) = (dx / length * gap, dy / length * gap);
        let arrow = if link.directed { " marker-end=\"url(#arrow)\"" } else { "" };
        let labels = link.labels.iter().cloned().collect::<Vec<_>>().join(", ");
        let _ = write!(
            out,
            "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\"{arrow}><title>{}</title></line>",
            a.0 + ux,
            a.1 + uy,
            b.0 - ux,
            b.1 - uy,
            esc(&labels),
        );
        // Words on the lines only while they can be read.
        if links.len() <= 40 {
            let _ = write!(
                out,
                "<text class=\"link\" x=\"{:.1}\" y=\"{:.1}\">{}</text>",
                f64::midpoint(a.0, b.0),
                f64::midpoint(a.1, b.1) - 3.0,
                esc(&short(&labels, CAPTION)),
            );
        }
    }
    let mut families = BTreeSet::new();
    for (entity, (x, y)) in entities.iter().zip(points) {
        let family = family(&entity.schema);
        families.insert(family);
        let _ = write!(
            out,
            "<g><title>{}: {}</title><circle class=\"f{family}\" cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"{RADIUS}\"/>\
             <text x=\"{x:.1}\" y=\"{:.1}\">{}</text></g>",
            esc(&entity.kind()),
            esc(&entity.caption),
            y + RADIUS + 12.0,
            esc(&short(&entity.caption, CAPTION)),
        );
    }
    out.push_str("</svg><ul class=\"legend\">");
    for family in families {
        let _ = write!(out, "<li><i class=\"f{family}\"></i>{}</li>", FAMILY_NAMES[family]);
    }
    out.push_str("</ul>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(id: &str, schema: &str) -> Entity {
        Entity {
            id: id.to_owned(),
            schema: schema.to_owned(),
            caption: format!("<{id}>"),
            relationship: false,
            properties: Vec::new(),
            outside: 0,
        }
    }

    fn edge(from: &str, to: &str) -> Edge {
        Edge {
            id: 1,
            case_id: "c".to_owned(),
            entity_id: from.to_owned(),
            source_id: from.to_owned(),
            target_id: to.to_owned(),
            rel_entity_id: None,
            schema: "Ownership".to_owned(),
            prop: None,
            directed: true,
        }
    }

    #[test]
    fn linked_entities_are_drawn_apart_inside_the_picture_and_the_same_each_time() {
        let entities: Vec<Entity> = (0..30)
            .map(|i| entity(&format!("e{i:02}"), if i % 2 == 0 { "Person" } else { "HdDomain" }))
            .collect();
        let edges: Vec<Edge> =
            (1..29).map(|i| edge(&format!("e{:02}", i / 3), &format!("e{i:02}"))).collect();
        let drawing = draw(&entities, &edges);
        assert_eq!((drawing.drawn, drawing.crowded_out, drawing.unlinked), (29, 0, 1));
        assert_eq!(drawing, draw(&entities, &edges));
        assert!(drawing.svg.contains("&lt;e00&gt;") && !drawing.svg.contains("<e00>"));

        let links: Vec<Link> =
            (1..29).map(|i| Link { from: i / 3, to: i, directed: true, labels: BTreeSet::new() }).collect();
        let points = settle(29, &links, 540.0);
        for (i, a) in points.iter().enumerate() {
            assert!((0.0..=WIDTH).contains(&a.0) && (0.0..=540.0).contains(&a.1), "{a:?}");
            for b in &points[..i] {
                let apart = ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt();
                assert!(apart > 2.0 * RADIUS, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn a_crowd_is_cut_to_the_best_connected() {
        let entities: Vec<Entity> = (0..200).map(|i| entity(&format!("e{i:03}"), "Person")).collect();
        let mut edges: Vec<Edge> = (1..200).map(|i| edge("e000", &format!("e{i:03}"))).collect();
        edges.push(edge("e198", "e199"));
        let drawing = draw(&entities, &edges);
        assert_eq!((drawing.drawn, drawing.crowded_out), (MAX_NODES, 200 - MAX_NODES));
        assert!(drawing.svg.contains("&lt;e199&gt;") && !drawing.svg.contains("&lt;e197&gt;"));
    }

    #[test]
    fn nothing_linked_is_no_drawing() {
        let drawing = draw(&[entity("a", "Person"), entity("b", "Person")], &[edge("a", "a")]);
        assert_eq!(drawing, Drawing { unlinked: 2, ..Drawing::default() });
    }
}
