#![allow(clippy::unwrap_used)]
//! The spend ledger on a real database (AI-011), from the Python `test_ai_spend.py`: what is
//! recorded, the caps, repricing, releases, and parallel reservations under one lock. The parts
//! that go through the job runner's `ctx.llm` belong to the jobs crate (R18).

use heimdall_ai::ledger::{self, Call, LedgerError};
use heimdall_ai::limits::SpendLimits;
use heimdall_ai::prompts::RenderedPrompt;
use heimdall_ai::types::Usage;
use heimdall_core::config::{AiSettings, ModelPrice, Settings};
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};

/// About 100 tokens.
fn prompt() -> RenderedPrompt {
    RenderedPrompt::new("case_summary.v1", "s".repeat(30), "u".repeat(270))
}

fn call(case_id: &str, hosted: bool, model: &str) -> Call {
    Call {
        case_id: Some(case_id.to_owned()),
        job_id: None,
        run_id: None,
        question_id: None,
        adapter: "ai_summary".to_owned(),
        provider: if hosted { "anthropic" } else { "ollama" }.to_owned(),
        model: model.to_owned(),
        hosted,
    }
}

async fn make_case(db: &Database) -> String {
    let id = heimdall_core::new_id();
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Spend')"#)
        .bind(&id)
        .execute(db.pool())
        .await
        .unwrap();
    id
}

async fn reserve(db: &Database, ai: &AiSettings, c: &Call, p: &RenderedPrompt) -> Result<i64, LedgerError> {
    let mut tx = db.begin().await.unwrap();
    let id = ledger::reserve(&mut tx, ai, c, p).await?;
    tx.commit().await.unwrap();
    Ok(id)
}

async fn settle(db: &Database, ai: &AiSettings, id: i64, model: Option<&str>, usage: Option<Usage>) {
    let mut tx = db.begin().await.unwrap();
    ledger::settle(&mut tx, ai, id, model, usage.as_ref()).await.unwrap();
    tx.commit().await.unwrap();
}

#[derive(Debug, PartialEq)]
struct Row {
    id: i64,
    model: String,
    input_tokens: i64,
    output_tokens: i64,
    cost_micros: Option<i64>,
    pending: bool,
}

async fn rows(db: &Database) -> Vec<Row> {
    let found: Vec<(i64, String, i64, i64, Option<i64>, bool)> = sqlx::query_as(
        "SELECT id, model, input_tokens, output_tokens, cost_micros, pending FROM core.ai_usage ORDER BY id",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    found
        .into_iter()
        .map(|(id, model, input_tokens, output_tokens, cost_micros, pending)| Row {
            id,
            model,
            input_tokens,
            output_tokens,
            cost_micros,
            pending,
        })
        .collect()
}

fn usage(input: i64, output: i64) -> Option<Usage> {
    Some(Usage { input_tokens: Some(input), output_tokens: Some(output), cost_micros: None })
}

#[tokio::test]
async fn ai011_ledger_rules() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let case_id = make_case(&db).await;
    let mut ai = Settings::default().ai;
    ai.cap_case_tokens = Some(1000);
    ai.prices.insert("claude-test".to_owned(), ModelPrice { input: 10.0, output: 50.0 });

    // A local model is recorded and never refused, and costs nothing.
    for _ in 0..3 {
        let id = reserve(
            &db,
            &ai,
            &call(&case_id, false, "llama"),
            &RenderedPrompt::new("p.v1", "", "u".repeat(3000)),
        )
        .await
        .unwrap();
        settle(&db, &ai, id, None, usage(900, 100)).await;
    }
    let mut conn = db.acquire().await.unwrap();
    let t = ledger::totals(&mut conn, Some(&case_id), None, None).await.unwrap();
    drop(conn);
    assert_eq!((t.local_tokens, t.hosted_tokens, t.cost_micros, t.unpriced_calls), (3000, 0, 0, 0));

    // A fallback model that answered is priced by its own id, else as the model that was asked.
    let id = reserve(&db, &ai, &call(&case_id, true, "claude-test"), &prompt()).await.unwrap();
    settle(&db, &ai, id, Some("claude-other"), usage(100, 10)).await;
    let last = rows(&db).await.pop().unwrap();
    assert_eq!((last.model.as_str(), last.cost_micros, last.pending), ("claude-other", Some(1500), false));

    // A call that never reached the model is taken back out; a settled row can't be released.
    let id = reserve(&db, &ai, &call(&case_id, true, "claude-test"), &prompt()).await.unwrap();
    let mut tx = db.begin().await.unwrap();
    ledger::release(&mut tx, id).await.unwrap();
    ledger::release(&mut tx, last.id).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(rows(&db).await.last().unwrap().id, last.id);

    // Parallel runs can't each slip under the cap: 110 used, 100 a call, cap 1,000 → 8 more fit.
    let tasks: Vec<_> = (0..12)
        .map(|_| {
            let (db, ai, c) = (db.clone(), ai.clone(), call(&case_id, true, "claude-test"));
            tokio::spawn(async move { reserve(&db, &ai, &c, &prompt()).await })
        })
        .collect();
    let mut refused = 0;
    let mut reserved = 0;
    for task in tasks {
        match task.await.unwrap() {
            Ok(_) => reserved += 1,
            Err(LedgerError::SpendCapReached(_)) => refused += 1,
            Err(e) => panic!("{e}"),
        }
    }
    assert_eq!((reserved, refused), (8, 4));
    test_db.drop().await;
}

