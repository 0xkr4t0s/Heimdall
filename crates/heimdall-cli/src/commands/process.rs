//! The long-running processes: `api`, `worker`, `collector`. Each stops on Ctrl-C or SIGTERM.

use heimdall_core::config::Settings;

use crate::{ApiArgs, CliError, Console};

/// `heimdall api`: the API on `host:port`. The client address is the socket's peer, as uvicorn ran
/// with `proxy_headers=False` (whether to trust a forwarded address is an open owner question).
pub async fn api(args: ApiArgs, console: &mut Console<'_>, settings: Settings) -> Result<u8, CliError> {
    if args.reload && !args.no_reload {
        console.echo_err("note: --reload is accepted but does nothing; rebuild and restart instead")?;
    }
    let address = format!("{}:{}", bracket_ipv6(&args.host), args.port);
    let listener = tokio::net::TcpListener::bind(&address)
        .await
        .map_err(|e| CliError::failed(format!("can't listen on {address}: {e}")))?;
    heimdall_api::run(settings, listener, heimdall_worker::worker::shutdown_signal())
        .await
        .map_err(CliError::failed)?;
    Ok(0)
}

/// `--host ::1` is an IPv6 address, which a socket address writes in brackets.
fn bracket_ipv6(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_owned() }
}

/// `heimdall worker --queue <queue>`.
pub async fn worker(queue: &str, settings: Settings) -> Result<u8, CliError> {
    heimdall_worker::worker::run(queue, settings).await.map_err(CliError::failed)?;
    Ok(0)
}

/// `heimdall collector`.
pub async fn collector(settings: Settings) -> Result<u8, CliError> {
    heimdall_collector::run_collector(settings, heimdall_worker::worker::shutdown_signal())
        .await
        .map_err(CliError::failed)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ipv6_host_is_bracketed() {
        assert_eq!(bracket_ipv6("127.0.0.1"), "127.0.0.1");
        assert_eq!(bracket_ipv6("::"), "[::]");
        assert_eq!(bracket_ipv6("[::1]"), "[::1]");
        assert_eq!(bracket_ipv6("localhost"), "localhost");
    }
}
