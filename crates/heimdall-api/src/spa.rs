//! The built SPA, ported from `_mount_spa` in `api/app.py`: a GET for a file inside the build
//! directory sends that file, any other GET sends `index.html` with `Cache-Control: no-store` (the
//! client routes), and other methods are Starlette's 405. Mounted only when `web_dist` holds an
//! `index.html` when the application is built.

use std::path::{Component, Path, PathBuf};

use axum::body::Body;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use heimdall_evidence::file_response::FileResponse;
use heimdall_http::fallback::fallback;
use heimdall_http::params::unquote;
use heimdall_http::problem::method_not_allowed;

use crate::mimetypes::guess_type;
use crate::paths::slash_redirect;

/// A mounted build directory, resolved once as Python resolves it at start.
#[derive(Debug, Clone)]
pub struct Spa {
    root: PathBuf,
}

impl Spa {
    /// The SPA of `dist`, when it holds an `index.html` (a file, or a link to one).
    pub fn mount(dist: &Path) -> Option<Self> {
        if !dist.join("index.html").is_file() {
            return None;
        }
        Some(Self { root: resolve(dist) })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The answer to `GET /{path}`, `path` decoded and without its first `/`.
    pub async fn get(&self, path: &str, headers: &HeaderMap) -> Response {
        // `(root / path).resolve()` raises on a NUL; the server's plain 500 answers.
        if path.contains('\0') {
            return plain_500();
        }
        let candidate = resolve(&self.root.join(path));
        if !path.is_empty() && candidate.is_file() && candidate.starts_with(&self.root) {
            let media_type = guess_type(&candidate.to_string_lossy())
                .0
                .unwrap_or_else(|| "application/octet-stream".to_owned());
            return file(candidate, media_type, Vec::new()).send(headers).await;
        }
        let index = self.root.join("index.html");
        let media_type = guess_type(&index.to_string_lossy()).0.unwrap_or_else(|| "text/html".to_owned());
        file(index, media_type, vec![("cache-control", "no-store".to_owned())]).send(headers).await
    }
}

fn file(path: PathBuf, media_type: String, headers: Vec<(&'static str, String)>) -> FileResponse {
    FileResponse { path, media_type, filename: None, disposition: "attachment", headers }
}

/// `Path.resolve()` (non-strict): every link that exists is followed, `..` is applied after the
/// part before it is resolved, and what doesn't exist is kept as written.
pub fn resolve(path: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    let mut rest: Vec<PathBuf> = Vec::new();
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(path)
    };
    // Components to walk, in reverse so links can push their own in front.
    for c in absolute.components().rev() {
        rest.push(PathBuf::from(c.as_os_str()));
    }
    let mut hops = 0;
    while let Some(part) = rest.pop() {
        let part_path = part.as_path();
        match part_path.components().next() {
            Some(Component::RootDir) => out = PathBuf::from("/"),
            Some(Component::CurDir) | None => {}
            Some(Component::ParentDir) => {
                out.pop();
            }
            Some(Component::Normal(name)) => {
                let next = out.join(name);
                match std::fs::read_link(&next) {
                    Ok(target) if hops < 40 => {
                        hops += 1;
                        if target.is_absolute() {
                            out = PathBuf::from("/");
                        }
                        for c in target.components().rev() {
                            rest.push(PathBuf::from(c.as_os_str()));
                        }
                    }
                    _ => out = next,
                }
            }
            Some(Component::Prefix(_)) => {}
        }
    }
    out
}

fn plain_500() -> Response {
    let mut response = Response::new(Body::from("Internal Server Error"));
    *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, header::HeaderValue::from_static("text/plain; charset=utf-8"));
    response
}

/// What answers a request no route took (`paths` module docs).
pub async fn last_resort(spa: Option<&Spa>, method: Method, uri: Uri, headers: HeaderMap) -> Response {
    let decoded = unquote(uri.path());
    if decoded.starts_with("/api/") {
        return fallback(method, uri).await.into_response();
    }
    if let Some(spa) = spa {
        if method == Method::GET {
            let path = decoded.strip_prefix('/').unwrap_or(&decoded);
            return spa.get(path, &headers).await;
        }
        return method_not_allowed().into_response();
    }
    if let Some(redirect) = slash_redirect(&decoded, uri.query(), &headers) {
        return redirect;
    }
    fallback(method, uri).await.into_response()
}
