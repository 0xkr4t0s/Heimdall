//! The Python tests of `core/egress.py` (`tests/unit/test_core.py`, `test_browser.py`), ported,
//! and the fail-closed checks of docs/08 §4. Everything here stays on loopback.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures::StreamExt;
use heimdall_core::config::BrowserSettings;
use heimdall_core::{AdapterError, ErrorClass, Settings};
use heimdall_egress::{
    BROWSER_ARGS, BrowserProxy, DEFAULT_USER_AGENT, HttpClientOptions, ROUTE_CHECK_TIMEOUT, ResolvedRoute,
    browser_launch_options, build_http_client, build_sdk_http_client, check_public_url, check_url_on,
    connect_websocket, ensure_route_up, is_onion_url, require_tor, route_for,
};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// A listener on loopback that counts connections and hangs up on each.
async fn counting_listener() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&count);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            seen.fetch_add(1, Ordering::SeqCst);
            drop(stream);
        }
    });
    (port, count)
}

/// A loopback port nothing listens on.
async fn closed_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

async fn read_head(stream: &mut TcpStream) -> String {
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buf).await.unwrap();
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    String::from_utf8_lossy(&head).into_owned()
}

/// A tiny origin server: `/start` sets a cookie and redirects to `/end`, which answers with the request head.
async fn origin() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let head = read_head(&mut stream).await;
                let response = if head.starts_with("GET /start") {
                    "HTTP/1.1 302 Found\r\nlocation: /end\r\nset-cookie: seen=1\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                        .to_owned()
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{head}",
                        head.len()
                    )
                };
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    port
}

#[test]
fn egress_routes_from_env() {
    let settings = Settings::from_vars([(
        "HEIMDALL_EGRESS__ROUTES",
        r#"{"direct":{}, "tor":{"proxy":"socks5h://tor:9050"}}"#,
    )])
    .unwrap();
    assert_eq!(route_for(&settings, "tor").unwrap(), ResolvedRoute::new("tor", Some("socks5h://tor:9050")));
    assert_eq!(route_for(&settings, "direct").unwrap().proxy, None);
}

#[test]
fn unknown_route_is_not_configured() {
    let err = route_for(&Settings::default(), "vpn").unwrap_err();
    assert_eq!(err.class, ErrorClass::NotConfigured);
    assert_eq!(err.message, "egress route 'vpn' is not configured");
}

#[tokio::test]
async fn nfr009_route_down_fails_closed() {
    // Nothing listens on the port: the route is down, so the adapter must not run at all.
    let proxy = format!("socks5://127.0.0.1:{}", closed_port().await);
    let err =
        ensure_route_up(&ResolvedRoute::new("vpn", Some(&proxy)), ROUTE_CHECK_TIMEOUT).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::SourceUnavailable);
    assert_eq!(err.message, "egress route vpn down");
    assert!(err.class.retryable());
}

