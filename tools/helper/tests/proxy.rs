//! NFR-013: the proxy of a sealed container (`images/proxy.rs`), run here as it is.
#![allow(clippy::unwrap_used)]

#[path = "../images/proxy.rs"]
mod proxy;

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

/// Starts the proxy with `hosts`; every address counts as public, because a test has only this
/// computer's.
fn start(hosts: &[String], reachable: fn(IpAddr) -> bool) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let hosts = hosts.to_vec();
    thread::spawn(move || proxy::serve(listener, hosts, reachable));
    address
}

/// A host that sends back what it gets, in capitals.
fn host() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.unwrap();
            let mut text = String::new();
            client.read_to_string(&mut text).unwrap();
            client.write_all(text.to_uppercase().as_bytes()).unwrap();
        }
    });
    port
}

fn ask(proxy: SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(proxy).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

#[test]
fn a_listed_host_is_reached_and_what_follows_the_request_arrives() {
    let port = host();
    let proxy = start(&[format!("LocalHost:{port}")], |_| true);
    let answer = ask(proxy, &format!("CONNECT localhost:{port} HTTP/1.1\r\nHost: x\r\n\r\nhello"));
    assert_eq!(answer, "HTTP/1.1 200 Connection Established\r\n\r\nHELLO");
}

#[test]
fn everything_else_is_refused() {
    let port = host();
    let proxy = start(&[format!("localhost:{port}")], |_| true);
    for request in [
        format!("CONNECT 127.0.0.1:{port} HTTP/1.1"),
        format!("CONNECT localhost:{} HTTP/1.1", port ^ 1),
        format!("CONNECT x.localhost:{port} HTTP/1.1"),
        format!("CONNECT localhost.:{port} HTTP/1.1"),
        format!("CONNECT localhost:{port}"),
        format!("CONNECT localhost:{port} x HTTP/1.1"),
        format!("GET http://localhost:{port}/ HTTP/1.1"),
        "GET / HTTP/1.1".to_owned(),
    ] {
        let answer = ask(proxy, &format!("{request}\r\nHost: localhost:{port}\r\n\r\n"));
        assert!(answer.starts_with("HTTP/1.1 403 "), "{request}: {answer}");
    }
    for request in ["CONNECT", "", &"x".repeat(9000)] {
        let answer = ask(proxy, request);
        assert!(!answer.contains(" 200 "), "{answer}");
    }
}

#[test]
fn a_listed_name_that_leads_to_this_computer_is_refused() {
    let port = host();
    let proxy = start(&[format!("localhost:{port}")], proxy::is_public);
    let answer = ask(proxy, &format!("CONNECT localhost:{port} HTTP/1.1\r\n\r\nhello"));
    assert!(answer.starts_with("HTTP/1.1 502 "), "{answer}");
}

#[test]
fn only_public_addresses_are_public() {
    for ip in ["1.1.1.1", "93.184.216.34", "172.32.0.1", "100.128.0.1", "2606:4700::1111"] {
        assert!(proxy::is_public(ip.parse().unwrap()), "{ip}");
    }
    for ip in [
        "0.0.0.0",
        "10.0.0.1",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.255",
        "192.0.0.8",
        "192.168.1.1",
        "198.18.0.1",
        "224.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::ffff:127.0.0.1",
        "::ffff:1.1.1.1",
        "64:ff9b::7f00:1",
        "2001:0:1::1",
        "2002:7f00:1::",
        "fc00::1",
        "fd12::1",
        "fe80::1",
        "ff02::1",
    ] {
        assert!(!proxy::is_public(ip.parse().unwrap()), "{ip}");
    }
}
