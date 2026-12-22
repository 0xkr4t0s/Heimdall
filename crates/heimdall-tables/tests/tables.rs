//! Spreadsheets read, mapped, previewed and loaded (GRAPH-009).
#![allow(clippy::unwrap_used)]

mod kit;

use std::io::Write;

use heimdall_store::sqlx;
use kit::{Kit, X, workbook, xlsx};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

macro_rules! kit {
    () => {
        match Kit::new().await {
            Some(kit) => kit,
            None => return,
        }
    };
}

fn column<'a>(table: &'a Value, name: &str) -> &'a Value {
    let columns = table["columns"].as_array().unwrap();
    columns.iter().find(|c| c["name"] == name).unwrap_or_else(|| panic!("no {name} in {table}"))
}

fn body(sha256: &str, mapping: Value) -> Value {
    json!({"evidence_sha256": sha256, "mapping": mapping})
}

/// A person by `name` in the column `Name`.
fn names() -> Value {
    json!({"things": [{"key": "person", "schema": "Person", "props": {"name": [{"column": "Name"}]}}]})
}

const CALLS: &str = "\
Caller;Called;Date;Seconds\n\
+44 20 7946 0001;+44 20 7946 0002;03/04/2021 10:00;12\n\
+442079460001;+44 20 7946 0002;25/04/2021 11:00;5\n\
+44 20 7946 0002;+44 20 7946 0001;26/04/2021 11:00;5\n\
+44 20 7946 0001;+44 20 7946 0003;;9\n\
+44 20 7946 0001;;27/04/2021 09:00;9\n";

#[tokio::test]
async fn a_call_list_becomes_one_link_for_each_pair() {
    let kit = kit!();
    let case = kit.case().await;
    let sha256 = kit.evidence(&case, CALLS).await;
    let table = kit.read(&case, &sha256, json!({})).await;
    assert_eq!(table["format"], "csv");
    assert_eq!(table["rows"], 5);
    assert_eq!(
        table["reading"],
        json!({"sheet": null, "encoding": "UTF-8", "separator": ";", "header_row": 1})
    );
    // The 25th of April says what the 3rd of April is.
    assert_eq!(column(&table, "Date")["dates"], "dmy");
    assert_eq!(column(&table, "Caller")["looks"], "phone");
    assert_eq!(table["first_rows"][3]["cells"], json!(["+44 20 7946 0001", "+44 20 7946 0003", null, "9"]));

    let request = body(&sha256, table["proposed"].clone());
    let preview = kit.preview(&case, &request).await;
    assert_eq!(preview["schemata"], json!({"LegalEntity": 3, "UnknownLink": 3}));
    assert_eq!(preview["unused_columns"], json!(["Seconds"]));
    let left = &preview["left_out"][0];
    assert_eq!(
        (left["reason"].as_str(), left["lines"][0].as_u64()),
        (Some("one end of the link is empty"), Some(6))
    );
    assert!(kit.shown(&case).await.is_empty(), "a preview writes nothing");

    let import = kit.load(&case, &request).await;
    assert_eq!(import["kind"], "table");
    let shown = kit.shown(&case).await;
    let links: Vec<&String> = shown.iter().filter(|e| e.starts_with("UnknownLink")).collect();
    // Who called whom is part of what a link says.
    assert_eq!(links.len(), 3, "{shown:#?}");
    let twice = links.iter().find(|e| e.contains("summary=2 times")).unwrap();
    for part in
        ["startDate=2021-04-03T10:00", "endDate=2021-04-25T11:00", "role=called", "subject=+442079460001"]
    {
        assert!(twice.contains(part), "{part}: {twice}");
    }

    // Each value stands where the file first says it, the last call's date on its own row.
    let place: Vec<(String, i32)> = sqlx::query_as(
        "SELECT st.prop, i.line FROM graph.import_statement i JOIN graph.statement st ON st.id = i.statement_id \
         WHERE st.prop IN ('startDate', 'endDate') AND st.value LIKE '2021-04-%' ORDER BY i.line, st.prop",
    )
    .fetch_all(kit.db.pool())
    .await
    .unwrap();
    let place: Vec<(&str, i32)> = place.iter().map(|(p, l)| (p.as_str(), *l)).collect();
    assert_eq!(place, [("startDate", 2), ("endDate", 3), ("endDate", 4), ("startDate", 4)]);

    // Again: nothing new. Undone: nothing left.
    let again = kit.load(&case, &request).await;
    assert_eq!((again["created"].as_u64(), again["statements"].as_u64()), (Some(0), Some(0)));
    for import in [&again, &import] {
        kit.ok("POST", &format!("/api/imports/{}/undo", import["id"].as_str().unwrap()), None).await;
    }
    assert!(kit.shown(&case).await.is_empty());
    kit.drop().await;
}

