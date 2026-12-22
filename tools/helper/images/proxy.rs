//! The only way out of a sealed container (NFR-013). It runs in a container of its own, on the sealed
//! network and on one that reaches the internet, and passes TLS connections on to the hosts named on
//! its command line. Everything else is refused: other hosts, other ports, plain HTTP, and a listed name
//! that leads to a private address.
//!
//! It uses the standard library only, so `proxy.Dockerfile` builds it with a bare `rustc`. It never sees
//! what passes: the connection stays encrypted between the container and the host.
//!
//!     heimdall-proxy example.org:443 example.com:443

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

const PORT: u16 = 8080;
const CONNECTIONS: usize = 200;
const HEAD: usize = 8 * 1024;
const HEAD_TIME: Duration = Duration::from_secs(10);
const LAST_BYTES_TIME: Duration = Duration::from_secs(1);
const CONNECT_TIME: Duration = Duration::from_secs(10);
/// A connection on which nothing moves for this long is closed.
const IDLE: Duration = Duration::from_secs(15 * 60);

#[allow(dead_code)] // The helper's tests take this file in as a module.
fn main() -> io::Result<()> {
    let hosts = std::env::args().skip(1).collect();
    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT))?;
    // The helper waits for this line before it starts the sealed container.
    println!("ready");
    serve(listener, hosts, is_public)
}

/// Takes connections for ever. `reachable` says which addresses a listed name may lead to.
pub fn serve(listener: TcpListener, hosts: Vec<String>, reachable: fn(IpAddr) -> bool) -> io::Result<()> {
    let hosts: Arc<[String]> = hosts.into_iter().map(|h| h.to_ascii_lowercase()).collect();
    let open = Arc::new(AtomicUsize::new(0));
    for client in listener.incoming() {
        let Ok(mut client) = client else { continue };
        if open.fetch_add(1, Ordering::SeqCst) >= CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            let _ = answer(&mut client, "503 Service Unavailable");
            continue;
        }
        let (hosts, open_now) = (Arc::clone(&hosts), Arc::clone(&open));
        let started = thread::Builder::new().spawn(move || {
            let _ = handle(client, &hosts, reachable);
            open_now.fetch_sub(1, Ordering::SeqCst);
        });
        if started.is_err() {
            open.fetch_sub(1, Ordering::SeqCst);
        }
    }
    Ok(())
}

fn answer(client: &mut TcpStream, status: &str) -> io::Result<()> {
    let answer = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    client.write_all(answer.as_bytes())
}

/// Answers and lets the client finish. Closing a connection on which bytes still wait resets it, and
/// the client may then never see the answer.
fn refuse(mut client: TcpStream, status: &str) -> io::Result<()> {
    answer(&mut client, status)?;
    client.shutdown(Shutdown::Write)?;
    client.set_read_timeout(Some(LAST_BYTES_TIME))?;
    let mut rest = [0; HEAD];
    for _ in 0..8 {
        if client.read(&mut rest)? == 0 {
            break;
        }
    }
    Ok(())
}

fn handle(mut client: TcpStream, hosts: &[String], reachable: fn(IpAddr) -> bool) -> io::Result<()> {
    client.set_read_timeout(Some(HEAD_TIME))?;
    client.set_write_timeout(Some(HEAD_TIME))?;
    let Some(head) = head(&mut client)? else { return refuse(client, "400 Bad Request") };
    let Some(target) = target(&head) else { return refuse(client, "403 Forbidden") };
    if !hosts.contains(&target) {
        return refuse(client, "403 Forbidden");
    }
    let addresses = target.to_socket_addrs().map(|found| found.filter(|a| reachable(a.ip())).collect());
    let addresses: Vec<SocketAddr> = addresses.unwrap_or_default();
    let server = addresses.iter().find_map(|a| TcpStream::connect_timeout(a, CONNECT_TIME).ok());
    let Some(server) = server else { return refuse(client, "502 Bad Gateway") };
    client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
    for side in [&client, &server] {
        side.set_read_timeout(Some(IDLE))?;
        side.set_write_timeout(Some(IDLE))?;
    }
    let (from_server, to_client) = (server.try_clone()?, client.try_clone()?);
    let back = thread::Builder::new().spawn(move || pass(from_server, to_client))?;
    pass(client, server);
    let _ = back.join();
    Ok(())
}

/// Bytes one way until that side is done, which the other side is then told.
fn pass(mut from: TcpStream, mut to: TcpStream) {
    if io::copy(&mut from, &mut to).is_err() {
        // Neither direction is of use after an error or a long silence.
        let _ = from.shutdown(Shutdown::Both);
        let _ = to.shutdown(Shutdown::Both);
    } else {
        let _ = to.shutdown(Shutdown::Write);
    }
}

/// The request up to its empty line, read byte by byte so that nothing after it is lost. `None` when
/// it is too long or ends early.
fn head(client: &mut TcpStream) -> io::Result<Option<String>> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() == HEAD || client.read(&mut byte)? == 0 {
            return Ok(None);
        }
        head.push(byte[0]);
    }
    Ok(String::from_utf8(head).ok())
}

/// `host:port` of a `CONNECT` request, in lower case.
fn target(head: &str) -> Option<String> {
    let mut words = head.lines().next()?.split(' ');
    let (method, target, version) = (words.next()?, words.next()?, words.next()?);
    (method == "CONNECT" && version.starts_with("HTTP/1.") && words.next().is_none())
        .then(|| target.to_ascii_lowercase())
}

/// Whether an address is on the public internet, and not this computer, its networks or a cloud's
/// metadata service.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0
        || a >= 224
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (b == 18 || b == 19)))
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    // Global unicast only, without the ranges that carry an IPv4 address inside (6to4, Teredo).
    (s[0] & 0xe000) == 0x2000 && s[0] != 0x2002 && !(s[0] == 0x2001 && s[1] == 0)
}
