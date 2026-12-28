//! `gateway healthcheck`: the probe behind the production Compose healthcheck.
//!
//! It needs nothing beyond the gateway binary already in the image (no shell
//! HTTP client, no new packages): connect to the management listener on
//! loopback, ask for the anonymous discovery document (`INFO_PATH`) with the
//! configured management hostname, and succeed only on a `200` answer. That
//! proves the process is listening *and* routing the management hostname —
//! a bare TCP connect or a live PID 1 would not. Every failure (no config, no
//! listener, wrong status, timeout) is a non-zero exit; nothing operator
//! supplied is printed beyond which variable was unusable.

use crate::{config::var_name, naming::INFO_PATH};
use std::{
    io::{Read, Write},
    net::{IpAddr, SocketAddr, TcpStream},
    time::Duration,
};

/// Bounded so a hung gateway fails the probe instead of hanging it.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE: usize = 8192;

/// Resolve the probe target from the listener/host settings the gateway
/// itself would use: the separate management listener when one is set,
/// otherwise the main listener. An unspecified bind address is probed via
/// its loopback equivalent (the probe runs inside the same container).
pub fn target(
    listen: Option<&str>,
    management_listen: Option<&str>,
    management_host: Option<&str>,
    base_domain: Option<&str>,
) -> Result<(SocketAddr, String), String> {
    let raw = management_listen
        .filter(|v| !v.is_empty())
        .or(listen.filter(|v| !v.is_empty()))
        .unwrap_or("0.0.0.0:8080");
    let named = if management_listen.is_some_and(|v| !v.is_empty()) {
        "MANAGEMENT_LISTEN"
    } else {
        "LISTEN"
    };
    let addr: SocketAddr = raw
        .parse()
        .map_err(|_| format!("{} is not a socket address", var_name(named)))?;
    let addr = if addr.ip().is_unspecified() {
        let loopback: IpAddr = if addr.is_ipv6() {
            "::1".parse().expect("valid IPv6 loopback")
        } else {
            "127.0.0.1".parse().expect("valid IPv4 loopback")
        };
        SocketAddr::new(loopback, addr.port())
    } else {
        addr
    };
    let (host, _) = crate::config::addresses(management_host, base_domain)?;
    Ok((addr, host))
}

fn target_from_env() -> Result<(SocketAddr, String), String> {
    let get = |suffix: &str| std::env::var(var_name(suffix)).ok();
    target(
        get("LISTEN").as_deref(),
        get("MANAGEMENT_LISTEN").as_deref(),
        get("MANAGEMENT_HOST").as_deref(),
        get("BASE_DOMAIN").as_deref(),
    )
}

/// One bounded HTTP probe. `true` only when the peer answers `200` to
/// `GET INFO_PATH` for the management hostname within `timeout`.
pub fn probe(addr: SocketAddr, management_host: &str, timeout: Duration) -> bool {
    let mut stream = match TcpStream::connect_timeout(&addr, timeout) {
        Ok(s) => s,
        Err(_) => return false,
    };
    if stream.set_read_timeout(Some(timeout)).is_err()
        || stream.set_write_timeout(Some(timeout)).is_err()
    {
        return false;
    }
    let request = format!(
        "GET {INFO_PATH} HTTP/1.1\r\nHost: {management_host}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() >= MAX_RESPONSE || status_is_200(&buf) {
                    break;
                }
            }
            Err(_) => return false,
        }
    }
    status_is_200(&buf)
}

fn status_is_200(response: &[u8]) -> bool {
    let text = String::from_utf8_lossy(response);
    let mut parts = text.split_whitespace();
    matches!((parts.next(), parts.next()), (Some(_), Some("200")))
}

/// Run one probe against the environment-configured target.
pub fn run_from_env() -> Result<(), String> {
    let (addr, host) = target_from_env()?;
    if probe(addr, &host, PROBE_TIMEOUT) {
        Ok(())
    } else {
        Err("management listener did not answer the discovery request with 200".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn test_server(response: &'static [u8]) -> SocketAddr {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
        let addr = listener.local_addr().expect("local addr");
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.write_all(response);
            }
        });
        addr
    }

    #[test]
    fn target_prefers_management_listen_and_loopback_for_wildcard() {
        let (addr, host) = target(
            Some("0.0.0.0:8080"),
            Some("127.0.0.1:8081"),
            Some("Manage.Example.Test."),
            None,
        )
        .unwrap();
        assert_eq!(addr.port(), 8081);
        assert_eq!(host, "manage.example.test");

        let (addr, _) = target(
            Some("0.0.0.0:8080"),
            None,
            Some("manage.example.test"),
            None,
        )
        .unwrap();
        assert_eq!(addr, "127.0.0.1:8080".parse::<SocketAddr>().unwrap());
        let (addr, _) = target(
            Some("[::]:8080"),
            Some(""),
            Some("manage.example.test"),
            None,
        )
        .unwrap();
        assert_eq!(addr.ip().to_string(), "::1");
    }

    #[test]
    fn target_defaults_the_management_host_and_refuses_an_unusable_one() {
        for unset in [None, Some("")] {
            let (_, host) = target(None, None, unset, unset).unwrap();
            assert_eq!(host, crate::config::DEFAULT_MANAGEMENT_HOST);
            let (_, host) = target(None, None, unset, Some("example.test")).unwrap();
            assert_eq!(host, "cargopants.example.test");
        }
        assert!(target(None, None, Some("localhost"), None).is_err());
        assert!(target(Some("nope"), None, Some("manage.example.test"), None).is_err());
    }

    #[test]
    fn probe_true_only_on_200() {
        let ok = test_server(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
        assert!(probe(ok, "manage.example.test", Duration::from_secs(2)));
        let bad = test_server(b"HTTP/1.1 500 Internal Server Error\r\n\r\n");
        assert!(!probe(bad, "manage.example.test", Duration::from_secs(2)));
        let junk = test_server(b"hello\r\n");
        assert!(!probe(junk, "manage.example.test", Duration::from_secs(2)));
    }

    #[test]
    fn probe_false_when_nobody_listens() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("local addr");
        drop(listener);
        assert!(!probe(
            addr,
            "manage.example.test",
            Duration::from_millis(200)
        ));
    }

    #[test]
    fn probe_false_on_silence_within_timeout() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("local addr");
        thread::spawn(move || {
            if let Ok((_stream, _)) = listener.accept() {
                thread::sleep(Duration::from_secs(2));
            }
        });
        let start = std::time::Instant::now();
        assert!(!probe(
            addr,
            "manage.example.test",
            Duration::from_millis(150)
        ));
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