#[tokio::test]
async fn ai011_caps_hold_across_a_restart() {
    // Nothing is kept in memory: what was reserved before (even a call still pending when its worker
    // died) counts for the next reservation.
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let case_id = make_case(&db).await;
    let mut ai = Settings::default().ai;
    ai.cap_case_tokens = Some(2500);
    let c = call(&case_id, true, "claude-test");
    let id = reserve(&db, &ai, &c, &prompt()).await.unwrap();
    settle(&db, &ai, id, None, usage(1000, 200)).await;
    reserve(&db, &ai, &c, &RenderedPrompt::new("p.v1", "", "u".repeat(3000))).await.unwrap();
    let used: Vec<(bool, i64)> =
        rows(&db).await.iter().map(|r| (r.pending, r.input_tokens + r.output_tokens)).collect();
    assert_eq!(used, [(false, 1200), (true, 1000)]);
    // 2,200 used; a prompt is about 100 tokens, so three more fit and no fourth.
    for _ in 0..3 {
        let id = reserve(&db, &ai, &c, &prompt()).await.unwrap();
        settle(&db, &ai, id, None, usage(90, 10)).await;
    }
    match reserve(&db, &ai, &c, &prompt()).await {
        Err(LedgerError::SpendCapReached(why)) => assert!(why.contains("2,500 of 2,500"), "{why}"),
        other => panic!("{other:?}"),
    }
    test_db.drop().await;
}

#[tokio::test]
async fn ai011_dollar_caps_count_every_case_and_need_a_price() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let (first, second) = (make_case(&db).await, make_case(&db).await);
    let mut ai = Settings::default().ai;
    ai.cap_day_usd = Some(0.01);
    ai.prices.insert("claude-test".to_owned(), ModelPrice { input: 10.0, output: 50.0 });
    // 100 tokens at $10 a million: $0.001 a call before output.
    let id = reserve(&db, &ai, &call(&first, true, "claude-test"), &prompt()).await.unwrap();
    settle(&db, &ai, id, None, usage(100, 161)).await; // $0.00905, and the next call needs $0.001
    match reserve(&db, &ai, &call(&second, true, "claude-test"), &prompt()).await {
        Err(LedgerError::SpendCapReached(why)) => {
            assert_eq!(
                why,
                "the AI spend cap for today (UTC) is reached: $0.01 of $0.01 used; raise the cap in Settings"
            );
        }
        other => panic!("{other:?}"),
    }
    // A model with no price is refused while a dollar cap is set; a local one never.
    match reserve(&db, &ai, &call(&second, true, "claude-unpriced"), &prompt()).await {
        Err(LedgerError::SpendCapReached(why)) => {
            assert!(why.contains("no price for claude-unpriced"), "{why}")
        }
        other => panic!("{other:?}"),
    }
    reserve(&db, &ai, &call(&second, false, "llama"), &prompt()).await.unwrap();
    test_db.drop().await;
}

