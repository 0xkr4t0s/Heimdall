//! How a chain goes on, waits and ends (CORE-013, ADR-0039), on stand-in adapters.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::*;
use heimdall_adapter_sdk::{AdapterError, DynAdapter};
use heimdall_jobs::error::Result;
use heimdall_jobs::models::Job;
use heimdall_jobs::recipe::{Advanced, NoRecipes, RecipeHook};
use heimdall_jobs::runner::{ORPHAN_GRACE_S, recover_orphans};
use heimdall_jobs::service::cancel_job;
use heimdall_store::sqlx;
use serde_json::{Value, json};

const VIDEO: &[u8] = b"a video";

/// Tools for `new_video`: a video of three frames (saved out of order, one of them twice, as a
/// retried run leaves it) and two engines that write what they were asked to `log`.
fn video_tools(log: &Log) -> Vec<Arc<dyn DynAdapter>> {
    let engine = |name: &'static str| {
        let log = log.clone();
        stand_in(&manifest(name, "Image = \"image_sha256\""), move |input| {
            log.lock().unwrap().push(format!("{name} {}", input["image_sha256"].as_str().unwrap()));
            Does::default()
        })
    };
    vec![
        stand_in(INGEST, |_| Does {
            saves: vec![VIDEO.to_vec()],
            ..Does::find("MediaItem", json!({"media_sha256": hash(VIDEO), "kind": "video"}))
        }),
        stand_in(KEYFRAMES, |input| {
            assert_eq!(input["video_sha256"], hash(VIDEO));
            let frame =
                |n: u8, at: f64| ("Keyframe", json!({"sha256": hash(&picture(n)), "timestamp_s": at}));
            Does {
                saves: vec![picture(1), picture(2), picture(3)],
                finds: vec![frame(2, 4.0), frame(1, 0.0), frame(3, 65.24), frame(2, 4.0)],
                fails: None,
            }
        }),
        stand_in(METADATA, |_| Does::default()),
        engine("revimg_one"),
        engine("revimg_two"),
    ]
}

fn log() -> Log {
    Arc::new(Mutex::new(Vec::new()))
}

fn asked(log: &Log) -> Vec<String> {
    let mut asked = std::mem::take(&mut *log.lock().unwrap());
    asked.sort();
    asked
}

async fn waiting(log: &Log) -> Option<(Env, String)> {
    let env = env(video_tools(log), None).await?;
    let job = env.start("new_video", json!({"url": "https://example.com/v"})).await.unwrap();
    env.work().await;
    Some((env, job))
}

fn status_of(e: heimdall_jobs::JobError) -> (u16, String) {
    let problem = e.problem().unwrap();
    (problem.status, format!("{} {:?}", problem.detail, problem.errors))
}

