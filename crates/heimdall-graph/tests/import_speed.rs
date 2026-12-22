//! How long imports and their undoing take (NFR of card Q1a). Not a test of CI: run it on a machine that
//! does nothing else, with
//! `cargo test --release -p heimdall-graph --test import_speed -- --ignored --nocapture`.
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use std::fmt::Write as _;
use std::time::Instant;

mod support;

use heimdall_ftm::model;
use heimdall_graph::imports::{self, Batch, Load, Place};
use support::Api;

/// Unlike each other as real names are, and the same every time.
fn word(n: u64) -> String {
    let mut n = n.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 20;
    let mut out = String::new();
    for _ in 0..4 {
        out.push(char::from(b"bcdfgklmnprstvz"[usize::try_from(n % 15).unwrap()]));
        out.push(char::from(b"aeiou"[usize::try_from(n / 15 % 5).unwrap()]));
        n /= 75;
    }
    out
}

struct Shape {
    name: &'static str,
    batch: Batch,
    /// What the case holds already.
    before: Option<Batch>,
}

fn add(batch: &mut Batch, id: String, schema: &str, line: u32, props: &[(&str, String)]) {
    let place = Place { sheet: Some("Sheet1".into()), line };
    let props = props.iter().map(|(p, v)| ((*p).to_owned(), vec![v.clone()])).collect();
    batch.add(id, model().get(schema).unwrap(), &place, props).unwrap();
}

/// People only: a name, a birth date, a country, an address and a mail address each.
fn people(rows: u32, from: u32) -> Batch {
    let mut batch = Batch::new();
    for row in from..from + rows {
        let n = u64::from(row);
        batch.count_line();
        let props = [
            ("name", format!("{} {}", word(n), word(n / 7 + 1_000_000))),
            ("birthDate", format!("19{:02}-0{}-1{}", n % 90 + 10, n % 9 + 1, n % 10)),
            ("country", "gb".to_owned()),
            ("address", format!("{} {} Street, London", n % 300, word(n / 3))),
            ("email", format!("{}{row}@example.com", word(n))),
        ];
        add(&mut batch, format!("p{row}"), "Person", row, &props);
    }
    batch
}

/// A table of company officers: each row a person, their post, and a company on about four rows.
fn officers(rows: u32) -> Batch {
    let mut batch = people(rows, 1);
    for row in 1..=rows {
        let company = row / 4;
        add(
            &mut batch,
            format!("c{company}"),
            "Company",
            row,
            &[
                ("name", format!("{} {} Ltd", word(u64::from(company) + 5_000_000), company)),
                ("jurisdiction", "gb".to_owned()),
                ("registrationNumber", format!("{company:08}")),
            ],
        );
        let post = [
            ("director", format!("p{row}")),
            ("organization", format!("c{company}")),
            ("role", "Director".to_owned()),
            ("startDate", format!("20{:02}-01-01", row % 20 + 1)),
        ];
        add(&mut batch, format!("d{row}"), "Directorship", row, &post);
    }
    batch
}

/// People of whom one in five is there twice, one in ten shares a phone number with another, and as many
/// merge by mail address.
fn repeating(rows: u32) -> Batch {
    let mut batch = Batch::new();
    for row in 1..=rows {
        let n = u64::from(if row % 5 == 0 { row - 1 } else { row });
        batch.count_line();
        let mut props = vec![
            ("name", format!("{} {}", word(n), word(n / 7 + 1_000_000))),
            ("birthDate", format!("19{:02}-0{}-1{}", n % 90 + 10, n % 9 + 1, n % 10)),
            ("country", "gb".to_owned()),
            ("phone", format!("+4420794{:05}", row / 2)),
        ];
        if row % 5 == 0 || row % 5 == 4 {
            props.push(("email", format!("{}{n}@example.com", word(n))));
        }
        add(&mut batch, format!("r{row}"), "Person", row, &props);
    }
    batch
}

/// How long the screens then wait.
async fn look(api: &Api, case: &str, out: &mut String) {
    for uri in ["graph", "graph/facets", "entities"] {
        let started = Instant::now();
        assert_eq!(api.send("GET", &format!("/api/cases/{case}/{uri}"), None).await.0, 200);
        writeln!(out, "  then {uri} in {:.2} s", started.elapsed().as_secs_f64()).unwrap();
    }
}

#[tokio::test]
#[ignore = "a measurement, takes minutes"]
async fn graph010_speed() {
    let Some(api) = Api::new().await else { return };
    let only = std::env::var("SHAPE").ok();
    let shapes = [
        Shape { name: "5,000 people", batch: people(5_000, 1), before: None },
        Shape { name: "50,000 people", batch: people(50_000, 1), before: None },
        Shape { name: "50,000 rows of company officers", batch: officers(50_000), before: None },
        Shape { name: "50,000 people, many alike", batch: repeating(50_000), before: None },
        Shape {
            name: "5,000 more after 50,000",
            batch: people(5_000, 48_001),
            before: Some(people(50_000, 1)),
        },
    ];
    let mut out = String::new();
    for Shape { name, batch, before } in shapes {
        if only.as_ref().is_some_and(|only| !name.contains(only.as_str())) {
            continue;
        }
        let case = api.case().await;
        if let Some(before) = before {
            let sha256 = api.evidence(&case, "before").await;
            let mut tx = api.runtime.begin().await.unwrap();
            let what = Load { kind: "sheet", evidence_sha256: &sha256, source: None };
            imports::load(&mut tx, &case, before, what).await.unwrap();
            tx.commit().await.unwrap();
        }
        let sha256 = api.evidence(&case, name).await;
        let started = Instant::now();
        let mut tx = api.runtime.begin().await.unwrap();
        let what = Load { kind: "sheet", evidence_sha256: &sha256, source: None };
        let import = imports::load(&mut tx, &case, batch, what).await.unwrap();
        tx.commit().await.unwrap();
        let loaded = started.elapsed();
        let report = &import.report;
        writeln!(
            out,
            "{name}: loaded in {:.1} s ({} entities, {} values, {} merged, {} suggested, {} more)",
            loaded.as_secs_f64(),
            report.created,
            report.statements,
            report.merged,
            report.suggested,
            report.suggestions_left_out,
        )
        .unwrap();
        look(&api, &case, &mut out).await;
        let started = Instant::now();
        let mut tx = api.runtime.begin().await.unwrap();
        let import = imports::undo(&mut tx, &import.id, "operator").await.unwrap();
        tx.commit().await.unwrap();
        writeln!(out, "  undone in {:.1} s ({:?})", started.elapsed().as_secs_f64(), import.undone.unwrap())
            .unwrap();
        look(&api, &case, &mut out).await;
        println!("{out}");
        out.clear();
    }
    api.drop().await;
}
