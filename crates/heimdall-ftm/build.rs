//! Lists FollowTheMoney's schema files for `src/model.rs`, in the order the Python library loads
//! them (sorted by file name), so that adding a file needs no code change.

#![allow(clippy::print_stdout)] // cargo reads build script directives from stdout
use std::fmt::Write as _;
use std::path::Path;
use std::{env, fs};

fn main() {
    let dir = Path::new(&env::var("CARGO_MANIFEST_DIR").expect("set by cargo")).join("schema/ftm");
    println!("cargo::rerun-if-changed={}", dir.display());
    let mut names: Vec<String> = fs::read_dir(&dir)
        .expect("schema/ftm exists")
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.ends_with(".yaml"))
        .collect();
    names.sort();
    let mut out = String::from("pub(crate) const FTM_SCHEMA_FILES: &[(&str, &str)] = &[\n");
    for name in names {
        let path = dir.join(&name);
        writeln!(out, "    ({name:?}, include_str!({:?})),", path.display().to_string())
            .expect("write to a string");
    }
    out.push_str("];\n");
    let target = Path::new(&env::var("OUT_DIR").expect("set by cargo")).join("schema_files.rs");
    fs::write(target, out).expect("write the generated file");
}