#[tokio::test]
async fn an_import_keeps_how_its_table_was_read() {
    let kit = kit!();
    let case = kit.case().await;
    let sha256 = kit.evidence(&case, CALLS).await;
    let proposed = kit.read(&case, &sha256, json!({})).await["proposed"].clone();
    let import = kit.load(&case, &body(&sha256, proposed)).await;
    let one = kit.ok("GET", &format!("/api/imports/{}", import["id"].as_str().unwrap()), None).await;
    assert_eq!(one["mapping"], import["mapping"]);
    assert_eq!(one["mapping"]["reading"]["separator"], ";");
    assert_eq!(one["mapping"]["mapping"]["columns"]["Date"], json!({"dates": "dmy"}));
    let list = kit.ok("GET", &format!("/api/cases/{case}/imports"), None).await;
    assert!(list["items"][0].get("mapping").is_none());

    // It can be sent as it is, and loads the same.
    let mut again = one["mapping"].clone();
    again["evidence_sha256"] = json!(sha256);
    assert_eq!(kit.load(&case, &again).await["statements"], 0);
    kit.drop().await;
}

#[tokio::test]
async fn people_and_their_companies_come_from_one_row() {
    let kit = kit!();
    let case = kit.case().await;
    let text = "Vorname;Nachname;Geburtsdatum;Firma;Position;E-Mail\n\
                Jörg;Müller;04.03.1981;Beispiel GmbH;Geschäftsführer;joerg@example.org\n\
                Anna;Größe;31.12.1979;Beispiel GmbH;Prokuristin;n/a\n";
    let (bytes, ..) = encoding_rs::WINDOWS_1252.encode(text);
    let sha256 = kit.evidence(&case, &bytes).await;
    let table = kit.read(&case, &sha256, json!({})).await;
    assert_eq!(table["reading"]["encoding"], "windows-1252");
    assert_eq!(column(&table, "E-Mail")["blanks"], json!(["n/a"]));
    kit.load(&case, &body(&sha256, table["proposed"].clone())).await;
    let shown = kit.shown(&case).await;
    assert_eq!(shown.len(), 5, "{shown:#?}");
    assert_eq!(shown[0], "Company Beispiel GmbH: name=Beispiel GmbH");
    let joerg = shown.iter().find(|e| e.starts_with("Person Jörg Müller")).unwrap();
    assert!(joerg.contains("birthDate=1981-03-04") && joerg.contains("email=joerg@example.org"), "{joerg}");
    let role = shown.iter().find(|e| e.contains("role=Prokuristin")).unwrap();
    assert!(role.contains("subject=Anna Größe") && role.contains("object=Beispiel GmbH"), "{role}");
    kit.drop().await;
}

#[tokio::test]
async fn what_can_mean_two_things_waits_for_the_operator() {
    let kit = kit!();
    let case = kit.case().await;
    let text = "Name,Date of birth,Mobile\nAnna,03/04/1981,07700 900123\nBoris,05/06/1979,4.47E+11\n";
    let sha256 = kit.evidence(&case, text).await;
    let table = kit.read(&case, &sha256, json!({})).await;
    let born = column(&table, "Date of birth");
    assert_eq!((&born["dates"], &born["dates_unclear"]), (&Value::Null, &json!(true)));
    let mut request = body(&sha256, table["proposed"].clone());
    let preview = kit.preview(&case, &request).await;
    let reasons: Vec<(&str, u64)> = preview["left_out"]
        .as_array()
        .unwrap()
        .iter()
        .map(|left| (left["reason"].as_str().unwrap(), left["count"].as_u64().unwrap()))
        .collect();
    assert_eq!(
        reasons,
        [
            ("can be two dates; say whether the day or the month comes first", 2),
            ("a long number that was shortened when the file was saved", 1),
            ("not a phone number; if it is a national one, say of which country", 1),
        ]
    );
    assert_eq!(
        preview["problems"][0]["message"],
        "Date of birth, \"03/04/1981\": can be two dates; say whether the day or the month comes first"
    );
    request["mapping"]["columns"] =
        json!({"Date of birth": {"dates": "mdy"}, "Mobile": {"phone_country": "gb"}});
    kit.load(&case, &request).await;
    assert_eq!(
        kit.shown(&case).await,
        [
            "Person Anna: birthDate=1981-03-04 name=Anna phone=+447700900123",
            "Person Boris: birthDate=1979-05-06 name=Boris",
        ]
    );
    kit.drop().await;
}

