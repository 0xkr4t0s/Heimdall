//! A dossier's blocks in the report, in the operator's order.

use std::fmt::Write as _;

use heimdall_timeline::{Claim, Estimate, Relation, Span, Trust};

use super::{Heading, Report, esc, is_sha256, plural, when};
use crate::dossier::change::{claim_name, link_words};
use crate::dossier::freeze::{Frozen, FrozenBlock};
use crate::dossier::live::{ChainNow, EntityNow, ItemNow, MapNow, Now, SetNow, Station, TimelineNow, Value};

/// Writing to a string doesn't fail.
macro_rules! put {
    ($out:expr, $($arg:tt)*) => { let _ = write!($out, $($arg)*); };
}

/// The markup of text blocks: headings, lists, paragraphs and bold text. Everything else is itself.
pub fn text(out: &mut String, text: &str) {
    #[derive(PartialEq)]
    enum Open {
        Nothing,
        Paragraph,
        List,
    }
    let mut open = Open::Nothing;
    let close = |out: &mut String, open: &mut Open| {
        out.push_str(match open {
            Open::Nothing => "",
            Open::Paragraph => "</p>",
            Open::List => "</ul>",
        });
        *open = Open::Nothing;
    };
    for line in text.lines() {
        // The report has its own h1.
        let heading = [("# ", 2), ("## ", 3), ("### ", 4)]
            .into_iter()
            .find_map(|(mark, level)| Some((level, line.strip_prefix(mark)?)));
        if let Some((level, words)) = heading {
            close(out, &mut open);
            put!(out, "<h{level} dir=\"auto\">{}</h{level}>", bold(words));
        } else if let Some(words) = line.strip_prefix("- ") {
            if open != Open::List {
                close(out, &mut open);
                out.push_str("<ul>");
                open = Open::List;
            }
            put!(out, "<li dir=\"auto\">{}</li>", bold(words));
        } else if line.trim().is_empty() {
            close(out, &mut open);
        } else if open == Open::Paragraph {
            put!(out, "<br>{}", bold(line));
        } else {
            close(out, &mut open);
            put!(out, "<p dir=\"auto\">{}", bold(line));
            open = Open::Paragraph;
        }
    }
    close(out, &mut open);
}

/// `**` in pairs, right around something.
fn bold(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some((before, after)) = rest.split_once("**") {
        match after.split_once("**") {
            Some((words, more)) if !words.is_empty() && words.trim() == words => {
                put!(out, "{}<b>{}</b>", esc(before), esc(words));
                rest = more;
            }
            _ => {
                put!(out, "{}**", esc(before));
                rest = after;
            }
        }
    }
    out.push_str(&esc(rest));
    out
}

fn span(span: &Span) -> String {
    match (span.start, span.end) {
        (Some(from), Some(to)) if from == to => when(from),
        (Some(from), Some(to)) => format!("{} to {}", when(from), when(to)),
        (Some(from), None) => format!("after {}", when(from)),
        (None, Some(to)) => format!("before {}", when(to)),
        (None, None) => "any time".to_owned(),
    }
}

fn estimate(e: &Estimate) -> String {
    if e.earliest.is_none() && e.latest.is_none() {
        return "not known".to_owned();
    }
    let windows: Vec<String> = e.windows.iter().map(span).collect();
    let when = match windows.len() {
        1..=4 => windows.join(", or "),
        _ => span(&Span { start: e.earliest, end: e.latest }),
    };
    match e.trust {
        Some(trust) => format!("{when} ({} trust)", trust_name(trust)),
        None => when,
    }
}

fn trust_name(trust: Trust) -> &'static str {
    match trust {
        Trust::High => "high",
        Trust::Medium => "medium",
        Trust::Low => "low",
    }
}

fn says(claim: &Claim) -> String {
    let windows = claim.windows.iter().take(6).map(span).collect::<Vec<_>>().join(", or ");
    let windows = if claim.windows.len() > 6 { format!("{windows}, …") } else { windows };
    match claim.relation {
        _ if claim.windows.is_empty() => {
            claim.stated.clone().unwrap_or_else(|| "no time that fits".to_owned())
        }
        Relation::Reference => format!("{windows}, to compare with"),
        _ => windows,
    }
}