#[tokio::test]
async fn nfr009_route_up_when_the_proxy_accepts_connections() {
    let (port, connections) = counting_listener().await;
    let proxy = format!("http://127.0.0.1:{port}");
    ensure_route_up(&ResolvedRoute::new("vpn", Some(&proxy)), ROUTE_CHECK_TIMEOUT).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn nfr009_route_without_host_or_port_is_not_configured() {
    for proxy in ["http://hostonly", "tor:9050", "http://host:0", "http://host:notaport"] {
        let err =
            ensure_route_up(&ResolvedRoute::new("vpn", Some(proxy)), ROUTE_CHECK_TIMEOUT).await.unwrap_err();
        assert_eq!(err.class, ErrorClass::NotConfigured, "{proxy}");
        assert_eq!(err.message, "egress route vpn: proxy URL needs host and port");
    }
}

#[tokio::test]
async fn direct_route_is_always_up() {
    ensure_route_up(&ResolvedRoute::new("direct", None), ROUTE_CHECK_TIMEOUT).await.unwrap();
}

#[tokio::test]
async fn nfr009_client_sends_traffic_only_to_the_route_proxy() {
    // A fake proxy on loopback counts connections and hangs up. The request must go to it and
    // fail; the origin it asks for is a second listener that must never see a connection.
    for scheme in ["socks5", "socks5h", "http"] {
        let (proxy_port, proxy_connections) = counting_listener().await;
        let (origin_port, origin_connections) = counting_listener().await;
        let route = ResolvedRoute::new("vpn", Some(&format!("{scheme}://127.0.0.1:{proxy_port}")));
        let client = build_http_client(&route, &HttpClientOptions::default()).unwrap();
        let result = client.get(format!("http://127.0.0.1:{origin_port}/")).send().await;
        assert!(result.is_err(), "{scheme}: the proxy hung up, so the request can't succeed");
        assert!(proxy_connections.load(Ordering::SeqCst) >= 1, "{scheme}: nothing reached the proxy");
        assert_eq!(origin_connections.load(Ordering::SeqCst), 0, "{scheme}: connected around the proxy");
    }
}

#[tokio::test]
async fn nfr009_client_never_falls_back_to_direct_when_the_route_is_down() {
    // The socket guard of docs/08 §4: with the proxy down, the origin sees no connection at all.
    let (origin_port, origin_connections) = counting_listener().await;
    for scheme in ["socks5", "http"] {
        let route = ResolvedRoute::new("vpn", Some(&format!("{scheme}://127.0.0.1:{}", closed_port().await)));
        for client in [
            build_http_client(&route, &HttpClientOptions::default()).unwrap(),
            build_sdk_http_client(&route, Duration::from_secs(5)).unwrap(),
        ] {
            assert!(client.get(format!("http://127.0.0.1:{origin_port}/")).send().await.is_err());
        }
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(origin_connections.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn nfr009_socks5_route_resolves_names_at_the_proxy() {
    // httpx sends the host name to a SOCKS5 proxy for `socks5://` and `socks5h://` alike. A fake
    // proxy answers the greeting and reads the connect request: it must carry the name (address
    // type 3), not an address this machine resolved.
    for scheme in ["socks5", "socks5h"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let proxy = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut greeting = [0u8; 2];
            stream.read_exact(&mut greeting).await.unwrap();
            let mut methods = vec![0u8; usize::from(greeting[1])];
            stream.read_exact(&mut methods).await.unwrap();
            stream.write_all(&[5, 0]).await.unwrap();
            let mut request = [0u8; 5];
            stream.read_exact(&mut request).await.unwrap();
            let address_type = request[3];
            let mut name = vec![0u8; usize::from(request[4])];
            stream.read_exact(&mut name).await.unwrap();
            (address_type, String::from_utf8_lossy(&name).into_owned())
        });
        let route = ResolvedRoute::new("tor", Some(&format!("{scheme}://127.0.0.1:{port}")));
        let client = build_http_client(&route, &HttpClientOptions::default()).unwrap();
        assert!(client.get("http://origin.invalid/").send().await.is_err());
        let (address_type, name) = proxy.await.unwrap();
        assert_eq!((address_type, name.as_str()), (3, "origin.invalid"), "{scheme}");
    }
}

#[tokio::test]
async fn direct_client_follows_redirects_with_the_default_user_agent() {
    let port = origin().await;
    let client =
        build_http_client(&ResolvedRoute::new("direct", None), &HttpClientOptions::default()).unwrap();
    let response = client.get(format!("http://127.0.0.1:{port}/start")).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let head = response.text().await.unwrap().to_lowercase();
    assert!(head.starts_with("get /end"), "{head}");
    assert!(head.contains(&format!("user-agent: {}", DEFAULT_USER_AGENT.to_lowercase())), "{head}");
}

#[tokio::test]
async fn client_keeps_cookies_for_its_lifetime_as_httpx_does() {
    let port = origin().await;
    let client =
        build_http_client(&ResolvedRoute::new("direct", None), &HttpClientOptions::default()).unwrap();
    // Set on the redirect, sent on the request that follows it and on later ones.
    let head =
        client.get(format!("http://127.0.0.1:{port}/start")).send().await.unwrap().text().await.unwrap();
    assert!(head.to_lowercase().contains("cookie: seen=1"), "{head}");
    let head = client.get(format!("http://127.0.0.1:{port}/end")).send().await.unwrap().text().await.unwrap();
    assert!(head.to_lowercase().contains("cookie: seen=1"), "{head}");
    // Another client starts without them.
    let other =
        build_http_client(&ResolvedRoute::new("direct", None), &HttpClientOptions::default()).unwrap();
    let head = other.get(format!("http://127.0.0.1:{port}/end")).send().await.unwrap().text().await.unwrap();
    assert!(!head.to_lowercase().contains("cookie:"), "{head}");
}

#[tokio::test]
async fn client_options_set_the_user_agent() {
    let port = origin().await;
    let options =
        HttpClientOptions { user_agent: "heimdall-test/1".to_owned(), ..HttpClientOptions::default() };
    let client = build_http_client(&ResolvedRoute::new("direct", None), &options).unwrap();
    let head = client.get(format!("http://127.0.0.1:{port}/end")).send().await.unwrap().text().await.unwrap();
    assert!(head.to_lowercase().contains("user-agent: heimdall-test/1"), "{head}");
}

#[tokio::test]
async fn sdk_client_does_not_follow_redirects() {
    let port = origin().await;
    let client = build_sdk_http_client(&ResolvedRoute::new("direct", None), Duration::from_secs(5)).unwrap();
    let response = client.get(format!("http://127.0.0.1:{port}/start")).send().await.unwrap();
    assert_eq!(response.status(), 302);
}

#[test]
fn nfr009_client_refuses_a_proxy_url_it_cannot_use_without_repeating_it() {
    // A client built without its proxy would connect directly, so there is no client at all.
    for proxy in ["ftp://user:made-up-password@host:21", "socks4://host:1080", "tor:9050", "host", ""] {
        let route = ResolvedRoute::new("vpn", Some(proxy));
        for result in [
            build_http_client(&route, &HttpClientOptions::default()),
            build_sdk_http_client(&route, Duration::from_secs(5)),
        ] {
            let err = result.unwrap_err();
            assert_eq!(err.class, ErrorClass::NotConfigured, "{proxy}");
            assert_eq!(err.message, "egress route vpn: unsupported proxy URL");
        }
    }
}

#[tokio::test]
async fn nfr009_client_takes_the_proxy_schemes_in_any_case() {
    let (proxy_port, proxy_connections) = counting_listener().await;
    let (origin_port, origin_connections) = counting_listener().await;
    let route = ResolvedRoute::new("vpn", Some(&format!("  SOCKS5://127.0.0.1:{proxy_port}")));
    let client = build_http_client(&route, &HttpClientOptions::default()).unwrap();
    assert!(client.get(format!("http://127.0.0.1:{origin_port}/")).send().await.is_err());
    assert!(proxy_connections.load(Ordering::SeqCst) >= 1);
    assert_eq!(origin_connections.load(Ordering::SeqCst), 0);
}

// ---- egress → Playwright (06 §2) ----

#[test]
fn nfr009_direct_route_has_no_proxy_and_blocks_webrtc_leaks() {
    let opts =
        browser_launch_options(&ResolvedRoute::new("direct", None), &BrowserSettings::default()).unwrap();
    assert_eq!(opts.proxy, None);
    assert!(BROWSER_ARGS.contains(&"--force-webrtc-ip-handling-policy=disable_non_proxied_udp"));
    assert!(BROWSER_ARGS.contains(&"--disable-blink-features=AutomationControlled")); // ADR-0014
    assert_eq!(opts.args, BROWSER_ARGS);
    assert_eq!((opts.locale.as_str(), opts.timezone_id.as_str()), ("en-US", "UTC"));
    assert!(opts.chromium_sandbox && !opts.headless);
    assert!(!serde_json::to_value(&opts).unwrap().as_object().unwrap().contains_key("proxy"));
}

#[test]
fn nfr009_proxy_routes_and_exit_locale() {
    let vpn = ResolvedRoute {
        locale: Some("de-DE".to_owned()),
        timezone: Some("Europe/Berlin".to_owned()),
        ..ResolvedRoute::new("vpn", Some("http://user:pw@gluetun:8888"))
    };
    let opts = browser_launch_options(&vpn, &BrowserSettings::default()).unwrap();
    assert_eq!(
        opts.proxy,
        Some(BrowserProxy {
            server: "http://gluetun:8888".to_owned(),
            bypass: String::new(),
            username: Some("user".to_owned()),
            password: Some("pw".to_owned()),
        })
    );
    assert_eq!((opts.locale.as_str(), opts.timezone_id.as_str()), ("de-DE", "Europe/Berlin"));
    let tor = ResolvedRoute::new("tor", Some("socks5h://tor:9050"));
    let tor = browser_launch_options(&tor, &BrowserSettings::default()).unwrap();
    assert_eq!(
        serde_json::to_value(tor.proxy).unwrap(),
        serde_json::json!({ "server": "socks5://tor:9050", "bypass": "" })
    );
    assert_eq!(
        tor.args.last().map(String::as_str),
        Some("--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE tor")
    );
    assert_eq!(opts.args, BROWSER_ARGS);
}

// ---- onion services (TI-004, 06 §2) ----

const ONION: &str = "http://duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion/?q=1";

#[test]
fn ti004_only_a_socks_proxy_named_tor_is_the_tor_route() {
    for proxy in ["socks5h://tor:9050", "socks5://127.0.0.1:9050"] {
        require_tor(&ResolvedRoute::new("tor", Some(proxy))).unwrap();
    }
    for (label, proxy) in [
        ("tor", None),
        ("tor", Some("")),
        ("tor", Some("http://gluetun:8888")),
        ("vpn", Some("socks5h://tor:9050")),
        ("direct", None),
    ] {
        let err = require_tor(&ResolvedRoute::new(label, proxy)).unwrap_err();
        assert_eq!(err.class, ErrorClass::NotConfigured, "{label} {proxy:?}");
    }
}

#[test]
fn ti004_onion_addresses_are_refused_on_every_route_but_tor() {
    let tor = ResolvedRoute::new("tor", Some("socks5h://tor:9050"));
    let vpn = ResolvedRoute::new("vpn", Some("http://gluetun:8888"));
    check_url_on(&tor, ONION).unwrap();
    check_url_on(&vpn, "https://example.com/").unwrap();
    for url in [ONION, "https://user@WWW.Example.ONION.:8443/x"] {
        assert!(is_onion_url(url), "{url}");
        for refused in [check_public_url(url), check_url_on(&vpn, url)] {
            let err = refused.unwrap_err();
            assert_eq!(err.class, ErrorClass::InvalidInput);
            assert!(err.message.ends_with("it is reached over Tor only"), "{}", err.message);
        }
    }
    // Over Tor internal names stay refused, and a name that only mentions an onion isn't one.
    assert!(check_url_on(&tor, "http://redis:6379/").is_err());
    assert!(check_url_on(&tor, "http://127.0.0.1/").is_err());
    assert!(!is_onion_url("https://example.com/x.onion?u=http://a.onion"));
}

#[test]
fn unusable_browser_proxies_are_refused() {
    for proxy in ["socks5://u:p@host:1080", "ftp://host:21", "http://hostonly"] {
        let err = browser_launch_options(&ResolvedRoute::new("x", Some(proxy)), &BrowserSettings::default())
            .unwrap_err();
        assert_eq!(err.class, ErrorClass::NotConfigured, "{proxy}");
    }
}

// ---- URLs that point inside the platform (06 §8) ----

#[test]
fn check_public_url_refuses_internal_names_and_private_addresses() {
    for url in ["https://example.com/", "http://8.8.8.8/", "http://[2606:4700:4700::1111]/"] {
        check_public_url(url).unwrap();
    }
    for url in [
        "http://redis:6379/",
        "http://localhost/",
        "http://db.internal/",
        "http://127.0.0.1/",
        "http://10.0.0.5/",
        "http://169.254.169.254/",
        "http://[::1]/",
        "http://[fd12:3456::1]/",
        "not a url",
    ] {
        assert_eq!(check_public_url(url).unwrap_err().class, ErrorClass::InvalidInput, "{url}");
    }
}

#[test]
fn check_public_url_answers_for_the_address_an_ipv4_mapped_one_holds() {
    // Python 3.12.13 and 3.13 (checked against both on generated URLs): `::ffff:a.b.c.d` is public
    // exactly when `a.b.c.d` is. Older 3.12 releases refused them all.
    assert!(check_public_url("http://[::ffff:8.8.8.8]/").is_ok());
    assert!(check_public_url("http://[::FFFF:808:808]/").is_ok());
    for url in [
        "http://[::ffff:10.0.0.1]/",
        "http://[::ffff:127.0.0.1]/",
        "http://[::ffff:169.254.169.254]/",
        "http://[::ffff:100.64.0.1]/",
        "http://[::ffff:c0a8:101]/",
    ] {
        let err = check_public_url(url).unwrap_err();
        assert!(err.message.starts_with("refusing non-public address ::ffff:"), "{}", err.message);
    }
}

/// Answers one opening request with `answer`, `{accept}` in it replaced by the key's proof, and sends a
/// text frame after it. Returns the port and the request's head.
async fn websocket_origin(answer: &'static str) -> (u16, tokio::task::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let head = read_head(&mut stream).await;
        let key = head.lines().find_map(|l| l.strip_prefix("sec-websocket-key: ")).unwrap();
        let accept = heimdall_egress::tungstenite::handshake::derive_accept_key(key.as_bytes());
        stream.write_all(answer.replace("{accept}", &accept).as_bytes()).await.unwrap();
        let _ = stream.write_all(b"\x81\x05hello").await;
        // Until the client hangs up.
        let _ = stream.read(&mut [0u8; 64]).await;
        head
    });
    (port, served)
}

