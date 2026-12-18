//! File types from content, never from the file name (05 §2.3): the system's libmagic, called as
//! python-magic calls it (`magic.from_file(path, mime=True)`, `magic.from_buffer(data, mime=True)`),
//! so both backends answer the same for the same bytes on the same libmagic.
//!
//! One difference is left: python-magic raises libmagic's `MAGIC_PARAM_NAME_MAX` (how deeply
//! `name`/`use` rules may nest) from 50 to 64, and the `magic` crate can't set parameters. A file
//! that nests between 51 and 64 deep is typed in Python and is an error here.

use std::cell::RefCell;
use std::path::Path;

use magic::cookie::{Cookie, DatabasePaths, Flags, Load};

/// Bytes past this are not looked at when typing data in memory (`sniff_mime_bytes`).
pub const SNIFF_BYTES: usize = 65536;

#[derive(Debug, thiserror::Error)]
pub enum MimeError {
    #[error("libmagic could not be loaded: {0}")]
    Load(String),
    #[error("libmagic could not type the data: {0}")]
    Magic(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

thread_local! {
    // A libmagic cookie is not thread-safe; python-magic keeps one behind a lock, this keeps one
    // per thread.
    static COOKIE: RefCell<Option<Cookie<Load>>> = const { RefCell::new(None) };
}

fn with_cookie<T>(f: impl FnOnce(&Cookie<Load>) -> Result<T, MimeError>) -> Result<T, MimeError> {
    COOKIE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            let cookie = Cookie::open(Flags::MIME_TYPE).map_err(|e| MimeError::Load(e.to_string()))?;
            let cookie =
                cookie.load(&DatabasePaths::default()).map_err(|e| MimeError::Load(e.to_string()))?;
            *slot = Some(cookie);
        }
        match slot.as_ref() {
            Some(cookie) => f(cookie),
            None => Err(MimeError::Load("no cookie".to_owned())),
        }
    })
}

/// The MIME type of a file (`sniff_mime`). A missing file is an I/O error, as in Python.
pub fn sniff_mime(path: &Path) -> Result<String, MimeError> {
    std::fs::File::open(path)?;
    with_cookie(|cookie| cookie.file(path).map_err(|e| MimeError::Magic(e.to_string())))
}

/// The MIME type of data in memory, from its first 64 KiB (`sniff_mime_bytes`).
pub fn sniff_mime_bytes(data: &[u8]) -> Result<String, MimeError> {
    let head = &data[..data.len().min(SNIFF_BYTES)];
    with_cookie(|cookie| cookie.buffer(head).map_err(|e| MimeError::Magic(e.to_string())))
}
