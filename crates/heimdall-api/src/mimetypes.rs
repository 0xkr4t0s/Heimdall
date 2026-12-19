//! `mimetypes.guess_type` as Starlette's `FileResponse` calls it to label the SPA's files, over
//! Python 3.12's built-in tables (`data/mimetypes.json`, written by
//! `scripts/rust_parity/api_fixtures.py`). The backend image has no `/etc/mime.types`, so the
//! built-in tables are all Python reads.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::Deserialize;

#[derive(Deserialize)]
struct Tables {
    types_map: BTreeMap<String, String>,
    encodings_map: BTreeMap<String, String>,
    suffix_map: BTreeMap<String, String>,
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../data/mimetypes.json")).unwrap_or_else(|_| Tables {
        types_map: BTreeMap::new(),
        encodings_map: BTreeMap::new(),
        suffix_map: BTreeMap::new(),
    })
});

/// `posixpath.splitext`: the extension is the last dot of the last component and what follows,
/// unless the component is only dots before it (`.hidden` has none).
pub fn splitext(path: &str) -> (&str, &str) {
    let name_start = path.rfind('/').map_or(0, |i| i + 1);
    let Some(dot) = path.rfind('.') else { return (path, "") };
    if dot < name_start {
        return (path, "");
    }
    // Leading dots of the name don't start an extension.
    if path[name_start..dot].chars().all(|c| c == '.') {
        return (path, "");
    }
    (&path[..dot], &path[dot..])
}

/// `mimetypes.guess_type(path)` for a filesystem path (absolute paths have no URL scheme, which is
/// all Starlette passes): the type and the encoding.
pub fn guess_type(path: &str) -> (Option<String>, Option<String>) {
    let tables = &*TABLES;
    // `urlparse` takes a scheme of two letters or more before a colon; a path starting with `/`
    // has none, and a relative one with a colon in its first component would (not reached here).
    let (mut base, mut ext) = {
        let (b, e) = splitext(path);
        (b.to_owned(), e.to_owned())
    };
    while let Some(replacement) = tables.suffix_map.get(&ext.to_lowercase()) {
        let joined = format!("{base}{replacement}");
        let (b, e) = splitext(&joined);
        (base, ext) = (b.to_owned(), e.to_owned());
    }
    let encoding = match tables.encodings_map.get(&ext) {
        Some(encoding) => {
            let (_, e) = splitext(&base);
            ext = e.to_owned();
            Some(encoding.clone())
        }
        None => None,
    };
    (tables.types_map.get(&ext.to_lowercase()).cloned(), encoding)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitext_follows_posixpath() {
        assert_eq!(splitext("/a/b.js"), ("/a/b", ".js"));
        assert_eq!(splitext("/a/.hidden"), ("/a/.hidden", ""));
        assert_eq!(splitext("/a/..js"), ("/a/..js", ""));
        assert_eq!(splitext("/a.d/file"), ("/a.d/file", ""));
        assert_eq!(splitext("/a/b.tar.gz"), ("/a/b.tar", ".gz"));
        assert_eq!(splitext("a."), ("a", "."));
    }
}