const SWITCHING: &str = "HTTP/1.1 101 Switching Protocols\r\nconnection: upgrade\r\nupgrade: websocket\r\nsec-websocket-accept: {accept}\r\n\r\n";

async fn open_websocket(
    route: &ResolvedRoute,
    port: u16,
) -> Result<heimdall_egress::WebSocket, AdapterError> {
    let headers = HeaderMap::from_iter([(AUTHORIZATION, HeaderValue::from_static("Bearer k-1"))]);
    let url = format!("ws://127.0.0.1:{port}/stream?key=k-2");
    connect_websocket(route, &url, headers, Duration::from_secs(5), 1024).await
}

#[tokio::test]
async fn a_websocket_opens_with_the_headers_given() {
    let (port, served) = websocket_origin(SWITCHING).await;
    let mut socket = open_websocket(&ResolvedRoute::new("direct", None), port).await.unwrap();
    assert_eq!(socket.next().await.unwrap().unwrap().to_text().unwrap(), "hello");
    drop(socket);
    let head = served.await.unwrap();
    assert!(head.starts_with("GET /stream?key=k-2 HTTP/1.1\r\n"), "{head}");
    assert!(head.contains("authorization: Bearer k-1\r\n"), "{head}");
}

#[tokio::test]
async fn a_websocket_that_is_refused_says_why_without_the_address() {
    for (answer, class) in [
        ("HTTP/1.1 429 Too Many\r\nretry-after: 7\r\ncontent-length: 0\r\n\r\n", ErrorClass::RateLimited),
        ("HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\n\r\n", ErrorClass::Blocked),
        ("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n", ErrorClass::SourceUnavailable),
        // Not followed: the headers would go along.
        ("HTTP/1.1 302 Found\r\nlocation: /end\r\ncontent-length: 0\r\n\r\n", ErrorClass::SourceUnavailable),
        (
            "HTTP/1.1 101 Switching Protocols\r\nconnection: upgrade\r\nupgrade: websocket\r\nsec-websocket-accept: x\r\n\r\n",
            ErrorClass::SourceUnavailable,
        ),
    ] {
        let (port, _served) = websocket_origin(answer).await;
        let error = open_websocket(&ResolvedRoute::new("direct", None), port).await.unwrap_err();
        assert_eq!(error.class, class, "{answer}: {error}");
        assert!(!error.to_string().contains("k-2") && !error.to_string().contains("127.0.0.1"), "{error}");
        if class == ErrorClass::RateLimited {
            assert_eq!(error.retry_after, Some(Duration::from_secs(7)));
        }
    }
    let route = ResolvedRoute::new("direct", None);
    let error = connect_websocket(&route, "https://x/", HeaderMap::new(), Duration::from_secs(1), 1).await;
    assert_eq!(error.unwrap_err().class, ErrorClass::NotConfigured);
}

#[tokio::test]
async fn nfr009_a_websocket_goes_only_to_the_route_proxy() {
    for scheme in ["socks5", "http"] {
        let (proxy_port, proxy_connections) = counting_listener().await;
        let (origin_port, origin_connections) = counting_listener().await;
        for (port, reached) in [(proxy_port, 1), (closed_port().await, 0)] {
            let before = proxy_connections.load(Ordering::SeqCst);
            let route = ResolvedRoute::new("vpn", Some(&format!("{scheme}://127.0.0.1:{port}")));
            assert!(open_websocket(&route, origin_port).await.is_err());
            assert!(proxy_connections.load(Ordering::SeqCst) >= before + reached, "{scheme}");
        }
        assert_eq!(origin_connections.load(Ordering::SeqCst), 0, "{scheme}: connected around the proxy");
    }
}
