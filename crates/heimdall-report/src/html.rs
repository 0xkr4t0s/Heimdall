//! The report: one HTML file that loads nothing and runs nothing (its own policy forbids both), and
//! that prints to PDF from any browser. Pure: the same contents give the same text.

mod dossier;

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;

use heimdall_store::audit::ChainReport;
use serde_json::Value;
use time::OffsetDateTime;
use time::macros::format_description;

use crate::gather::{About, Bundle, Contents, Entity, Item, Location, Mark, Shown, Source, StatedValue};
use crate::layout;
use crate::narrative::{Block, Cited, Piece, Told};
use crate::package::file_name;

const STYLE: &str = include_str!("report.css");
const DOSSIER_STYLE: &str = include_str!("dossier.css");

/// A picture as the report carries it: re-encoded without its metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub media_type: &'static str,
    pub base64: String,
    pub width: u32,
    pub height: u32,
}

/// The pictures made for the report, by evidence hash.
#[derive(Debug, Clone, Default)]
pub struct Pictures {
    /// Of confirmed locations and a dossier's evidence blocks, large.
    pub large: HashMap<String, Picture>,
    /// For the evidence list.
    pub small: HashMap<String, Picture>,
    /// A dossier's map blocks as SVG, by block.
    pub maps: HashMap<String, String>,
}

/// What the report says about itself.
#[derive(Debug, Clone, Copy)]
pub struct Heading<'a> {
    pub title: &'a str,
    pub opening: &'a str,
    pub generator: &'a str,
}

/// Text for HTML content and quoted attributes.
pub fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            // Control characters mean nothing on a page, and some aren't allowed on one.
            c if c.is_control() && !matches!(c, '\n' | '\t') => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn when(at: OffsetDateTime) -> String {
    let format = format_description!("[year]-[month]-[day] [hour]:[minute] UTC");
    at.to_offset(time::UtcOffset::UTC).format(format).unwrap_or_default()
}

#[allow(clippy::cast_precision_loss)] // shown to one decimal
fn size(bytes: i64) -> String {
    let mut value = bytes as f64;
    for unit in ["bytes", "KB", "MB"] {
        if value < 1000.0 {
            return if unit == "bytes" { format!("{bytes} bytes") } else { format!("{value:.1} {unit}") };
        }
        value /= 1000.0;
    }
    format!("{value:.1} GB")
}

pub(crate) fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn first_upper(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// A time as the graph states it (UTC, `2026-10-03T08:31:00`), written like the report's own.
pub(crate) fn stated(at: &str) -> String {
    match (at.get(..10), at.get(10..11), at.get(11..16)) {
        (Some(day), Some("T"), Some(minute)) => format!("{day} {minute} UTC"),
        _ => at.to_owned(),
    }
}

/// Writing to a string doesn't fail.
macro_rules! put {
    ($out:expr, $($arg:tt)*) => { let _ = write!($out, $($arg)*); };
}

struct Report<'a> {
    contents: &'a Contents,
    pictures: &'a Pictures,
    /// `E1`, `E2`… in the order of the evidence list.
    numbers: HashMap<&'a str, usize>,
    captions: HashMap<&'a str, &'a str>,
}

/// Writes the report.
pub fn render(heading: Heading<'_>, contents: &Contents, pictures: &Pictures) -> String {
    let report = Report {
        contents,
        pictures,
        numbers: contents.evidence.iter().enumerate().map(|(i, e)| (e.sha256.as_str(), i + 1)).collect(),
        captions: contents.entities.iter().map(|e| (e.id.as_str(), e.caption.as_str())).collect(),
    };
    let mut out = String::new();
    let more = if contents.dossier.is_some() { DOSSIER_STYLE } else { "" };
    put!(
        out,
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" \
         content=\"default-src 'none'; img-src data:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta name=\"referrer\" content=\"no-referrer\"><title>{}</title><style>{STYLE}{more}</style></head><body><main>\n",
        esc(heading.title)
    );
    if let Some(dossier) = &contents.dossier {
        report.dossier(&mut out, heading, dossier);
    } else {
        report.header(&mut out, heading);
        report.narrative(&mut out);
        report.locations(&mut out);
        report.graph(&mut out);
        report.entities(&mut out);
        report.notes(&mut out);
    }
    report.evidence(&mut out);
    report.checking(&mut out);
    out.push_str("</main></body></html>\n");
    out
}

