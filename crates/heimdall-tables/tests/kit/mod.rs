//! The routes on a test database, with evidence files in a directory of their own, and workbooks made
//! on the spot. Every request that is taken and every answer is held to the OpenAPI document.
#![allow(clippy::unwrap_used, dead_code)]

use std::fs::File;
use std::io::{Cursor, Write};
use std::path::PathBuf;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::FromRef;
use axum::http::{Request, header};
use heimdall_core::canonical::sha256_hex;
use heimdall_graph::routes::{EvidenceFiles, router, stream_router};
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use serde_json::{Value, json};
use tower::ServiceExt;
use zip::write::SimpleFileOptions;

#[derive(Clone)]
struct State {
    db: Database,
    files: EvidenceFiles,
}

impl FromRef<State> for Database {
    fn from_ref(state: &State) -> Self {
        state.db.clone()
    }
}

impl FromRef<State> for EvidenceFiles {
    fn from_ref(state: &State) -> Self {
        state.files.clone()
    }
}

pub struct Kit {
    app: Router,
    pub test: TestDatabase,
    pub db: Database,
    pub dir: PathBuf,
}

impl Kit {
    pub async fn new() -> Option<Self> {
        let test = TestDatabase::migrated().await?;
        let dir = std::env::temp_dir().join(format!("heimdall-tables-{}", heimdall_core::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.clone();
        let files = EvidenceFiles::new(move |sha256| File::open(from.join(sha256)));
        let db = test.runtime();
        let routes = heimdall_tables::router::<State>();
        let app = Router::new()
            .nest("/api", routes.merge(router::<State>()).merge(stream_router::<State>()))
            .with_state(State { db: db.clone(), files });
        Some(Self { app, test, db, dir })
    }

    pub async fn drop(self) {
        std::fs::remove_dir_all(&self.dir).unwrap();
        self.test.drop().await;
    }

    pub async fn case(&self) -> String {
        let id = heimdall_core::new_id();
        let make = sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Tables')"#).bind(&id);
        make.execute(self.db.pool()).await.unwrap();
        id
    }

    /// The bytes as an evidence item of the case; returns its hash.
    pub async fn evidence(&self, case: &str, bytes: impl AsRef<[u8]>) -> String {
        let bytes = bytes.as_ref();
        let sha256 = sha256_hex(bytes);
        std::fs::write(self.dir.join(&sha256), bytes).unwrap();
        sqlx::query(
            "INSERT INTO evidence.item (sha256, case_id, size, mime, captured_at, origin, archive_urls) \
             VALUES ($1, $2, $3, 'application/octet-stream', now(), 'upload', '{}')",
        )
        .bind(&sha256)
        .bind(case)
        .bind(i64::try_from(bytes.len()).unwrap())
        .execute(self.db.pool())
        .await
        .unwrap();
        sha256
    }

    pub async fn call(&self, method: &str, uri: &str, body: Option<&Value>) -> (u16, Value) {
        let request =
            Request::builder().method(method).uri(uri).header(header::CONTENT_TYPE, "application/json");
        let sent = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        let response = self.app.clone().oneshot(request.body(sent).unwrap()).await.unwrap();
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let answer: Value =
            if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap() };

        // The graph's routes describe an import; the rest is this crate's.
        let mut document = heimdall_tables::routes::openapi();
        let graph = heimdall_graph::routes::openapi();
        for part in ["/paths", "/components/schemas"] {
            let more = graph.pointer(part).unwrap().as_object().unwrap().clone();
            document.pointer_mut(part).unwrap().as_object_mut().unwrap().extend(more);
        }
        let mut parts: Vec<&str> = uri.split('?').next().unwrap().split('/').collect();
        match parts.get(2).copied() {
            Some("cases") => parts[3] = "{case_id}",
            Some("table-mappings") if parts.len() > 3 => parts[3] = "{mapping_id}",
            Some("imports") => parts[3] = "{import_id}",
            _ => {}
        }
        let operation = &document["paths"][parts.join("/")][method.to_lowercase()];
        if operation.is_null() {
            // An older route of the graph, described by `heimdall-api`.
            return (status, answer);
        }
        let documented = &operation["responses"][status.to_string()];
        assert!(documented.is_object(), "{method} {uri} gives {status}, which isn't documented: {answer}");
        if status < 300 {
            if let Some(body) = body {
                let schema = &operation["requestBody"]["content"]["application/json"]["schema"];
                held(&document, schema, body, "request").unwrap();
            }
            match documented.pointer("/content/application~1json/schema") {
                Some(schema) => held(&document, schema, &answer, "answer").unwrap(),
                None => assert!(answer.is_null(), "{answer}"),
            }
        }
        (status, answer)
    }

    /// A request that works.
    pub async fn ok(&self, method: &str, uri: &str, body: Option<&Value>) -> Value {
        let (status, answer) = self.call(method, uri, body).await;
        assert!(status < 300, "{method} {uri}: {status} {answer}");
        answer
    }

    pub async fn read(&self, case: &str, sha256: &str, reading: Value) -> Value {
        let body = json!({"evidence_sha256": sha256, "reading": reading});
        self.ok("POST", &format!("/api/cases/{case}/tables/read"), Some(&body)).await
    }

    pub async fn preview(&self, case: &str, body: &Value) -> Value {
        self.ok("POST", &format!("/api/cases/{case}/tables/preview"), Some(body)).await
    }

    /// Loads, after a preview that has to say the same as the load does.
    pub async fn load(&self, case: &str, body: &Value) -> Value {
        let preview = self.preview(case, body).await;
        let import = self.ok("POST", &format!("/api/cases/{case}/tables/import"), Some(body)).await;
        for field in
            ["created", "updated", "unchanged", "statements", "skipped", "problems", "problems_total"]
        {
            assert_eq!(preview[field], import[field], "{field}");
        }
        import
    }

    /// The case's entities as `Type caption: property=value, …`, by caption; a reference by its caption.
    pub async fn shown(&self, case: &str) -> Vec<String> {
        let rows: Vec<(String, String, String, String, String, Option<String>)> = sqlx::query_as(
            "SELECT e.id, e.schema, e.caption, st.prop, st.value, r.caption FROM graph.entity e \
             JOIN graph.statement st ON st.entity_id = e.id AND st.retracted_at IS NULL \
             LEFT JOIN graph.entity r ON st.prop_type = 'entity' AND r.id = st.value \
             WHERE e.case_id = $1 ORDER BY e.schema, e.caption, e.id, st.prop, st.value",
        )
        .bind(case)
        .fetch_all(self.db.pool())
        .await
        .unwrap();
        let mut out: Vec<(String, String)> = Vec::new();
        for (id, schema, caption, prop, value, to) in rows {
            if out.last().is_none_or(|(last, _)| *last != id) {
                out.push((id, format!("{schema} {caption}:")));
            }
            out.last_mut().unwrap().1.push_str(&format!(" {prop}={}", to.unwrap_or(value)));
        }
        let mut out: Vec<String> = out.into_iter().map(|(_, text)| text).collect();
        out.sort();
        out
    }
}

/// A cell of a workbook to make.
#[derive(Clone)]
pub enum X {
    S(&'static str),
    N(f64),
    /// Days since 1900 as Excel counts them, in a date format.
    D(f64),
    None,
}

/// A workbook with these sheets, as Excel writes one: name, hidden, rows.
pub fn xlsx(sheets: &[(&str, bool, Vec<Vec<X>>)]) -> Vec<u8> {
    let names: Vec<(&str, bool)> = sheets.iter().map(|(name, hidden, _)| (*name, *hidden)).collect();
    let xml: Vec<String> = sheets
        .iter()
        .map(|(_, _, rows)| {
            let mut out = String::new();
            for (r, row) in rows.iter().enumerate() {
                out.push_str(&format!("<row r=\"{}\">", r + 1));
                for (c, cell) in row.iter().enumerate() {
                    let at = format!("{}{}", heimdall_tables::table::letters(c), r + 1);
                    out.push_str(&match cell {
                        X::S(text) => format!("<c r=\"{at}\" t=\"inlineStr\"><is><t>{text}</t></is></c>"),
                        X::N(number) => format!("<c r=\"{at}\"><v>{number}</v></c>"),
                        X::D(days) => format!("<c r=\"{at}\" s=\"1\"><v>{days}</v></c>"),
                        X::None => continue,
                    });
                }
                out.push_str("</row>");
            }
            out
        })
        .collect();
    workbook(&names, &xml)
}

/// A workbook whose sheets hold this XML.
pub fn workbook(names: &[(&str, bool)], rows: &[String]) -> Vec<u8> {
    let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let office = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let packages = "http://schemas.openxmlformats.org/package/2006";
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut put = |name: &str, text: &str| {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    };
    let sheet = |n: usize, (name, hidden): (&str, bool)| {
        let state = if hidden { " state=\"hidden\"" } else { "" };
        format!("<sheet name=\"{name}\" sheetId=\"{n}\"{state} r:id=\"rId{n}\"/>")
    };
    let sheets: String = names.iter().enumerate().map(|(n, s)| sheet(n + 1, *s)).collect();
    let links: String = (1..=names.len())
        .map(|n| {
            format!(
                "<Relationship Id=\"rId{n}\" Type=\"{office}/worksheet\" Target=\"worksheets/sheet{n}.xml\"/>"
            )
        })
        .collect();
    put("[Content_Types].xml", &format!("<Types xmlns=\"{packages}/content-types\"/>"));
    put(
        "_rels/.rels",
        &format!(
            "<Relationships xmlns=\"{packages}/relationships\"><Relationship Id=\"rId1\" \
             Type=\"{office}/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>"
        ),
    );
    put(
        "xl/workbook.xml",
        &format!("<workbook xmlns=\"{main}\" xmlns:r=\"{office}\"><sheets>{sheets}</sheets></workbook>"),
    );
    put(
        "xl/_rels/workbook.xml.rels",
        &format!(
            "<Relationships xmlns=\"{packages}/relationships\">{links}<Relationship Id=\"rIdS\" \
             Type=\"{office}/styles\" Target=\"styles.xml\"/></Relationships>"
        ),
    );
    put(
        "xl/styles.xml",
        &format!(
            "<styleSheet xmlns=\"{main}\"><cellXfs><xf numFmtId=\"0\"/><xf numFmtId=\"22\"/></cellXfs></styleSheet>"
        ),
    );
    for (n, rows) in rows.iter().enumerate() {
        put(
            &format!("xl/worksheets/sheet{}.xml", n + 1),
            &format!("<worksheet xmlns=\"{main}\"><sheetData>{rows}</sheetData></worksheet>"),
        );
    }
    zip.finish().unwrap().into_inner()
}

/// Whether `value` is as a schema of the document says: every required key, no key it doesn't
/// name, and the types and enums it uses.
fn held(document: &Value, schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    if let Some(name) = schema["$ref"].as_str() {
        let name = name.rsplit('/').next().unwrap();
        return held(document, &document["components"]["schemas"][name], value, at);
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(options) = schema[key].as_array() {
            let tried: Vec<_> = options.iter().map(|option| held(document, option, value, at)).collect();
            if tried.iter().any(Result::is_ok) {
                return Ok(());
            }
            return Err(tried.into_iter().filter_map(Result::err).collect::<Vec<_>>().join("; "));
        }
    }
    let wrong = || Err(format!("{at}: {value} isn't {schema}"));
    if schema["enum"].as_array().is_some_and(|values| !values.contains(value)) {
        return wrong();
    }
    let fits = match schema["type"].as_str() {
        Some("null") => value.is_null(),
        Some("integer") => value.is_i64(),
        Some("number") => value.is_number(),
        Some("string") => value.is_string(),
        Some("boolean") => value.is_boolean(),
        Some("array") => {
            let Some(list) = value.as_array() else { return wrong() };
            for (n, v) in list.iter().enumerate() {
                held(document, &schema["items"], v, &format!("{at}[{n}]"))?;
            }
            true
        }
        Some("object") => {
            let Some(map) = value.as_object() else { return wrong() };
            for name in schema["required"].as_array().into_iter().flatten() {
                if !map.contains_key(name.as_str().unwrap()) {
                    return Err(format!("{at}: no {name}"));
                }
            }
            for (name, v) in map {
                let field = schema["properties"].get(name).or_else(|| schema.get("additionalProperties"));
                let Some(field) = field.filter(|field| field.is_object()) else {
                    return Err(format!("{at}: {name} is not documented"));
                };
                held(document, field, v, &format!("{at}.{name}"))?;
            }
            true
        }
        _ => return Err(format!("{at}: a schema without a type: {schema}")),
    };
    if fits { Ok(()) } else { wrong() }
}
