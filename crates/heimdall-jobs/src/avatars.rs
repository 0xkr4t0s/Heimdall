//! Accounts that share an avatar (INV-003): avatar runs for username searches, and the links between
//! the accounts whose avatars match.
//!
//! When a run finds accounts with an avatar, [`add_avatar_runs`] adds `inv_avatar` runs to the same
//! job, which capture the pictures. When one of those succeeds, [`link_accounts`] compares its
//! avatars with every avatar the case holds and writes an `HdSameAvatar` link per matching pair;
//! entity resolution then suggests merging the two (03 §5). The comparison is made here and not in
//! the adapter because it spans runs: under the case's graph lock, whichever of two runs ends last
//! sees the avatars of both.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use heimdall_adapter_sdk::{RegisteredAdapter, Registry};
use heimdall_ftm::Props;
use heimdall_fusion::hits::http_url;
use heimdall_graph::GraphError;
use heimdall_graph::service::{SAME_AVATAR, Source, WriteOptions, lock_case, roots_of, write_entity};
use heimdall_store::audit::{self, Entry};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;

use crate::adapter_state::adapter_state;
use crate::error::{JobError, Result};
use crate::events::{add_event, publish_all};
use crate::models::{self, AdapterRun, Job};
use crate::runner::Deps;

/// The adapter that captures avatars.
pub const ADAPTER: &str = "inv_avatar";
/// The results that name an account and its avatar (`inv_username`'s).
pub const ACCOUNT_KIND: &str = "AccountHit";
/// `inv_avatar`'s results.
pub const AVATAR_KIND: &str = "AccountAvatar";
/// `inv_avatar` takes at most this many accounts per run.
pub const MAX_ACCOUNTS: usize = 100;
/// The case's avatars compared with a run's, the newest ones.
const MAX_COMPARED: i64 = 5000;

/// What `inv_avatar` takes for the accounts in these [`ACCOUNT_KIND`] results that show an avatar, each picture
/// of an account once.
pub fn accounts_of<'a>(hits: impl IntoIterator<Item = &'a Value>) -> Vec<Value> {
    let mut accounts = Vec::new();
    let mut seen = HashSet::new();
    for hit in hits {
        let text = |name: &str| hit.get(name).and_then(Value::as_str).filter(|t| !t.trim().is_empty());
        let (Some(account), Some(platform), Some(username)) =
            (text("entity_id"), text("platform"), text("username"))
        else {
            continue;
        };
        // What a site gives as an avatar's address isn't always one.
        let Some(Ok(url)) = hit.get("avatar_url").map(|u| http_url(u, "avatar_url")) else { continue };
        if seen.insert((account, url.clone())) {
            accounts
                .push(json!({"account": account, "platform": platform, "username": username, "url": url}));
        }
    }
    accounts
}

