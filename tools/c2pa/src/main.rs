//! `heimdall-c2pa [--trust FILE.pem] --mime TYPE FILE` prints one line of JSON (see README.md).
//!
//! It reads the file and nothing else: no network, no sidecar next to the file. Whatever the file
//! holds is an answer (exit 0); only a wrong call or an unreadable path is a failure (exit 2).

use std::fs::File;
use std::io::{BufReader, Write};
use std::process::ExitCode;

use c2pa::settings::{Settings, TrustAnchor, TrustListKind};
use c2pa::{Context, Error, Reader};
use serde_json::{Map, Value, json};

/// The C2PA trust lists (trust/README.md): who may sign claims, and who may sign time stamps.
const SIGNERS: &str = include_str!("../trust/C2PA-TRUST-LIST.pem");
const TIME_STAMPS: &str = include_str!("../trust/C2PA-TSA-TRUST-LIST.pem");
/// The day the lists were fetched.
const TRUST_LIST_DATE: &str = include_str!("../trust/DATE");

const SIGNERS_URI: &str =
    "https://github.com/c2pa-org/conformance-public/blob/main/trust-list/C2PA-TRUST-LIST.pem";
const TIME_STAMPS_URI: &str =
    "https://github.com/c2pa-org/conformance-public/blob/main/trust-list/C2PA-TSA-TRUST-LIST.pem";
/// How a signer trusted through `--trust` is named in the validation results.
const EXTRA_URI: &str = "heimdall:trust-file";

const USAGE: &str =
    "usage: heimdall-c2pa [--trust FILE.pem] --mime TYPE FILE\n       heimdall-c2pa --version";

struct Args {
    trust: Option<String>,
    mime: String,
    file: String,
}

fn parse(args: impl Iterator<Item = String>) -> Option<Args> {
    let (mut trust, mut mime, mut file) = (None, None, None);
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--trust" => trust = Some(args.next()?),
            "--mime" => mime = Some(args.next()?),
            _ if file.is_none() && !arg.starts_with("--") => file = Some(arg),
            _ => return None,
        }
    }
    Some(Args { trust, mime: mime?, file: file? })
}

fn anchor(pem: &str, uri: &str, kind: TrustListKind) -> TrustAnchor {
    TrustAnchor {
        trust_anchors: pem.to_owned(),
        trust_uri: Some(uri.to_owned()),
        trust_kind: kind,
        ..TrustAnchor::default()
    }
}

fn context(extra: Option<&str>) -> Result<Context, Error> {
    let mut anchors = vec![
        anchor(SIGNERS, SIGNERS_URI, TrustListKind::Manifest),
        anchor(TIME_STAMPS, TIME_STAMPS_URI, TrustListKind::TSA),
    ];
    if let Some(pem) = extra {
        anchors.push(anchor(pem, EXTRA_URI, TrustListKind::Manifest));
    }
    let mut settings = Settings::default();
    settings.trust.anchors = Some(anchors);
    settings.verify.remote_manifest_fetch = false;
    settings.verify.ocsp_fetch = false;
    settings.core.allowed_network_hosts = Some(Vec::new());
    Context::new().with_settings(settings)
}

/// Keys in order at every level. The reader's maps are hash maps, and the output becomes evidence:
/// one file must not give differently ordered JSON each time.
fn sorted(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map.into_iter().map(|(k, v)| (k, sorted(v))).collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(entries.into_iter().collect::<Map<_, _>>())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sorted).collect()),
        other => other,
    }
}

fn report(context: Context, mime: &str, file: File) -> Result<Value, Error> {
    let read = Reader::from_context(context).with_stream_async(mime, BufReader::new(file));
    let reader = match pollster::block_on(read) {
        Ok(reader) => reader,
        Err(Error::JumbfNotFound) => return Ok(json!({"found": false, "reason": "none"})),
        Err(Error::RemoteManifestUrl(url)) => {
            return Ok(json!({"found": false, "reason": "remote", "remote_url": url}));
        }
        Err(Error::UnsupportedType) => return Ok(json!({"found": false, "reason": "unsupported"})),
        Err(e) => return Ok(json!({"found": false, "reason": "unreadable", "message": e.to_string()})),
    };
    let store: Value = serde_json::from_str(&reader.json_checked()?)?;
    let certificates =
        reader.active_manifest().and_then(|m| m.signature_info()).map(|s| s.cert_chain().to_owned());
    Ok(json!({
        "found": true,
        "state": format!("{:?}", reader.validation_state()).to_lowercase(),
        "store": sorted(store),
        "certificates": certificates,
    }))
}

fn run(args: &Args) -> Result<Value, String> {
    let extra = match &args.trust {
        Some(path) => Some(std::fs::read_to_string(path).map_err(|e| format!("trust file: {e}"))?),
        None => None,
    };
    let context = context(extra.as_deref()).map_err(|e| format!("trust list: {e}"))?;
    let file = File::open(&args.file).map_err(|e| format!("media file: {e}"))?;
    report(context, &args.mime, file).map_err(|e| e.to_string())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let text = if args == ["--version"] {
        let version = env!("CARGO_PKG_VERSION");
        format!("heimdall-c2pa {version} (c2pa {}, trust list {})", c2pa::VERSION, TRUST_LIST_DATE.trim())
    } else {
        let Some(args) = parse(args.into_iter()) else {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        };
        match run(&args) {
            Ok(value) => value.to_string(),
            Err(message) => {
                eprintln!("{message}");
                return ExitCode::from(2);
            }
        }
    };
    match writeln!(std::io::stdout(), "{text}") {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(2),
    }
}