impl Report<'_> {
    fn title(&self, out: &mut String, heading: Heading<'_>) {
        let c = self.contents;
        put!(out, "<h1>{}</h1><p class=\"meta\">", esc(heading.title));
        if heading.title != c.case_title {
            put!(out, "Case: {}. ", esc(&c.case_title));
        }
        put!(out, "Made {} with {}.</p>", when(c.taken_at), esc(heading.generator));
    }

    fn header(&self, out: &mut String, heading: Heading<'_>) {
        let c = self.contents;
        out.push_str("<header>");
        self.title(out, heading);
        if !heading.opening.is_empty() {
            put!(out, "<div class=\"text\" dir=\"auto\">{}</div>", esc(heading.opening));
        }
        let things = c.entities.iter().filter(|e| !e.relationship).count();
        let mut parts = Vec::new();
        if c.narrative.is_some() {
            parts.push("<li><a href=\"#narrative\">Narrative</a></li>".to_owned());
        }
        for (count, one, many, anchor) in [
            (c.locations.len(), "confirmed location", "confirmed locations", "locations"),
            (things, "entity", "entities", "entities"),
            (c.entities.len() - things, "relationship", "relationships", "entities"),
            (c.notes.len(), "note", "notes", "notes"),
            (c.evidence.len(), "evidence item", "evidence items", "evidence"),
        ] {
            if count > 0 {
                parts.push(format!("<li><a href=\"#{anchor}\">{}</a></li>", plural(count, one, many)));
            }
        }
        put!(out, "<ul class=\"contents\">{}</ul></header>\n", parts.concat());
    }

    /// `E3`, linked; or the start of the hash of something the export doesn't hold.
    fn cite(&self, sha256: &str) -> String {
        match self.numbers.get(sha256) {
            Some(n) => format!("<a href=\"#e{n}\">E{n}</a>"),
            // A dossier says it once, in the list at its end: as a rule it holds only the files it shows.
            None if self.contents.dossier.is_some() => {
                format!("<span class=\"gone\">{}…</span>", esc(prefix(sha256)))
            }
            None => format!("<span class=\"gone\">{}… (not in this export)</span>", esc(prefix(sha256))),
        }
    }

    fn entity_link(&self, id: &str) -> String {
        let caption = self.captions.get(id).copied().filter(|c| !c.is_empty()).unwrap_or("(no name)");
        format!("<a href=\"#{}\"><bdi>{}</bdi></a>", anchor(id), esc(caption))
    }

    fn picture(&self, out: &mut String, picture: Option<&Picture>, alt: &str) {
        if let Some(p) = picture {
            put!(
                out,
                "<img src=\"data:{};base64,{}\" width=\"{}\" height=\"{}\" alt=\"{}\">",
                p.media_type,
                p.base64,
                p.width,
                p.height,
                esc(alt)
            );
        }
    }

    fn narrative(&self, out: &mut String) {
        let Some(told) = &self.contents.narrative else { return };
        put!(out, "<section id=\"narrative\"><h2>Narrative</h2>\n<p class=\"by-ai\">{}</p>", drafted(told));
        for block in &told.blocks {
            let (tag, pieces) = match block {
                Block::Heading(pieces) => ("h3", pieces),
                Block::Paragraph(pieces) => ("p", pieces),
            };
            put!(out, "<{tag} class=\"told\" dir=\"auto\">");
            for piece in pieces {
                match piece {
                    Piece::Text(text) => out.push_str(&esc(text)),
                    Piece::Cite(n) => {
                        put!(out, "<a href=\"#s{n}\">[{n}]</a>");
                    }
                }
            }
            put!(out, "</{tag}>\n");
        }
        if !told.sources.is_empty() {
            out.push_str("<h3>What the narrative cites</h3><ol class=\"cited\">");
            for (i, source) in told.sources.iter().enumerate() {
                put!(out, "<li id=\"s{}\">{}</li>", i + 1, self.cited(source));
            }
            out.push_str("</ol>");
        }
        out.push_str("</section>\n");
    }

    fn cited(&self, source: &Cited) -> String {
        let c = self.contents;
        let missing = String::new;
        match source {
            Cited::Value { entity, property, value } => {
                let Some(entity) = c.entities.get(*entity) else { return missing() };
                let Some(property) = entity.properties.get(*property) else { return missing() };
                let Some(value) = property.values.get(*value) else { return missing() };
                format!(
                    "{}, {}: {} <span class=\"hint\">({})</span>",
                    self.entity_link(&entity.id),
                    esc(&property.label.to_lowercase()),
                    self.value(value),
                    self.sources(&value.sources).replace("<br>", "; ")
                )
            }
            Cited::Note(at) => {
                let Some(note) = c.notes.get(*at) else { return missing() };
                format!("<a href=\"#note{}\">The operator's note of {}</a>", at + 1, when(note.created_at))
            }
            Cited::Location { entity_id, text, sha256 } => {
                let file = sha256.as_deref().map(|sha256| format!(" ({})", self.cite(sha256)));
                format!(
                    "{}. <span dir=\"auto\">{}</span>{}",
                    self.entity_link(entity_id),
                    esc(text),
                    file.unwrap_or_default()
                )
            }
            Cited::File { sha256 } => {
                let name = c.item(sha256).map(|item| item.original_name.as_deref().unwrap_or(&item.mime));
                format!("{} <bdi>{}</bdi>", self.cite(sha256), esc(name.unwrap_or_default()))
            }
        }
    }

    fn locations(&self, out: &mut String) {
        let locations = &self.contents.locations;
        if locations.is_empty() {
            return;
        }
        out.push_str("<section id=\"locations\"><h2>Confirmed locations</h2>\n");
        for location in locations {
            self.location(out, location);
        }
        out.push_str("</section>\n");
    }

    fn location(&self, out: &mut String, location: &Location) {
        let bundle = location.bundles.first();
        let label = bundle.map(|b| b.label.as_str()).filter(|l| !l.is_empty());
        let name = Some(location.name.as_str()).filter(|n| !n.is_empty()).or(label).unwrap_or("Location");
        put!(
            out,
            "<article class=\"location\"><h3><bdi>{}</bdi></h3><p class=\"point\">{}, {}{}</p><dl>",
            esc(name),
            esc(&location.latitude),
            esc(&location.longitude),
            location.accuracy_m.as_ref().map_or_else(String::new, |m| format!(" ± {} m", esc(m))),
        );
        if let Some(subject) = &location.subject
            && self.captions.contains_key(subject.as_str())
        {
            put!(out, "<dt>Located media</dt><dd>{}</dd>", self.entity_link(subject));
        }
        if let Some(method) = &location.method {
            put!(out, "<dt>Method</dt><dd>{}</dd>", esc(&first_upper(method)));
        }
        if let Some(at) = &location.confirmed_at {
            put!(out, "<dt>Confirmed</dt><dd>{} by the operator</dd>", esc(&stated(at)));
        }
        match bundle {
            Some(bundle) => self.bundle(out, location, bundle),
            None => out.push_str(
                "</dl><p class=\"hint\">Confirmed without a verification bundle: the case holds no \
                 comparison pictures for this location.</p>",
            ),
        }
        out.push_str("</article>\n");
    }

    fn bundle(&self, out: &mut String, location: &Location, bundle: &Bundle) {
        put!(out, "<dt>Bundle</dt><dd>{}", self.cite(&bundle.manifest_sha256));
        if let Some(stamp) = self.stamp(&bundle.manifest_sha256) {
            put!(out, ", {stamp}");
        }
        out.push_str("</dd>");
        if location.bundles.len() > 1 {
            let older: Vec<String> =
                location.bundles[1..].iter().map(|b| self.cite(&b.manifest_sha256)).collect();
            put!(out, "<dt>Earlier bundles</dt><dd>{}</dd>", older.join(", "));
        }
        out.push_str("</dl>");
        if !bundle.note.is_empty() {
            put!(out, "<h4>Why this place</h4><div class=\"text\" dir=\"auto\">{}</div>", esc(&bundle.note));
        }
        self.marks(out, &bundle.marks);
        // Side by side when there is one; it holds the crop and the reference already.
        let part = |role: &str| bundle.parts.iter().find(|(r, _)| r == role).map(|(_, sha256)| sha256);
        let subject = part("subject_crop").or(bundle.subject_sha256.as_ref());
        let shown: Vec<(&str, &String)> = match part("side_by_side") {
            Some(both) => vec![("The media and the reference, side by side", both)],
            None => [("The media", subject), ("The reference", part("reference"))]
                .into_iter()
                .filter_map(|(what, sha256)| Some((what, sha256?)))
                .collect(),
        };
        out.push_str("<div class=\"pictures\">");
        for (what, sha256) in shown {
            if let Some(picture) = self.pictures.large.get(sha256) {
                out.push_str("<figure>");
                self.picture(out, Some(picture), what);
                put!(out, "<figcaption>{what} ({})</figcaption></figure>", self.cite(sha256));
            }
        }
        out.push_str("</div>");
        if let Some(challenge) = &bundle.challenge {
            self.challenge(out, challenge);
        }
        let parts: Vec<String> =
            bundle
                .subject_sha256
                .iter()
                .map(|sha256| format!("<li>Located media: {}</li>", self.cite(sha256)))
                .chain(bundle.parts.iter().map(|(role, sha256)| {
                    format!("<li>{}: {}</li>", esc(role_name(role)), self.cite(sha256))
                }))
                .chain(bundle.left_out.iter().map(|(role, why)| {
                    format!("<li>No {}: {}</li>", esc(&role_name(role).to_lowercase()), esc(why))
                }))
                .collect();
        put!(out, "<h4>What the bundle holds</h4><ul class=\"parts\">{}</ul>", parts.concat());
    }

    fn marks(&self, out: &mut String, marks: &[Mark]) {
        if marks.is_empty() {
            return;
        }
        out.push_str("<h4>What the operator compared</h4><ul class=\"parts\">");
        for mark in marks {
            let compared = match &mark.reference_sha256 {
                Some(sha256) => format!("compared with {}", self.cite(sha256)),
                None => "judged without a picture".to_owned(),
            };
            put!(
                out,
                "<li><b>{}</b>: <span dir=\"auto\">{}</span> <span class=\"hint\">({}{compared})</span></li>",
                esc(verdict_name(&mark.verdict)),
                esc(&mark.summary),
                if mark.against { "speaks against the place, " } else { "" },
            );
        }
        out.push_str("</ul>");
    }

    fn challenge(&self, out: &mut String, challenge: &Value) {
        let text = |value: &Value, key: &str| {
            value.get(key).and_then(Value::as_str).unwrap_or_default().trim().to_owned()
        };
        let against =
            challenge.get("contradictions").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        let assessment = text(challenge, "assessment");
        if assessment.is_empty() && against.is_empty() {
            return;
        }
        out.push_str("<div class=\"ai\"><h4>What an AI model said against it</h4>");
        if !assessment.is_empty() {
            put!(out, "<p dir=\"auto\">{}</p>", esc(&assessment));
        }
        if against.is_empty() {
            out.push_str("<p>It named no contradiction.</p>");
        } else {
            out.push_str("<ul>");
            for item in against {
                put!(
                    out,
                    "<li><b>{}</b> <span dir=\"auto\">{}</span></li>",
                    esc(&first_upper(&text(item, "severity"))),
                    esc(&text(item, "text"))
                );
            }
            out.push_str("</ul>");
        }
        out.push_str("</div>");
    }

    fn graph(&self, out: &mut String) {
        let drawing = layout::draw(&self.contents.entities, &self.contents.edges);
        if drawing.svg.is_empty() {
            return;
        }
        put!(out, "<section id=\"graph\"><h2>How they are linked</h2>\n{}", drawing.svg);
        let mut rest = Vec::new();
        if drawing.crowded_out > 0 {
            rest.push(format!(
                "The {} best connected are drawn; {} more are only listed.",
                drawing.drawn,
                plural(drawing.crowded_out, "linked entity", "linked entities")
            ));
        }
        if drawing.unlinked > 0 {
            rest.push(format!(
                "{} without a link to another one in this report {} listed below.",
                plural(drawing.unlinked, "entity", "entities"),
                if drawing.unlinked == 1 { "is" } else { "are" }
            ));
        }
        if !rest.is_empty() {
            put!(out, "<p class=\"hint\">{}</p>", rest.join(" "));
        }
        out.push_str("</section>\n");
    }

    fn entities(&self, out: &mut String) {
        if self.contents.entities.is_empty() {
            return;
        }
        out.push_str("<section id=\"entities\"><h2>Entities</h2>\n");
        let mut kind = String::new();
        for entity in &self.contents.entities {
            if entity.kind() != kind {
                kind = entity.kind();
                put!(out, "<h3 class=\"kind\">{}</h3>\n", esc(&kind));
            }
            self.entity(out, entity);
        }
        out.push_str("</section>\n");
    }

    fn entity(&self, out: &mut String, entity: &Entity) {
        let caption = if entity.caption.is_empty() { "(no name)" } else { &entity.caption };
        put!(
            out,
            "<article class=\"entity\" id=\"{}\"><h4><bdi>{}</bdi></h4><table>",
            anchor(&entity.id),
            esc(caption)
        );
        for property in &entity.properties {
            for (i, value) in property.values.iter().enumerate() {
                let label = if i == 0 { esc(&property.label) } else { String::new() };
                put!(
                    out,
                    "<tr><th scope=\"row\">{label}</th><td>{}</td><td class=\"source\">{}</td></tr>",
                    self.value(value),
                    self.sources(&value.sources)
                );
            }
        }
        out.push_str("</table>");
        if entity.outside > 0 {
            put!(
                out,
                "<p class=\"hint\">{} to entities that are not in this report.</p>",
                plural(entity.outside, "link", "links")
            );
        }
        out.push_str("</article>\n");
    }

    fn value(&self, value: &StatedValue) -> String {
        match &value.shown {
            Shown::Entity(id) => self.entity_link(id),
            Shown::Text(text) if is_sha256(text) => format!("<code>{}</code>", esc(text)),
            Shown::Text(text) => format!("<span class=\"value\" dir=\"auto\">{}</span>", esc(text)),
        }
    }

    /// Who said it, once each, with the evidence.
    fn sources(&self, sources: &[Source]) -> String {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for source in sources {
            let who = match (&source.model, &source.adapter) {
                (Some(model), _) => {
                    format!("<span class=\"by-ai\">AI ({}), accepted by the operator</span>", esc(model))
                }
                (None, Some(adapter)) => esc(adapter),
                (None, None) => esc(&first_upper(&source.origin)),
            };
            let text = match &source.evidence_sha256 {
                Some(sha256) => format!("{} {who}", self.cite(sha256)),
                None => who,
            };
            if seen.insert(text.clone()) {
                out.push(text);
            }
        }
        out.join("<br>")
    }

    fn notes(&self, out: &mut String) {
        if self.contents.notes.is_empty() {
            return;
        }
        out.push_str("<section id=\"notes\"><h2>Notes</h2>\n");
        for (i, note) in self.contents.notes.iter().enumerate() {
            let about = match &note.about {
                About::Case => String::new(),
                About::Entity(id) => format!("About {}. ", self.entity_link(id)),
                About::Outside => "About an entity that is not in this report. ".to_owned(),
            };
            let changed = if note.updated_at == note.created_at {
                String::new()
            } else {
                format!(", changed {}", when(note.updated_at))
            };
            put!(
                out,
                "<article class=\"note\" id=\"note{}\"><p class=\"meta\">{about}Written {}{changed}.</p>\
                 <div class=\"text\" dir=\"auto\">{}</div></article>\n",
                i + 1,
                when(note.created_at),
                esc(&note.text)
            );
        }
        out.push_str("</section>\n");
    }

    /// `time stamped 2026-…` when a trusted authority saw the item.
    fn stamp(&self, sha256: &str) -> Option<String> {
        let token = self.contents.tokens.get(sha256)?.first()?;
        let at = token.transform_text("timestamp").and_then(heimdall_core::timeutil::parse_py_isoformat)?;
        Some(format!("trusted time stamp {}", when(at)))
    }

    fn evidence(&self, out: &mut String) {
        if self.contents.evidence.is_empty() {
            return;
        }
        out.push_str(
            "<section id=\"evidence\"><h2>Evidence</h2>\
             <p class=\"hint\">Oldest first. The SHA-256 was taken when the file was saved, and again when \
             this export was made. Previews are smaller copies without metadata; the files themselves are \
             in the export's evidence folder.</p>\n",
        );
        for (i, item) in self.contents.evidence.iter().enumerate() {
            self.item(out, i + 1, item);
        }
        out.push_str("</section>\n");
    }

    fn item(&self, out: &mut String, number: usize, item: &Item) {
        let name = item.original_name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&item.mime);
        put!(out, "<article class=\"item\" id=\"e{number}\"><div class=\"preview\">");
        self.picture(out, self.pictures.small.get(&item.sha256), "Preview");
        put!(
            out,
            "</div><div><h4>E{number} <bdi>{}</bdi></h4><dl><dt>Saved</dt><dd>{}, {}{}</dd><dt>File</dt><dd>{}, {}</dd>",
            esc(name),
            when(item.captured_at),
            origin(&item.origin),
            match (&item.adapter, &item.adapter_version) {
                (Some(adapter), Some(version)) => format!(" by {} {}", esc(adapter), esc(version)),
                (Some(adapter), None) => format!(" by {}", esc(adapter)),
                _ => String::new(),
            },
            esc(&item.mime),
            size(item.size),
        );
        if let Some(url) = item.source_url.as_deref().filter(|u| !u.is_empty()) {
            put!(out, "<dt>Source</dt><dd class=\"url\">{}</dd>", esc(url));
        }
        if let Some(parent) = &item.derived_from_sha256 {
            put!(out, "<dt>Made from</dt><dd>{}</dd>", self.cite(parent));
        }
        for (service, url) in item.archive_urls.as_object().into_iter().flatten() {
            if let Some(url) = url.as_str() {
                put!(out, "<dt>Archived</dt><dd class=\"url\">{}: {}</dd>", esc(service), esc(url));
            }
        }
        if let Some(stamp) = self.stamp(&item.sha256) {
            put!(out, "<dt>Time</dt><dd>{}</dd>", first_upper(&stamp));
        }
        put!(
            out,
            "<dt>SHA-256</dt><dd><code>{}</code></dd><dt>In the ZIP</dt><dd><code>{}</code></dd></dl></div></article>\n",
            esc(&item.sha256),
            esc(&file_name(item)),
        );
    }

    fn checking(&self, out: &mut String) {
        let c = self.contents;
        out.push_str(
            "<section id=\"checking\"><h2>Checking this report</h2>\
             <p>The export is a ZIP file with this report, the evidence files, the entities as \
             FollowTheMoney data, the audit log and a list of SHA-256 hashes. Heimdall's \
             <code>scripts/verify_export.py</code> checks all of it without a network connection: \
             <code>python3 verify_export.py export.zip</code>. Without it, unpack the ZIP and run \
             <code>sha256sum -c manifest.sha256</code>.</p><ul>",
        );
        let ChainReport { ok, checked, broken_at_id, .. } = &c.audit.chain;
        if *ok {
            put!(
                out,
                "<li>The audit log was intact when this report was made ({}).</li>",
                plural(usize::try_from(*checked).unwrap_or(usize::MAX), "entry checked", "entries checked")
            );
        } else {
            put!(
                out,
                "<li class=\"bad\">The audit log was not intact when this report was made: entry {} does not \
                 match its hash.</li>",
                broken_at_id.unwrap_or_default()
            );
        }
        put!(
            out,
            "<li>{} of this case {} in the export.</li>",
            plural(c.audit.rows.len(), "audit entry", "audit entries"),
            if c.audit.rows.len() == 1 { "is" } else { "are" }
        );
        if c.audit.withheld > 0 {
            put!(
                out,
                "<li>{} about things outside this report {} left out.</li>",
                plural(c.audit.withheld, "further entry", "further entries"),
                if c.audit.withheld == 1 { "is" } else { "are" }
            );
        }
        let stamps = c.tokens.values().map(Vec::len).sum::<usize>();
        if stamps > 0 {
            put!(
                out,
                "<li>{} from an outside authority {} in the export.</li>",
                plural(stamps, "trusted time stamp", "trusted time stamps"),
                if stamps == 1 { "is" } else { "are" }
            );
        }
        out.push_str("</ul>");
        if !c.left_out.is_empty() {
            out.push_str("<h3>Mentioned but not included</h3><ul class=\"left-out\">");
            for item in &c.left_out {
                put!(out, "<li><code>{}</code> {}</li>", esc(&item.sha256), item.why);
            }
            out.push_str("</ul>");
        }
        out.push_str("</section>\n");
    }
}