/// Queues avatar runs for the accounts `run` found, in the caller's transaction. None when there is
/// nothing to fetch, the job is being cancelled, a recipe decides what the job runs (`username_sweep`
/// has a step for the avatars), or the adapter is off or not installed. An avatar
/// another run of this job was already asked for isn't fetched again.
pub async fn add_avatar_runs(
    conn: &mut PgConnection,
    registry: &Registry,
    job: &Job,
    run: &AdapterRun,
) -> Result<Vec<AdapterRun>> {
    if job.cancel_requested || job.recipe_state.is_some() || run.adapter == ADAPTER {
        return Ok(Vec::new());
    }
    let Some(reg) = registry.get(ADAPTER) else { return Ok(Vec::new()) };
    let found: Vec<Value> = sqlx::query_scalar!(
        "SELECT payload FROM jobs.run_result WHERE run_id = $1 AND kind = $2 ORDER BY id",
        run.id,
        ACCOUNT_KIND,
    )
    .fetch_all(&mut *conn)
    .await?;
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let asked: Vec<Value> = sqlx::query_scalar!(
        "SELECT input FROM jobs.adapter_run WHERE job_id = $1 AND adapter = $2",
        job.id,
        ADAPTER,
    )
    .fetch_all(&mut *conn)
    .await?;
    let key = |a: &Value| Some((a.get("account")?.as_str()?.to_owned(), a.get("url")?.as_str()?.to_owned()));
    let mut seen: HashSet<(String, String)> = asked
        .iter()
        .filter_map(|input| input.get("accounts")?.as_array())
        .flat_map(|accounts| accounts.iter().filter_map(key))
        .collect();
    let mut accounts = accounts_of(&found);
    accounts.retain(|a| key(a).is_some_and(|k| seen.insert(k)));
    if accounts.is_empty() {
        return Ok(Vec::new());
    }
    let state = adapter_state(&mut *conn, reg).await?;
    if !state.enabled {
        return Ok(Vec::new());
    }
    let meta = reg.adapter.meta();
    let mut added = Vec::new();
    for batch in accounts.chunks(MAX_ACCOUNTS) {
        let raw = json!({"accounts": batch});
        let validated = match reg.adapter.validate_input(&raw) {
            Ok(validated) => validated,
            // The search itself worked: it isn't failed over its avatars.
            Err(errors) => {
                let first = errors.first().map(ToString::to_string).unwrap_or_default();
                tracing::error!(module = "jobs.avatars", run_id = run.id, error = first, "avatars.refused");
                continue;
            }
        };
        let avatars = AdapterRun::queued(
            &job.id,
            ADAPTER,
            &meta.version,
            &reg.config_hash,
            reg.adapter.dump_input(&validated).unwrap_or(raw),
            meta.queue_name(),
            Some(state.egress_route.clone()),
        );
        models::insert_run(&mut *conn, &avatars).await?;
        let mut details = Map::new();
        details.insert("job_id".into(), json!(job.id));
        details.insert("adapter".into(), json!(ADAPTER));
        details.insert("after_run".into(), json!(run.id));
        details.insert("accounts".into(), json!(batch.len()));
        audit::append(
            &mut *conn,
            Entry::new("system", "job.add_run")
                .case(&job.case_id)
                .subject("run", &avatars.id)
                .details(details),
        )
        .await?;
        added.push(avatars);
    }
    Ok(added)
}

/// One account's avatar, as the case holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Avatar {
    run_id: String,
    account: String,
    /// The entity that shows the account: itself, or what it was merged into.
    root: String,
    platform: String,
    url: String,
    sha256: String,
    phash: u64,
}

/// Two accounts with matching avatars, in id order, with each one's picture.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Link {
    distance: u32,
    subject: String,
    object: String,
    subject_sha256: String,
    object_sha256: String,
}

/// The pairs `run_id`'s avatars make with each other and with the rest, at most `max_links`, and how
/// many there were.
///
/// An address that several accounts of one platform list is that platform's picture for "no avatar",
/// so it matches nobody. When there are more pairs than `max_links`, the closest ones that still
/// connect every account of a group come first.
fn matches(avatars: &[Avatar], run_id: &str, max_distance: u32, max_links: usize) -> (Vec<Link>, usize) {
    let mut users: BTreeMap<(String, &str), BTreeSet<&str>> = BTreeMap::new();
    for a in avatars {
        users.entry((a.platform.to_lowercase(), &a.url)).or_default().insert(&a.root);
    }
    let own: Vec<&Avatar> =
        avatars.iter().filter(|a| users[&(a.platform.to_lowercase(), a.url.as_str())].len() == 1).collect();
    let mut closest: BTreeMap<(&str, &str), Link> = BTreeMap::new();
    for new in own.iter().filter(|a| a.run_id == run_id) {
        for other in &own {
            let distance = (new.phash ^ other.phash).count_ones();
            if new.root == other.root || distance > max_distance {
                continue;
            }
            let (a, b) = if new.account < other.account { (new, other) } else { (other, new) };
            let link = Link {
                distance,
                subject: a.account.clone(),
                object: b.account.clone(),
                subject_sha256: a.sha256.clone(),
                object_sha256: b.sha256.clone(),
            };
            let best = closest.entry((&a.account, &b.account)).or_insert_with(|| link.clone());
            if link < *best {
                *best = link;
            }
        }
    }
    let mut links: Vec<Link> = closest.into_values().collect();
    links.sort();
    let total = links.len();
    if total > max_links {
        let mut group: BTreeMap<String, String> = BTreeMap::new();
        let (mut joining, mut rest) = (Vec::new(), Vec::new());
        for link in links {
            let of = |id: &str| group.get(id).cloned().unwrap_or_else(|| id.to_owned());
            let (a, b) = (of(&link.subject), of(&link.object));
            if a == b {
                rest.push(link);
                continue;
            }
            for g in group.values_mut().filter(|g| **g == b) {
                g.clone_from(&a);
            }
            group.insert(link.subject.clone(), a.clone());
            group.insert(link.object.clone(), a);
            joining.push(link);
        }
        joining.append(&mut rest);
        joining.truncate(max_links);
        links = joining;
    }
    (links, total)
}