#[tokio::test]
async fn a_workbook_is_read_by_sheet_with_its_own_dates_and_numbers() {
    let kit = kit!();
    let case = kit.case().await;
    let payments = vec![
        vec![X::S("Statement of May")],
        vec![],
        vec![X::S("Payer"), X::S("Payee"), X::S("Amount"), X::S("Currency"), X::S("Date")],
        vec![X::S("Anna"), X::S("Boris"), X::N(1234.5), X::S("EUR"), X::D(44197.5)],
        vec![X::S("Boris"), X::S("Clara"), X::N(7.0), X::S("EUR"), X::D(44198.0)],
        vec![X::None, X::None, X::N(1241.5)],
    ];
    let other = vec![vec![X::S("Name")], vec![X::S("Dora")]];
    let book = xlsx(&[("Cover", false, vec![]), ("Secret", true, other), ("May", false, payments)]);
    let sha256 = kit.evidence(&case, &book).await;
    let table = kit.read(&case, &sha256, json!({})).await;
    assert_eq!(table["sheets"][1], json!({"name": "Secret", "hidden": true}));
    assert_eq!(table["reading"]["sheet"], "May");
    assert_eq!(table["reading"]["header_row"], 3);
    kit.load(&case, &body(&sha256, table["proposed"].clone())).await;
    let shown = kit.shown(&case).await;
    let paid = shown.iter().find(|e| e.contains("payer=Anna")).unwrap();
    assert!(paid.contains("amount=1234.5") && paid.contains("date=2021-01-01T12:00"), "{paid}");
    let place: (String, i32) = sqlx::query_as(
        "SELECT i.sheet, i.line FROM graph.import_statement i JOIN graph.statement st ON st.id = i.statement_id \
         WHERE st.value = 'Clara'",
    )
    .fetch_one(kit.db.pool())
    .await
    .unwrap();
    assert_eq!(place, ("May".to_owned(), 5));

    let secret = json!({"evidence_sha256": sha256, "reading": {"sheet": "Secret"}, "mapping": names()});
    assert_eq!(kit.preview(&case, &secret).await["entities"][0]["caption"], "Dora");
    let (status, answer) = kit
        .call(
            "POST",
            &format!("/api/cases/{case}/tables/read"),
            Some(&json!({"evidence_sha256": sha256, "reading": {"sheet": "June"}})),
        )
        .await;
    assert_eq!(status, 422, "{answer}");
    kit.drop().await;
}

/// Two kinds of number can be alike without being about the same thing.
#[tokio::test]
async fn numbers_of_two_kinds_do_not_make_one_thing() {
    let kit = kit!();
    let case = kit.case().await;
    let sha256 = kit.evidence(&case, "Register,Tax\n17,18\n18,17\n17,17\n").await;
    let company = |key: &str, prop: &str, column: &str| json!({"key": key, "schema": "Company", "same_by": [column], "props": {prop: [{"column": column}]}});
    let mapping = json!({"things": [
        company("owner", "registrationNumber", "Register"),
        company("supplier", "taxNumber", "Tax"),
    ]});
    let preview = kit.preview(&case, &body(&sha256, mapping)).await;
    assert_eq!(preview["schemata"], json!({"Company": 4}), "{preview}");
    kit.drop().await;
}

/// Files a spreadsheet program wrote (LibreOffice, from made-up rows).
#[tokio::test]
async fn files_of_a_spreadsheet_program_say_the_same_in_both_formats() {
    let kit = kit!();
    let mut seen = Vec::new();
    for (bytes, format) in [
        (include_bytes!("data/people.xls").as_slice(), "xls"),
        (include_bytes!("data/people.xlsx").as_slice(), "xlsx"),
    ] {
        let case = kit.case().await;
        let sha256 = kit.evidence(&case, bytes).await;
        let table = kit.read(&case, &sha256, json!({})).await;
        assert_eq!(table["format"], format);
        let mut request = body(&sha256, table["proposed"].clone());
        // The program took `+442079460001` for a number and dropped its plus sign.
        request["mapping"]["columns"] = json!({"Phone": {"phone_country": "gb"}});
        kit.load(&case, &request).await;
        seen.push(kit.shown(&case).await);
    }
    assert_eq!(seen[0], seen[1]);
    assert_eq!(seen[0][0], "Person Anna Example: birthDate=1981-03-04 name=Anna Example phone=+442079460001");
    kit.drop().await;
}