/// Who wrote the narrative, and whether the operator did anything about it (AI-002).
fn drafted(told: &Told) -> String {
    let model = told.model.as_deref().map_or_else(String::new, |model| format!(" ({})", esc(model)));
    let then = if told.edited {
        "and changed by the operator before this report was made. A sentence without a number may be the \
         operator's own."
    } else {
        "and put in this report by the operator without a change."
    };
    format!(
        "Drafted by an AI model{model} from the contents of this report, {then} The numbers lead to what a sentence rests on."
    )
}

fn anchor(id: &str) -> String {
    format!("n-{}", esc(id))
}

fn prefix(sha256: &str) -> &str {
    sha256.get(..12).unwrap_or(sha256)
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn origin(origin: &str) -> &'static str {
    match origin {
        "upload" => "uploaded",
        "capture" => "captured in a browser",
        "download" => "downloaded",
        "derived" => "made from another item",
        _ => "fetched",
    }
}

fn role_name(role: &str) -> &str {
    match role {
        "subject_crop" => "Part of the media",
        "reference" => "Reference",
        "side_by_side" => "Side by side comparison",
        "trail" => "Investigation trail",
        "pair_match" => "Matched points",
        other => other,
    }
}

/// As the check screen says it.
pub(crate) fn verdict_name(verdict: &str) -> &str {
    match verdict {
        "same" => "Same",
        "different" => "Different",
        "cant_tell" => "Can't tell",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_from_a_case_cant_become_markup() {
        assert_eq!(
            esc("<img src=x onerror='a'>&\"\u{0}\n"),
            "&lt;img src=x onerror=&#39;a&#39;&gt;&amp;&quot;\u{fffd}\n"
        );
    }

    #[test]
    fn sizes_and_counts_read_well() {
        assert_eq!(stated("2026-10-03T08:31:59"), "2026-10-03 08:31 UTC");
        assert_eq!(stated("2026-10"), "2026-10");
        assert_eq!(size(999), "999 bytes");
        assert_eq!(size(1500), "1.5 KB");
        assert_eq!(size(4_200_000), "4.2 MB");
        assert_eq!(size(7_000_000_000), "7.0 GB");
        assert_eq!(
            (plural(1, "note", "notes"), plural(0, "note", "notes")),
            ("1 note".into(), "0 notes".into())
        );
    }
}