impl Report<'_> {
    pub(super) fn dossier(&self, out: &mut String, heading: Heading<'_>, dossier: &Frozen) {
        out.push_str("<header>");
        self.title(out, heading);
        out.push_str("</header>\n");
        for block in &dossier.blocks {
            put!(out, "<section class=\"block of-{}\">", block.kind);
            self.block(out, block);
            out.push_str("</section>\n");
        }
    }

    fn block(&self, out: &mut String, block: &FrozenBlock) {
        match &block.now {
            Now::Text(words) => text(out, words),
            Now::Entity(entity) => self.shown_entity(out, entity),
            Now::Set(set) => self.table(out, set),
            Now::Chain(chains) => self.chains(out, chains),
            Now::Map(map) => self.map(out, &block.id, map),
            Now::Evidence(item) => self.shown_item(out, item),
            Now::Timeline(timeline) => self.timeline(out, timeline),
            Now::Missing(why) => {
                put!(out, "<p class=\"bad\">{}</p>", esc(why));
            }
        }
    }

    fn block_heading(out: &mut String, heading: &str) {
        if !heading.is_empty() {
            put!(out, "<h3 dir=\"auto\">{}</h3>", esc(heading));
        }
    }

    fn shown_value(value: &Value) -> String {
        match &value.entity {
            Some(entity) => format!("<bdi>{}</bdi>", esc(caption(&entity.caption))),
            None if is_sha256(&value.text) => format!("<code>{}</code>", esc(&value.text)),
            None => format!("<span class=\"value\" dir=\"auto\">{}</span>", esc(&value.text)),
        }
    }

    fn shown_entity(&self, out: &mut String, entity: &EntityNow) {
        if let Some(location) = &entity.location {
            self.location(out, location);
        }
        put!(
            out,
            "<article class=\"entity\"><h3><bdi>{}</bdi> <span class=\"type\">{}</span></h3><table>",
            esc(caption(&entity.is.caption)),
            esc(&entity.kind)
        );
        for prop in &entity.props {
            for (i, value) in prop.values.iter().enumerate() {
                put!(
                    out,
                    "<tr><th scope=\"row\">{}</th><td>{}</td><td class=\"source\">{}</td></tr>",
                    if i == 0 { esc(&prop.label) } else { String::new() },
                    Self::shown_value(value),
                    self.sources(&value.sources)
                );
            }
        }
        out.push_str("</table></article>");
    }

    fn table(&self, out: &mut String, set: &SetNow) {
        Self::block_heading(out, &set.heading);
        if set.rows.is_empty() {
            out.push_str("<p class=\"hint\">Nothing in the case fits.</p>");
            return;
        }
        out.push_str("<div class=\"wide\"><table class=\"set\"><thead><tr><th>Name</th><th>Type</th>");
        for column in &set.columns {
            put!(out, "<th>{}</th>", esc(&column.label));
        }
        out.push_str("</tr></thead><tbody>");
        for row in &set.rows {
            put!(out, "<tr><td><bdi>{}</bdi></td><td>{}</td>", esc(caption(&row.is.caption)), esc(&row.kind));
            for column in &set.columns {
                out.push_str("<td>");
                let values = row.props.iter().filter(|p| p.name == column.name).flat_map(|p| &p.values);
                for value in values {
                    put!(
                        out,
                        "<div>{} <span class=\"by\">{}</span></div>",
                        Self::shown_value(value),
                        self.sources(&value.sources)
                    );
                }
                out.push_str("</td>");
            }
            out.push_str("</tr>");
        }
        out.push_str("</tbody></table></div>");
        Self::rest(out, set.rows.len(), set.total);
    }

    /// Says so when a block doesn't list all there is.
    fn rest(out: &mut String, listed: usize, total: i64) {
        if usize::try_from(total).is_ok_and(|total| total > listed) {
            put!(out, "<p class=\"hint\">{listed} of {total} are shown.</p>");
        }
    }

    fn chains(&self, out: &mut String, found: &ChainNow) {
        Self::block_heading(out, &found.heading);
        let station = |thing: &Station| {
            let (caption, kind) = (esc(caption(&thing.is.caption)), esc(&thing.kind));
            format!("<bdi>{caption}</bdi> <span class=\"type\">{kind}</span>")
        };
        if found.both > 0 {
            let named: Vec<String> = found.in_both.iter().map(station).collect();
            put!(out, "<p>At both ends: {}", named.join(", "));
            if found.both > named.len() {
                put!(out, " and {} more", found.both - named.len());
            }
            out.push_str("</p>");
        }
        for chain in &found.chains {
            out.push_str("<ol class=\"links\">");
            for (n, thing) in chain.things.iter().enumerate() {
                put!(out, "<li>{}", station(thing));
                let links = chain.links.get(n).map(Vec::as_slice).unwrap_or_default();
                for link in links {
                    let arrow = match link.forward {
                        Some(true) => "↓ ",
                        Some(false) => "↑ ",
                        None => "",
                    };
                    put!(
                        out,
                        "<div class=\"link\">{arrow}<span dir=\"auto\">{}</span>",
                        esc(&link_words(link))
                    );
                    for prop in &link.props {
                        let values: Vec<String> = prop.values.iter().map(Self::shown_value).collect();
                        put!(out, "<div>{}: {}</div>", esc(&prop.label), values.join(", "));
                    }
                    put!(out, "<div class=\"by\">{}</div></div>", self.sources(&link.sources));
                }
                out.push_str("</li>");
            }
            out.push_str("</ol>");
        }
        let hint = if found.chains.is_empty() {
            let links = plural(found.searched, "link", "links");
            Some(if found.searched == 0 {
                "The search was cut short before it found anything.".to_owned()
            } else {
                format!("No chain of up to {links} connects them in this case.")
            })
        } else if found.total > found.chains.len() || found.more {
            let least = if found.more { "at least " } else { "" };
            Some(format!("{} of {least}{} chains are shown.", found.chains.len(), found.total))
        } else {
            None
        };
        if let Some(hint) = hint {
            put!(out, "<p class=\"hint\">{hint}</p>");
        }
        if found.cut_short && found.searched > 0 {
            out.push_str("<p class=\"hint\">The search was cut short, so there can be more.</p>");
        }
    }

    fn map(&self, out: &mut String, id: &str, map: &MapNow) {
        Self::block_heading(out, &map.heading);
        if let Some(svg) = self.pictures.maps.get(id) {
            out.push_str(svg);
        }
        if map.places.is_empty() {
            out.push_str("<p class=\"hint\">Nothing in the case has coordinates here.</p>");
            return;
        }
        out.push_str("<table class=\"set\"><tbody>");
        for (n, place) in map.places.iter().enumerate() {
            put!(
                out,
                "<tr><td class=\"number\">{}</td><td><bdi>{}</bdi></td><td>{}</td><td>{}, {}{}</td><td class=\"by\">{}</td></tr>",
                n + 1,
                esc(caption(&place.is.caption)),
                esc(&place.kind),
                place.latitude,
                place.longitude,
                place.accuracy_m.map_or_else(String::new, |m| format!(" ± {m} m")),
                self.sources(&place.sources)
            );
        }
        out.push_str("</tbody></table>");
        Self::rest(out, map.places.len(), map.total);
    }

    fn shown_item(&self, out: &mut String, shown: &ItemNow) {
        let item = &shown.item;
        let name = item.original_name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&item.mime);
        out.push_str("<figure>");
        self.picture(out, self.pictures.large.get(&item.sha256), name);
        put!(out, "<figcaption>");
        if !shown.caption.is_empty() {
            put!(out, "<span class=\"caption\" dir=\"auto\">{}</span> ", esc(&shown.caption));
        }
        put!(out, "{} <bdi>{}</bdi>, saved {}", self.cite(&item.sha256), esc(name), when(item.captured_at));
        if let Some(url) = item.source_url.as_deref().filter(|url| !url.is_empty()) {
            put!(out, " from {}", esc(url));
        }
        out.push_str("</figcaption></figure>");
    }

    fn timeline(&self, out: &mut String, timeline: &TimelineNow) {
        Self::block_heading(out, &timeline.heading);
        if timeline.items.is_empty() {
            out.push_str("<p class=\"hint\">The case has no images or videos.</p>");
        }
        for item in &timeline.items {
            let name = item.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&item.mime);
            put!(
                out,
                "<article class=\"made\"><h4><bdi>{}</bdi> {}</h4>",
                esc(name),
                self.cite(&item.sha256),
            );
            if let Some(url) = item.source_url.as_deref().filter(|url| !url.is_empty()) {
                put!(out, "<p class=\"hint\">{}</p>", esc(url));
            }
            put!(out, "<p>Made: <b>{}</b></p><table class=\"set\"><tbody>", esc(&estimate(&item.best)));
            for claim in &item.claims {
                put!(
                    out,
                    "<tr><td>{}{}</td><td dir=\"auto\">{}</td><td>{}</td><td class=\"by\">{} trust: {}{}</td></tr>",
                    claim_name(claim.kind),
                    if claim.used { "" } else { " (not used)" },
                    esc(&claim.source),
                    esc(&says(claim)),
                    super::first_upper(trust_name(claim.trust)),
                    esc(&claim.reason),
                    claim
                        .evidence_sha256
                        .as_ref()
                        .map_or_else(String::new, |sha| format!(" {}", self.cite(sha))),
                );
            }
            out.push_str("</tbody></table></article>");
        }
        if timeline.total > timeline.items.len() {
            put!(
                out,
                "<p class=\"hint\">{} of {} are shown.</p>",
                timeline.items.len(),
                plural(timeline.total, "file", "files")
            );
        }
    }
}

fn caption(caption: &str) -> &str {
    if caption.is_empty() { "(no name)" } else { caption }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn html(words: &str) -> String {
        let mut out = String::new();
        text(&mut out, words);
        out
    }

    #[test]
    fn text_has_headings_lists_paragraphs_and_bold() {
        assert_eq!(
            html("# One\nTwo **three**\nfour\n\n- five\n- **six**\nseven"),
            "<h2 dir=\"auto\">One</h2><p dir=\"auto\">Two <b>three</b><br>four</p>\
             <ul><li dir=\"auto\">five</li><li dir=\"auto\"><b>six</b></li></ul><p dir=\"auto\">seven</p>"
        );
    }

    #[test]
    fn whatever_is_no_markup_of_ours_is_text() {
        assert_eq!(
            html("<b>x</b> [a](javascript:b)"),
            "<p dir=\"auto\">&lt;b&gt;x&lt;/b&gt; [a](javascript:b)</p>"
        );
        assert_eq!(html("#One\n**** a ** b"), "<p dir=\"auto\">#One<br>**** a ** b</p>");
        assert_eq!(html(""), "");
        assert_eq!(bold("**<i>**"), "<b>&lt;i&gt;</b>");
    }
}