async fn events(env: &Env, job: &str, kind: &'static str) -> Vec<Value> {
    sqlx::query_scalar("SELECT payload FROM jobs.run_event WHERE job_id = $1 AND type = $2 ORDER BY id")
        .bind(job)
        .bind(kind)
        .fetch_all(env.db.owner().pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn core013_new_video_waits_for_the_frames_and_goes_on_with_the_answer() {
    let log = log();
    let Some((env, job)) = waiting(&log).await else { return };
    let (status, state) = env.job(&job).await;
    assert_eq!((status.as_str(), &state["phase"]), ("running", &json!("waiting")));
    assert_eq!(statuses(&state), ["done", "done", "waiting", "pending", "pending"]);
    let frames: Vec<String> = (1..=3).map(|n| hash(&picture(n))).collect();
    let question = &state["question"];
    assert_eq!(
        question["options"],
        json!([
            {"value": frames[0], "label": "0:00.0"},
            {"value": frames[1], "label": "0:04.0"},
            {"value": frames[2], "label": "1:05.2"},
        ])
    );
    // Three runs are made, two engines search each frame: 48 frames fit in the job, 97 / 2.
    assert_eq!((question["min"].as_u64(), question["max"].as_u64()), (Some(1), Some(48)));
    let told = events(&env, &job, "waiting_for_input").await;
    assert_eq!(told.len(), 1);
    assert_eq!((&told[0]["step"], &told[0]["options"]), (&json!("frames"), &json!(3)));
    assert_eq!(asked(&log), Vec::<String>::new());

    // Two frames, one engine, and a geolocation of the first.
    let input = json!({"engines": ["revimg_two"], "geolocate": true});
    env.answer(&job, &[&frames[2], &frames[0], &frames[2]], input).await.unwrap();
    let (code, _) = status_of(env.answer(&job, &[&frames[1]], json!({})).await.unwrap_err());
    assert_eq!(code, 409);
    env.work().await;
    let mut expected = [format!("revimg_two {}", frames[2]), format!("revimg_two {}", frames[0])];
    expected.sort();
    assert_eq!(asked(&log), expected);

    let (status, state) = env.job(&job).await;
    assert_eq!(
        (status.as_str(), &state["phase"], &state["question"]),
        ("succeeded", &json!("done"), &Value::Null)
    );
    assert_eq!(statuses(&state), ["done"; 5]);
    assert_eq!(state["steps"][2]["chosen"], json!([frames[2], frames[0]]));
    let investigation = state["steps"][4]["investigation_id"].as_str().unwrap();
    let subject =
        env.column("SELECT subject_sha256 FROM geoint.investigation WHERE id = $1", investigation).await;
    assert_eq!(subject, [frames[2].clone()]);
    env.db.drop().await;
}

#[tokio::test]
async fn core013_an_answer_must_fit_the_question() {
    let log = log();
    let Some((env, job)) = waiting(&log).await else { return };
    let frame = hash(&picture(1));
    for (chosen, input, says) in [
        (vec![], json!({}), "choose between 1 and"),
        (vec!["f".repeat(64)], json!({}), "is not an image of this case"),
        // The video is evidence of the case, but no image.
        (vec![hash(VIDEO)], json!({}), "is not an image of this case"),
        (vec![frame.clone()], json!({"url": "https://example.com/other"}), "can't be changed"),
        (vec![frame.clone()], json!({"engines": ["capture_page"]}), "is not a reverse image search engine"),
    ] {
        let chosen: Vec<&str> = chosen.iter().map(String::as_str).collect();
        let (code, detail) = status_of(env.answer(&job, &chosen, input).await.unwrap_err());
        assert_eq!(code, 422);
        assert!(detail.contains(says), "{detail}");
    }
    // Refusals change nothing: it still waits, with its question.
    let (status, state) = env.job(&job).await;
    assert_eq!((status.as_str(), &state["phase"]), ("running", &json!("waiting")));
    assert_eq!(state["question"]["options"].as_array().unwrap().len(), 3);

    // A crop the operator made of a frame is an image of the case like any other.
    let crop = picture(9);
    let provenance = heimdall_evidence::service::Provenance::new("upload", "operator");
    let mut conn = env.deps.db.begin().await.unwrap();
    let saved = heimdall_evidence::service::capture_bytes(
        &mut conn,
        &env.deps.store,
        CASE,
        crop.clone(),
        &provenance,
    )
    .await;
    saved.unwrap();
    conn.commit().await.unwrap();
    env.answer(&job, &[&hash(&crop)], json!({})).await.unwrap();
    env.work().await;
    assert_eq!(asked(&log), ["revimg_one", "revimg_two"].map(|e| format!("{e} {}", hash(&crop))));
    env.db.drop().await;
}

#[tokio::test]
async fn core013_two_answers_at_once_start_the_search_once() {
    let log = log();
    let Some((env, job)) = waiting(&log).await else { return };
    let frames = [1, 2].map(|n| hash(&picture(n)));
    let (a, b) = ([frames[0].as_str()], [frames[1].as_str()]);
    let (first, second) = tokio::join!(env.answer(&job, &a, json!({})), env.answer(&job, &b, json!({})));
    assert_eq!([first.is_ok(), second.is_ok()].iter().filter(|ok| **ok).count(), 1);
    env.work().await;
    assert_eq!(asked(&log).len(), 2);
    env.db.drop().await;
}

#[tokio::test]
async fn core013_new_video_runs_through_when_nobody_is_there_to_ask() {
    let log = log();
    let Some(env) = env(video_tools(&log), None).await else { return };
    let input = json!({"url": "https://example.com/v", "frames": "auto", "auto_frames": 1});
    let job = env.start("new_video", input).await.unwrap();
    env.work().await;
    let (status, state) = env.job(&job).await;
    assert_eq!(status, "succeeded");
    assert_eq!(statuses(&state), ["done", "done", "done", "done", "skipped"]);
    // The middle frame of three.
    assert_eq!(asked(&log), ["revimg_one", "revimg_two"].map(|e| format!("{e} {}", hash(&picture(2)))));
    assert_eq!(events(&env, &job, "waiting_for_input").await, Vec::<Value>::new());
    env.db.drop().await;
}

#[tokio::test]
async fn core013_an_image_is_its_own_frame() {
    let log = log();
    let mut tools = video_tools(&log);
    tools[0] = stand_in(INGEST, |_| Does {
        saves: vec![picture(7)],
        ..Does::find("MediaItem", json!({"media_sha256": hash(&picture(7)), "kind": "image"}))
    });
    let Some(env) = env(tools, None).await else { return };
    let job = env.start("new_video", json!({"url": "https://example.com/p.jpg"})).await.unwrap();
    env.work().await;
    let (_, state) = env.job(&job).await;
    assert_eq!(state["steps"][2]["chosen"], json!([hash(&picture(7))]));
    assert_eq!(asked(&log).len(), 2);
    assert!(env.runs(&job).await.iter().all(|(adapter, ..)| adapter != "media_keyframes"));
    env.db.drop().await;
}

fn accounts(avatars: &'static [&'static str]) -> Arc<dyn DynAdapter> {
    stand_in(USERNAME, move |input| Does {
        finds: avatars
            .iter()
            .map(|url| Some(*url))
            .chain([None])
            .map(|url| {
                let hit = json!({
                    "entity_id": "account-1", "platform": "GitHub", "username": input["username"],
                    "avatar_url": url,
                });
                ("AccountHit", hit)
            })
            .collect(),
        ..Does::default()
    })
}

#[tokio::test]
async fn core013_username_sweep_saves_each_profile_picture_once() {
    let tools = vec![
        accounts(&[
            "https://a.example/1.png",
            "https://a.example/1.png",
            "not an address",
            "https://b.example/2.png",
        ]),
        stand_in(AVATARS, |_| Does::default()),
    ];
    let Some(env) = env(tools, None).await else { return };
    let job = env.start("username_sweep", json!({"username": "ada", "depth": 2})).await.unwrap();
    env.work().await;
    let runs = env.runs(&job).await;
    assert_eq!(runs[0].1, json!({"username": "ada", "depth": 2}));
    let of = |url: &str| json!({"account": "account-1", "platform": "GitHub", "username": "ada", "url": url});
    assert_eq!(runs[1].0, "inv_avatar");
    assert_eq!(
        runs[1].1,
        json!({"accounts": [of("https://a.example/1.png"), of("https://b.example/2.png")]})
    );
    // The recipe's step is the only one that asks for them (INV-003).
    assert_eq!(runs.len(), 2);
    assert_eq!(env.job(&job).await.0, "succeeded");

    let job = env.start("username_sweep", json!({"username": "ada", "avatars": false})).await.unwrap();
    env.work().await;
    let (status, state) = env.job(&job).await;
    assert_eq!((status.as_str(), statuses(&state)), ("succeeded", vec!["done", "skipped"]));
    assert_eq!(env.runs(&job).await.len(), 1);
    env.db.drop().await;
}

#[tokio::test]
async fn core013_a_tool_that_is_off_noisy_or_missing_is_left_out_and_named() {
    let domain = |name: &str| manifest(name, "HdDomain = \"domain\"");
    let tools = vec![
        stand_in(&domain("ti_dns"), |_| Does::default()),
        stand_in(&domain("ti_rdap"), |_| Does::default()),
        noisy_stand_in(&domain("ti_pdns_loud")),
        // No field for a domain in its manifest.
        stand_in(&manifest("ti_pdns_odd", ""), |_| Does::default()),
    ];
    let Some(env) = env(tools, None).await else { return };
    env.sql(r#"INSERT INTO core.setting (key, value) VALUES ('adapter:ti_rdap', '{"enabled": false}')"#)
        .await;
    let job = env.start("domain_pivot", json!({"domain": "example.com"})).await.unwrap();
    let (_, state) = env.job(&job).await;
    assert_eq!(
        state["steps"][0]["notes"],
        json!([
            "The ti_rdap is off (turned off)",
            "The ti_pdns_loud was left out: noisy actions are off for this case",
            "The ti_pdns_odd doesn't say how it takes this",
        ])
    );
    let runs = env.runs(&job).await;
    assert_eq!(runs.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["ti_dns"]);
    env.db.drop().await;
}

#[tokio::test]
async fn core013_a_recipe_that_can_do_nothing_does_not_start() {
    let Some(env) = env(vec![accounts(&[])], None).await else { return };
    env.sql(r#"INSERT INTO core.setting (key, value) VALUES ('adapter:inv_username', '{"enabled": false}')"#)
        .await;
    let start = async |recipe, input| status_of(env.start(recipe, input).await.unwrap_err());
    let (code, detail) = start("username_sweep", json!({"username": "ada"})).await;
    assert_eq!(code, 409);
    assert!(detail.contains("is off (turned off)"), "{detail}");
    let (code, detail) = start("domain_pivot", json!({"domain": "example.com"})).await;
    assert_eq!(code, 409);
    assert!(detail.contains("ti_dns is not installed"), "{detail}");
    env.sql("DELETE FROM core.setting").await;
    assert_eq!(start("no_such", json!({})).await.0, 404);
    assert_eq!(start("username_sweep", json!({})).await.0, 422);
    assert_eq!(start("username_sweep", json!({"username": "ada", "depth": 4})).await.0, 422);
    // The tool's own refusal, for a value the recipe can't judge.
    assert_eq!(start("username_sweep", json!({"username": "refused"})).await.0, 422);
    env.sql(r#"UPDATE core."case" SET status = 'archived'"#).await;
    assert_eq!(start("username_sweep", json!({"username": "ada"})).await.0, 409);
    assert_eq!(env.column("SELECT id FROM jobs.job WHERE case_id = $1", CASE).await, Vec::<String>::new());
    env.db.drop().await;
}

#[tokio::test]
async fn core013_a_failed_step_does_not_stop_what_can_still_go_on() {
    let down = || Does::fail(AdapterError::source_unavailable("down"));
    let domain = |name: &str| manifest(name, "HdDomain = \"domain\"");
    let tools = vec![
        // crt.sh lists a subdomain; the resolver is down for good.
        stand_in(&domain("ti_crtsh"), |_| Does::find("CtSubdomain", json!({"name": "www.example.com"}))),
        stand_in(&domain("ti_dns"), move |_| down()),
    ];
    let Some(env) = env(tools, None).await else { return };
    let job = env.start("domain_pivot", json!({"domain": "example.com"})).await.unwrap();
    env.work().await;
    let (status, state) = env.job(&job).await;
    assert_eq!((status.as_str(), &state["phase"]), ("partial", &json!("done")));
    assert_eq!(statuses(&state), ["done", "failed", "skipped"]);
    env.db.drop().await;

    // Nothing saved: every later step has nothing to do, and the job has failed.
    let log = log();
    let mut tools = video_tools(&log);
    tools[0] = stand_in(INGEST, |_| Does::fail(AdapterError::parse_error("no media there")));
    let Some(env) = common::env(tools, None).await else { return };
    let job = env.start("new_video", json!({"url": "https://example.com/v"})).await.unwrap();
    env.work().await;
    let (status, state) = env.job(&job).await;
    assert_eq!((status.as_str(), &state["phase"]), ("failed", &json!("done")));
    assert_eq!(statuses(&state), ["failed", "skipped", "skipped", "skipped", "skipped"]);
    env.db.drop().await;
}

#[tokio::test]
async fn core013_a_cancel_ends_the_chain_while_it_waits_and_while_it_runs() {
    let log = log();
    let Some((env, job)) = waiting(&log).await else { return };
    cancel_job(&env.deps.db, &env.deps.redis, &job).await.unwrap();
    let (status, state) = env.job(&job).await;
    assert_eq!((status.as_str(), &state["phase"]), ("cancelled", &json!("cancelled")));
    assert_eq!(statuses(&state), ["done", "done", "cancelled", "cancelled", "cancelled"]);
    let frame = hash(&picture(1));
    assert_eq!(status_of(env.answer(&job, &[&frame], json!({})).await.unwrap_err()).0, 409);

    // With the first run still queued.
    let job = env.start("new_video", json!({"url": "https://example.com/v"})).await.unwrap();
    cancel_job(&env.deps.db, &env.deps.redis, &job).await.unwrap();
    env.work().await;
    let (status, state) = env.job(&job).await;
    assert_eq!((status.as_str(), &state["phase"]), ("cancelled", &json!("cancelled")));
    assert_eq!(env.runs(&job).await.len(), 1);
    assert_eq!(asked(&log), Vec::<String>::new());
    env.db.drop().await;
}

#[tokio::test]
async fn core013_an_archived_case_ends_the_chain() {
    let log = log();
    let Some(env) = env(video_tools(&log), None).await else { return };
    let job = env.start("new_video", json!({"url": "https://example.com/v"})).await.unwrap();
    env.sql(r#"UPDATE core."case" SET status = 'archived'"#).await;
    env.work().await;
    let (status, state) = env.job(&job).await;
    assert_eq!((status.as_str(), &state["phase"]), ("succeeded", &json!("done")));
    assert_eq!(statuses(&state), ["done", "skipped", "skipped", "skipped", "skipped"]);
    assert_eq!(state["steps"][1]["notes"].as_array().unwrap().len(), 1);
    env.db.drop().await;
}

#[tokio::test]
async fn core013_a_fault_in_the_recipe_ends_the_chain_and_keeps_what_was_found() {
    let log = log();
    let Some(mut env) = env(video_tools(&log), None).await else { return };
    env.deps.recipes = Arc::new(NoRecipes);
    let job = env.start("new_video", json!({"url": "https://example.com/v"})).await.unwrap();
    env.work().await;
    let (status, state) = env.job(&job).await;
    assert_eq!((status.as_str(), &state["phase"]), ("partial", &json!("failed")));
    // The run that had just ended is untouched, with its result.
    assert_eq!(env.runs(&job).await[0].2, "succeeded");
    let found =
        "SELECT r.kind FROM jobs.run_result r JOIN jobs.adapter_run a ON a.id = r.run_id WHERE a.job_id = $1";
    assert_eq!(env.column(found, &job).await, ["MediaItem"]);
    env.db.drop().await;
}

/// Works out the next step, then the worker dies before its transaction commits.
struct Dies(Arc<dyn RecipeHook>);

#[async_trait]
impl RecipeHook for Dies {
    async fn next(&self, conn: &mut sqlx::PgConnection, job: &mut Job) -> Result<Advanced> {
        self.0.next(conn, job).await?;
        panic!("the worker died");
    }
}

#[tokio::test]
async fn core013_a_worker_that_dies_between_two_steps_leaves_nothing_half_done() {
    let log = log();
    let Some(env) = env(video_tools(&log), None).await else { return };
    let job = env.start("new_video", json!({"url": "https://example.com/v"})).await.unwrap();
    let run = env.column("SELECT id FROM jobs.adapter_run WHERE job_id = $1", &job).await.remove(0);
    let mut dying = env.deps.clone();
    dying.recipes = Arc::new(Dies(env.recipes.clone()));
    let died = tokio::spawn(async move { heimdall_jobs::runner::execute_run(&dying, &run).await }).await;
    assert!(died.unwrap_err().is_panic());

    // Neither the run's end nor the next step's runs are there.
    let runs = env.runs(&job).await;
    assert_eq!((runs.len(), runs[0].2.as_str()), (1, "running"));
    assert_eq!(statuses(&env.job(&job).await.1)[..2], ["running", "pending"]);

    // The next worker takes the run up again (CORE-004), and the chain goes on to its question.
    env.sql("UPDATE jobs.adapter_run SET started_at = now() - interval '1 day'").await;
    let queues = ["default", "media"].map(str::to_owned);
    assert_eq!(recover_orphans(&env.deps, &queues, ORPHAN_GRACE_S).await.unwrap(), 1);
    env.work().await;
    let (_, state) = env.job(&job).await;
    assert_eq!(statuses(&state), ["done", "done", "waiting", "pending", "pending"]);
    // The first attempt's result is there twice; the recipe takes the video once.
    assert_eq!(env.runs(&job).await.len(), 3);
    env.db.drop().await;
}

#[tokio::test]
async fn core013_runs_that_end_together_start_the_next_step_once() {
    let domain = |name: &str| manifest(name, "HdDomain = \"domain\"");
    let tools = vec![
        stand_in(&domain("ti_crtsh"), |_| Does::find("CtSubdomain", json!({"name": "www.example.com"}))),
        stand_in(&domain("ti_dns"), |_| Does::default()),
        stand_in(&domain("ti_rdap"), |_| Does::default()),
    ];
    let Some(env) = env(tools, None).await else { return };
    let mut jobs = Vec::new();
    for _ in 0..6 {
        jobs.push(env.start("domain_pivot", json!({"domain": "example.com"})).await.unwrap());
    }
    tokio::join!(env.work(), env.work(), env.work(), env.work());
    for job in jobs {
        let (status, state) = env.job(&job).await;
        assert_eq!((status.as_str(), &state["phase"]), ("succeeded", &json!("done")));
        assert_eq!(env.runs(&job).await.len(), 4);
    }
    env.db.drop().await;
}

/// A job that is no recipe, and one stored before the column was there, end as they always did.
#[tokio::test]
async fn core013_other_jobs_are_left_alone() {
    let Some(env) = env(vec![accounts(&[])], None).await else { return };
    let request = heimdall_jobs::service::JobRequest {
        case_id: CASE.to_owned(),
        recipe: Some("username_sweep".to_owned()),
        adapters: vec!["inv_username".to_owned()],
        input: json!({"username": "ada"}).as_object().unwrap().clone(),
        ..Default::default()
    };
    let d = &env.deps;
    let job = heimdall_jobs::service::create_job(&d.db, &d.redis, d.enqueuer.as_ref(), &d.registry, &request)
        .await
        .unwrap();
    env.work().await;
    assert_eq!(env.runs(&job.id).await.len(), 1);
    let status = env.column("SELECT status FROM jobs.job WHERE id = $1", &job.id).await;
    assert_eq!(status, ["succeeded"]);
    env.db.drop().await;
}
