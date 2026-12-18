//! The complete environment for a bundled CLI tool's subprocess (04 §6).

use std::collections::BTreeMap;

use crate::route::ResolvedRoute;

/// Built from scratch rather than inherited, so the worker's secrets never reach the tool, and the
/// route's proxy is the only one it sees. Tools that take a proxy flag get it as well.
///
/// `PATH` and the CA bundle paths come from this process's environment; `extra` wins over all.
pub fn tool_env(
    route: &ResolvedRoute,
    home: &str,
    extra: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    tool_env_from(|name| std::env::var(name).ok(), route, home, extra)
}

/// [`tool_env`] with the process environment passed in.
pub fn tool_env_from(
    process_env: impl Fn(&str) -> Option<String>,
    route: &ResolvedRoute,
    home: &str,
    extra: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let mut set = |name: &str, value: String| env.insert(name.to_owned(), value);
    set("PATH", process_env("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".to_owned()));
    set("HOME", home.to_owned());
    set("LANG", "C.UTF-8".to_owned());
    set("LC_ALL", "C.UTF-8".to_owned());
    set("PYTHONUNBUFFERED", "1".to_owned());
    set("NO_COLOR", "1".to_owned());
    // CA paths, not secrets.
    for name in ["SSL_CERT_FILE", "SSL_CERT_DIR", "REQUESTS_CA_BUNDLE"] {
        if let Some(value) = process_env(name) {
            set(name, value);
        }
    }
    if let Some(proxy) = &route.proxy {
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            set(name, proxy.clone());
            set(&name.to_lowercase(), proxy.clone());
        }
    }
    env.extend(extra.iter().map(|(name, value)| (name.clone(), value.clone())));
    env
}