#[tokio::test]
async fn ai011_limits_saved_in_settings_win_whole() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let mut ai = Settings::default().ai;
    ai.cap_case_tokens = Some(5);
    let mut conn = db.acquire().await.unwrap();
    let (limits, source) = ledger::load_limits(&mut conn, &ai).await.unwrap();
    assert_eq!((limits.case_tokens, source), (Some(5), ledger::LimitsSource::Environment));
    let saved = SpendLimits { day_tokens: Some(7), ..SpendLimits::default() };
    ledger::save_limits(&mut conn, &saved).await.unwrap();
    let (limits, source) = ledger::load_limits(&mut conn, &ai).await.unwrap();
    assert_eq!((limits, source), (saved, ledger::LimitsSource::Settings));
    assert!(ledger::clear_limits(&mut conn).await.unwrap());
    assert!(!ledger::clear_limits(&mut conn).await.unwrap());
    // A stored value that doesn't validate fails as Python's ValidationError did.
    sqlx::query("INSERT INTO core.setting (key, value) VALUES ('ai.spend', '{\"case_tokens\": -1}')")
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(matches!(ledger::load_limits(&mut conn, &ai).await, Err(LedgerError::BadStoredLimits)));
    drop(conn);
    test_db.drop().await;
}

/// A job with a limit of its own (CORE-016): only its own hosted calls count, and one without a price is
/// refused.
#[tokio::test]
async fn core016_a_job_spends_no_more_than_its_own_limit() {
    let Some(test) = TestDatabase::migrated().await else { return };
    let db = test.runtime();
    let case = make_case(&db).await;
    for (id, max) in [("LIMITED", Some(1000_i64)), ("FREE", None), ("NOTHING", Some(0))] {
        sqlx::query("INSERT INTO jobs.job (id, case_id, input, max_cost_micros) VALUES ($1, $2, '{}', $3)")
            .bind(id)
            .bind(&case)
            .bind(max)
            .execute(db.pool())
            .await
            .unwrap();
    }
    let mut ai = AiSettings::default();
    ai.prices.insert("m".to_owned(), ModelPrice { input: 6.0, output: 6.0 });
    let of = |job: &str, hosted: bool, model: &str| Call {
        job_id: Some(job.to_owned()),
        ..call(&case, hosted, model)
    };
    // About 100 tokens each: 600 millionths, and settled at 300.
    let first = reserve(&db, &ai, &of("LIMITED", true, "m"), &prompt()).await.unwrap();
    let usage = Usage { input_tokens: Some(40), output_tokens: Some(10), cost_micros: None };
    settle(&db, &ai, first, None, Some(usage)).await;
    reserve(&db, &ai, &of("LIMITED", true, "m"), &prompt()).await.unwrap();
    let why = |result: Result<i64, LedgerError>| match result {
        Err(LedgerError::SpendCapReached(why)) => why,
        other => panic!("{other:?}"),
    };
    let over = why(reserve(&db, &ai, &of("LIMITED", true, "m"), &prompt()).await);
    assert!(over.contains("what this job may spend on AI is used up"), "{over}");
    let unpriced = why(reserve(&db, &ai, &of("LIMITED", true, "other"), &prompt()).await);
    assert!(unpriced.contains("there is no price for other"), "{unpriced}");
    why(reserve(&db, &ai, &of("NOTHING", true, "m"), &prompt()).await);
    // A local model costs nothing, and another job isn't held back.
    reserve(&db, &ai, &of("NOTHING", false, "local"), &prompt()).await.unwrap();
    reserve(&db, &ai, &of("FREE", true, "m"), &prompt()).await.unwrap();
    test.drop().await;
}
