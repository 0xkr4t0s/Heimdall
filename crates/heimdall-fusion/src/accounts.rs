//! The account that posted a copy, in the graph (INV-010, 03 §9): a `UserAccount`, the media's
//! `Image` or `Video`, and an `UnknownLink` with role `posted` between them that holds the time and
//! the address of the post.
//!
//! The operator adds an account; what is written are the statements of the adapter that found it,
//! citing its run and evidence, as "add to graph" does for a page (MV-009). The link says that the
//! account posted the media, not that it was first: another copy can turn up later, and the times on
//! the links tell the order.

use std::collections::{HashMap, HashSet};

use heimdall_ftm::Props;
use heimdall_graph::service::{WriteOptions, default_confidence, lock_case, root_of, roots_of};
use heimdall_graph::{Origin, Source, write_entity};
use serde::Serialize;
use sqlx::PgConnection;

use crate::copies::{self, Account, CaseCopies, MediaCopy};
use crate::error::FusionError;
use crate::store::AdapterKinds;

pub const ACCOUNT: &str = "UserAccount";
const LINK: &str = "UnknownLink";
/// The role of the link from an account to what it posted.
pub const ROLE: &str = "posted";

/// What [`link`] wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Linked {
    pub account_id: String,
    pub caption: String,
    pub media_id: String,
    pub link_id: String,
    /// The link is new; otherwise statements were added or seen again.
    pub created: bool,
}

fn account_props(account: &Account) -> Props {
    let mut props = Props::new();
    props.set("service", [account.service.as_str()]);
    props.set("username", [account.username.as_str()]);
    props.set("name", account.name.iter().cloned());
    props.set("sourceUrl", account.url.iter().cloned());
    props
}

fn link_props(account: &str, media: &str) -> Props {
    let mut props = Props::new();
    props.set("subject", [account]);
    props.set("object", [media]);
    props.set("role", [ROLE]);
    props
}

/// Fills in which accounts are in the graph, and which of those are linked to the media.
pub async fn mark_in_graph(
    conn: &mut PgConnection,
    case_id: &str,
    media: &str,
    copies: &mut [MediaCopy],
) -> Result<(), FusionError> {
    let mut ids: HashMap<String, String> = HashMap::new();
    for copy in copies.iter() {
        if let Some(account) = &copy.account {
            let id = heimdall_ftm::entity_id(case_id, ACCOUNT, &account_props(account))?;
            ids.insert(copy.key.clone(), id);
        }
    }
    let known = existing(conn, case_id, ids.values().cloned().collect()).await?;
    ids.retain(|_, id| known.contains(id));
    let roots = roots_of(conn, ids.values().cloned()).await?;
    let mut links: HashMap<String, String> = HashMap::new();
    if let Some(media) = media_entity(conn, case_id, media).await? {
        for root in roots.values() {
            let link = heimdall_ftm::entity_id(case_id, LINK, &link_props(root, &media))?;
            links.insert(root.clone(), link);
        }
    }
    let linked = existing(conn, case_id, links.values().cloned().collect()).await?;
    for copy in copies.iter_mut() {
        let Some(root) = ids.get(&copy.key).and_then(|id| roots.get(id)) else { continue };
        if let Some(account) = &mut copy.account {
            account.linked = links.get(root).is_some_and(|l| linked.contains(l));
            account.entity_id = Some(root.clone());
        }
    }
    Ok(())
}

/// Which of these entities state something. One whose statements were all retracted is not there.
async fn existing(
    conn: &mut PgConnection,
    case_id: &str,
    ids: Vec<String>,
) -> Result<HashSet<String>, sqlx::Error> {
    Ok(sqlx::query_scalar!(
        "SELECT DISTINCT entity_id FROM graph.statement \
         WHERE case_id = $1 AND entity_id = ANY($2) AND retracted_at IS NULL \
           AND (ai_status IS NULL OR ai_status = 'accepted')",
        case_id,
        &ids,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .collect())
}

/// Writes the account that posted `copy` and its link to `media`, an original of the case.
pub async fn link(
    conn: &mut PgConnection,
    case_id: &str,
    found: &CaseCopies,
    media: &str,
    copy: &MediaCopy,
    account: &Account,
    kinds: &AdapterKinds,
) -> Result<Linked, FusionError> {
    lock_case(conn, case_id).await?;
    let source = |origin: &copies::Origin| Source {
        origin: Origin::Adapter,
        actor: "operator".to_owned(),
        adapter: Some(origin.adapter.clone()),
        run_id: Some(origin.run_id.clone()),
        evidence_sha256: origin.evidence_sha256.clone(),
        confidence: default_confidence(&kinds(&origin.adapter).unwrap_or_default()),
        ai_status: None,
        ai_meta: None,
    };
    // A name or an address the graph can't hold is left out; the account is still the account.
    let mut skip = |_: String| {};
    let options = WriteOptions { on_invalid: Some(&mut skip), ..WriteOptions::default() };
    let written =
        write_entity(conn, case_id, ACCOUNT, &account_props(account), &source(&account.origin), options)
            .await?
            .entity;

    let media_id = match media_entity(conn, case_id, media).await? {
        Some(id) => id,
        None => new_media_entity(conn, case_id, found, media).await?,
    };
    let mut props = link_props(&written.id, &media_id);
    props.set("sourceUrl", [copy.url.as_str()]);
    // The statement cites what gives the time, which can be another run than the one that names the
    // account.
    let posted = copy.posted();
    props.set("date", posted.map(|d| d.stated.clone()));
    let origin = posted.map_or(&account.origin, |d| &d.origin);
    let options = WriteOptions { on_invalid: Some(&mut skip), ..WriteOptions::default() };
    let link = write_entity(conn, case_id, LINK, &props, &source(origin), options).await?;
    Ok(Linked {
        account_id: written.id,
        caption: written.caption,
        media_id,
        link_id: link.entity.id,
        created: link.created,
    })
}

/// The entity that stands for the image or video, by `contentHash`.
async fn media_entity(
    conn: &mut PgConnection,
    case_id: &str,
    sha256: &str,
) -> Result<Option<String>, FusionError> {
    let found = sqlx::query_scalar!(
        "SELECT entity_id FROM graph.statement \
         WHERE case_id = $1 AND prop = 'contentHash' AND value = $2 AND retracted_at IS NULL \
           AND (ai_status IS NULL OR ai_status = 'accepted') ORDER BY id LIMIT 1",
        case_id,
        sha256,
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(match found {
        Some(id) => Some(root_of(conn, &id).await?),
        None => None,
    })
}

/// The entity of an image or video that has none yet, as confirming a location makes it
/// (`heimdall-geoint`).
async fn new_media_entity(
    conn: &mut PgConnection,
    case_id: &str,
    found: &CaseCopies,
    sha256: &str,
) -> Result<String, FusionError> {
    let mut props = Props::new();
    props.set("contentHash", [sha256]);
    if let Some((mime, name)) = found.file(sha256) {
        props.set("mimeType", [mime]);
        props.set("fileName", name.filter(|n| !n.is_empty()));
    }
    let schema = if found.is_video(sha256) { "Video" } else { "Image" };
    let source = Source { evidence_sha256: Some(sha256.to_owned()), ..Source::operator() };
    Ok(write_entity(conn, case_id, schema, &props, &source, WriteOptions::default()).await?.entity.id)
}