fn graph(error: GraphError) -> JobError {
    JobError::Internal(format!("linking accounts by avatar: {error}"))
}

fn config_number(reg: &RegisteredAdapter, key: &str) -> Result<u32> {
    reg.config
        .get(key)
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| JobError::Internal(format!("inv_avatar: config {key} is not a whole number")))
}

/// Links the accounts whose avatars match one that `run` captured, and says how many pairs there
/// are. In a transaction of its own: the graph lock is taken before the audit chain's, as every
/// graph write does. Doing it again changes nothing, so a run taken up again after a crash is safe.
pub async fn link_accounts(
    deps: &Deps,
    run: &AdapterRun,
    job_id: &str,
    case_id: &str,
) -> Result<Option<String>> {
    let Some(reg) = deps.registry.get(ADAPTER) else { return Ok(None) };
    let max_distance = config_number(reg, "phash_max_distance")?;
    let max_links = config_number(reg, "max_links")? as usize;
    let mut tx = deps.db.begin().await?;
    lock_case(&mut tx, case_id).await.map_err(graph)?;
    let rows = sqlx::query!(
        r#"SELECT r.run_id, g.id AS account, r.payload ->> 'platform' AS "platform!",
                  r.payload ->> 'url' AS "url!", e.sha256, e.phash::text AS "phash!"
           FROM jobs.run_result r
           JOIN jobs.adapter_run a ON a.id = r.run_id
           JOIN jobs.job j ON j.id = a.job_id
           JOIN evidence.item e ON e.case_id = j.case_id AND e.sha256 = r.payload ->> 'sha256'
           JOIN graph.entity g ON g.case_id = j.case_id AND g.id = r.payload ->> 'account'
           WHERE j.case_id = $1 AND a.adapter = $2 AND r.kind = $3
             AND (r.payload -> 'compared') = 'true'::jsonb
             AND e.deleted_at IS NULL AND e.phash IS NOT NULL
           ORDER BY r.id DESC LIMIT $4"#,
        case_id,
        ADAPTER,
        AVATAR_KIND,
        MAX_COMPARED,
    )
    .fetch_all(&mut *tx)
    .await?;
    let roots = roots_of(&mut tx, rows.iter().map(|r| r.account.clone())).await.map_err(graph)?;
    let avatars: Vec<Avatar> = rows
        .into_iter()
        .filter_map(|r| {
            Some(Avatar {
                root: roots.get(&r.account)?.clone(),
                phash: u64::from_str_radix(&r.phash, 2).ok()?,
                run_id: r.run_id,
                account: r.account,
                platform: r.platform,
                url: r.url,
                sha256: r.sha256,
            })
        })
        .collect();
    let (links, total) = matches(&avatars, &run.id, max_distance, max_links);
    let kind = reg.adapter.meta().kind.as_str();
    let mut events = Vec::new();
    for link in &links {
        let same_file = link.subject_sha256 == link.object_sha256;
        let mut props = Props::new();
        props.set("subject", [link.subject.clone()]);
        props.set("object", [link.object.clone()]);
        props.set("phashDistance", [link.distance.to_string()]);
        // 03 §6: the same file, or two pictures that look alike.
        let confidence = if same_file { 1.0 } else { 0.8 };
        let mut pictures = vec![&link.subject_sha256];
        if !same_file {
            pictures.push(&link.object_sha256);
        }
        // Stated once per picture, so the link cites both.
        for sha256 in pictures {
            let source = Source::for_run(ADAPTER, kind, &run.id, Some(sha256), Some(confidence), None);
            let written =
                write_entity(&mut tx, case_id, SAME_AVATAR, &props, &source, WriteOptions::default())
                    .await
                    .map_err(graph)?;
            let event = add_event(
                &mut tx,
                job_id,
                Some(&run.id),
                "entity",
                json!({
                    "id": written.entity.id,
                    "schema": written.entity.schema,
                    "caption": written.entity.caption,
                    "created": written.created,
                    "statements": written.new_statements,
                }),
            )
            .await?;
            events.push((event, Some(ADAPTER.to_owned())));
        }
    }
    tx.commit().await?;
    // The links are made; a reader that misses these events sees them in Postgres.
    if let Err(e) = publish_all(&deps.redis, &events).await {
        tracing::warn!(module = "jobs.avatars", run_id = run.id, error = %e, "avatars.publish_failed");
    }
    Ok(match (links.len(), total) {
        (_, 0) => None,
        (linked, total) if linked < total => {
            Some(format!("{total} pairs of accounts share an avatar, the closest {linked} linked"))
        }
        (1, _) => Some("1 pair of accounts shares an avatar".to_owned()),
        (_, total) => Some(format!("{total} pairs of accounts share an avatar")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn avatar(run: &str, account: &str, platform: &str, phash: u64) -> Avatar {
        Avatar {
            run_id: run.to_owned(),
            account: account.to_owned(),
            root: account.to_owned(),
            platform: platform.to_owned(),
            url: format!("https://{platform}.example/{account}"),
            sha256: format!("sha-{account}"),
            phash,
        }
    }

    fn pairs(links: &[Link]) -> Vec<(&str, &str, u32)> {
        links.iter().map(|l| (l.subject.as_str(), l.object.as_str(), l.distance)).collect()
    }

    #[test]
    fn inv003_a_runs_avatars_match_each_other_and_earlier_ones() {
        let all = [
            avatar("new", "b", "GitHub", 0b1),
            avatar("new", "c", "VK", 0xFFFF),
            avatar("old", "a", "Reddit", 0b11),
            avatar("old", "d", "Steam", 0xFFFF_0000),
            avatar("old", "e", "Flickr", 0xFFFF_0001), // like d, but neither is this run's
        ];
        let (links, total) = matches(&all, "new", 6, 200);
        assert_eq!((pairs(&links), total), (vec![("a", "b", 1)], 1));
        assert!(matches(&all, "new", 0, 200).0.is_empty());
    }

    #[test]
    fn inv003_a_platforms_stand_in_picture_matches_nobody() {
        let mut all =
            vec![avatar("new", "a", "VK", 7), avatar("new", "b", "vk", 7), avatar("new", "c", "Steam", 7)];
        for a in &mut all[..2] {
            a.url = "https://vk.example/x.png".to_owned();
        }
        assert!(matches(&all, "new", 6, 200).0.is_empty());
        // One address on two platforms is one person's (a Gravatar).
        all[1].platform = "Trello".to_owned();
        assert_eq!(matches(&all, "new", 6, 200).1, 3);
    }

    #[test]
    fn inv003_accounts_already_merged_are_not_linked() {
        let mut all = vec![avatar("new", "a", "VK", 7), avatar("new", "b", "Steam", 7)];
        all[1].root = "a".to_owned();
        assert!(matches(&all, "new", 6, 200).0.is_empty());
    }

    #[test]
    fn inv003_past_the_limit_every_account_stays_connected() {
        let all: Vec<Avatar> =
            (0..10).map(|i| avatar("new", &format!("a{i}"), &format!("p{i}"), 7)).collect();
        let (links, total) = matches(&all, "new", 6, 9);
        assert_eq!((links.len(), total), (9, 45));
        let mut reached = BTreeSet::from(["a0".to_owned()]);
        for _ in 0..9 {
            for l in &links {
                if reached.contains(&l.subject) || reached.contains(&l.object) {
                    reached.extend([l.subject.clone(), l.object.clone()]);
                }
            }
        }
        assert_eq!(reached.len(), 10);
    }
}