#[tokio::test]
async fn a_mapping_is_saved_and_offered_for_the_same_columns() {
    let kit = kit!();
    let case = kit.case().await;
    let saving = json!({"name": " People ", "columns": ["Name", "Town"], "mapping": names()});
    let saved = kit.ok("POST", "/api/table-mappings", Some(&saving)).await;
    assert_eq!(saved["name"], "People");
    let uri = format!("/api/table-mappings/{}", saved["id"].as_str().unwrap());
    let wider = json!({"name": "Wide", "columns": ["Name", "Town", "Shoe"], "mapping": names()});
    kit.ok("POST", "/api/table-mappings", Some(&wider)).await;

    let sha256 = kit.evidence(&case, "Town,Name\nBerlin,Anna\n").await;
    let table = kit.read(&case, &sha256, json!({})).await;
    let offered: Vec<(&str, bool)> = table["saved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["name"].as_str().unwrap(), s["same_columns"].as_bool().unwrap()))
        .collect();
    assert_eq!(offered, [("People", true), ("Wide", false)]);
    let request = body(&sha256, table["saved"][0]["mapping"].clone());
    assert_eq!(kit.load(&case, &request).await["created"], 1);

    let other = kit.evidence(&case, "Vessel,Speed\nExample,12\n").await;
    assert_eq!(kit.read(&case, &other, json!({})).await["saved"], json!([]));

    let renamed = kit.ok("PATCH", &uri, Some(&json!({"name": "Residents"}))).await;
    assert_eq!((renamed["name"].as_str(), &renamed["mapping"]), (Some("Residents"), &saved["mapping"]));
    assert_eq!(kit.ok("GET", "/api/table-mappings", None).await["items"][0]["name"], "Residents");
    assert_eq!(kit.call("PATCH", &uri, Some(&json!({"mapping": names()}))).await.0, 422);
    assert_eq!(kit.call("DELETE", &uri, None).await.0, 204);
    assert_eq!(kit.call("GET", &uri, None).await.0, 404);
    assert_eq!(kit.call("DELETE", &uri, None).await.0, 404);
    let actions: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM core.audit_log WHERE action LIKE 'table_mapping.%' ORDER BY id",
    )
    .fetch_all(kit.db.pool())
    .await
    .unwrap();
    assert_eq!(
        actions,
        ["table_mapping.create", "table_mapping.create", "table_mapping.update", "table_mapping.delete"]
    );
    kit.drop().await;
}

#[tokio::test]
async fn a_mapping_that_does_not_fit_is_refused_with_the_place() {
    let kit = kit!();
    let case = kit.case().await;
    let sha256 = kit.evidence(&case, "Name,Town\nAnna,Berlin\n").await;
    let person = |props: Value| json!({"things": [{"key": "p", "schema": "Person", "props": props}]});
    for (mapping, want) in [
        (json!({"things": []}), "say what the rows are about"),
        (person(json!({"name": [{"column": "Nmae"}]})), "the table has no column \"Nmae\""),
        (person(json!({"nam": [{"column": "Name"}]})), "Person has no property nam"),
        (person(json!({"name": [{"text": "Anna"}]})), "take at least one value from a column"),
        (json!({"things": [{"key": "p", "schema": "Persn", "props": {}}]}), "Persn"),
        (
            json!({"things": [{"key": "l", "schema": "UnknownLink", "props": {"role": [{"column": "Name"}]}}]}),
            "needs its",
        ),
    ] {
        for step in ["preview", "import"] {
            let uri = format!("/api/cases/{case}/tables/{step}");
            let (status, answer) = kit.call("POST", &uri, Some(&body(&sha256, mapping.clone()))).await;
            assert_eq!(status, 422, "{answer}");
            assert!(answer.to_string().replace("\\\"", "\"").contains(want), "{want}: {answer}");
        }
    }
    let imports: i64 =
        sqlx::query_scalar("SELECT count(*) FROM graph.import").fetch_one(kit.db.pool()).await.unwrap();
    assert_eq!(imports, 0);
    kit.drop().await;
}

#[tokio::test]
async fn files_that_are_no_table_are_refused() {
    let kit = kit!();
    let case = kit.case().await;
    let uri = format!("/api/cases/{case}/tables/read");
    let mut locked = vec![0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
    locked.extend("EncryptedPackage".encode_utf16().flat_map(u16::to_le_bytes));
    let mut cut = xlsx(&[("A", false, vec![vec![X::S("Name")]])]);
    cut.truncate(cut.len() / 2);
    let bomb = {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("xl/workbook.xml", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(&vec![b' '; 130 * 1024 * 1024]).unwrap();
        zip.finish().unwrap().into_inner()
    };
    assert!(bomb.len() < 1_000_000);
    for (bytes, status, want) in [
        (Vec::new(), 422, "empty"),
        (b"<html><table><tr><td>a</td></tr></table></html>".to_vec(), 422, "web page"),
        (b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec(), 422, "isn't a CSV"),
        (locked, 422, "password"),
        (cut, 422, "damaged"),
        (bomb, 413, "unpacks to more"),
    ] {
        let sha256 = kit.evidence(&case, &bytes).await;
        let (got, answer) = kit.call("POST", &uri, Some(&json!({"evidence_sha256": sha256}))).await;
        assert_eq!(got, status, "{want}: {answer}");
        assert!(answer["detail"].as_str().unwrap().contains(want), "{want}: {answer}");
    }
    // Evidence of another case isn't this one's.
    let other = kit.case().await;
    let sha256 = kit.evidence(&other, "Name\nAnna\n").await;
    assert_eq!(kit.call("POST", &uri, Some(&json!({"evidence_sha256": sha256}))).await.0, 404);
    std::fs::write(kit.dir.join(&sha256), "Name\nMallory\n").unwrap();
    let uri = format!("/api/cases/{other}/tables/read");
    assert_eq!(kit.call("POST", &uri, Some(&json!({"evidence_sha256": sha256}))).await.0, 409);
    kit.drop().await;
}

/// Two cells at the far corners of a sheet are two cells, not seventeen thousand million.
#[tokio::test]
async fn far_apart_cells_cost_nothing() {
    let kit = kit!();
    let case = kit.case().await;
    let rows = "<row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is><t>Name</t></is></c></row>\
                <row r=\"1048576\"><c r=\"A1048576\" t=\"inlineStr\"><is><t>Anna</t></is></c></row>";
    let sha256 = kit.evidence(&case, workbook(&[("A", false)], &[rows.to_owned()])).await;
    let table = kit.read(&case, &sha256, json!({"header_row": 1})).await;
    assert_eq!(table["rows"], 1);
    let request = json!({"evidence_sha256": sha256, "reading": {"header_row": 1}, "mapping": names()});
    let preview = kit.preview(&case, &request).await;
    assert_eq!(preview["entities"][0]["line"], 1_048_576);
    kit.drop().await;
}

/// The shape of the speed check in the pull request: `cargo test --release -- --ignored speed`.
#[tokio::test]
#[ignore = "a measurement"]
async fn speed() {
    let kit = kit!();
    let case = kit.case().await;
    let mut text = String::from("Caller,Called,Date,Seconds\n");
    for n in 0..50_000_u32 {
        let (a, b) = (n * 7919 % 3_000, n * 104_729 % 3_000);
        let (day, hour) = (n % 28 + 1, n % 24);
        text.push_str(&format!(
            "+44207946{a:04},+44207946{b:04},2021-05-{day:02} {hour:02}:15,{}\n",
            n % 600
        ));
    }
    let sha256 = kit.evidence(&case, &text).await;
    let start = std::time::Instant::now();
    let table = kit.read(&case, &sha256, json!({})).await;
    println!("read {:?}", start.elapsed());
    let request = body(&sha256, table["proposed"].clone());
    let start = std::time::Instant::now();
    let preview = kit.preview(&case, &request).await;
    println!("preview {:?} {}", start.elapsed(), preview["schemata"]);
    let start = std::time::Instant::now();
    let import = kit.ok("POST", &format!("/api/cases/{case}/tables/import"), Some(&request)).await;
    println!("import {:?} {}", start.elapsed(), import["created"]);
    kit.drop().await;
}
