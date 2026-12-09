//! The debug report a device publishes to the debug server, once for each version of it: what it
//! holds, and the HTTP request that carries it.
//!
//! Version 1 is the register dump (`regdump`): `{"version":1,"registers":<its document>}`.

use alloc::string::String;
use core::fmt::Write;

/// The version of the report this firmware makes. A device that published an older one may
/// publish this one.
pub const REPORT_VERSION: u16 = 1;

/// Whether a device whose last published report is `published` (0 for none) may publish one.
pub fn due(published: u16) -> bool {
    published < REPORT_VERSION
}

/// The report before the register dump's document.
pub fn report_head(out: &mut String) {
    let _ = write!(out, "{{\"version\":{REPORT_VERSION},\"registers\":");
}

/// The report after the register dump's document.
pub const REPORT_TAIL: &str = "}";

/// The path reports are posted to.
pub const REPORTS_PATH: &str = "/v1/reports";

/// Where the debug server is: `https://host`, `http://host:port`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Server<'a> {
    pub tls: bool,
    pub host: &'a str,
    pub port: u16,
}

impl<'a> Server<'a> {
    /// The server of a URL without path, `http://` or `https://`, its port optional.
    pub fn parse(url: &'a str) -> Option<Self> {
        let (tls, rest) = if let Some(rest) = url.strip_prefix("https://") {
            (true, rest)
        } else {
            (false, url.strip_prefix("http://")?)
        };
        let rest = rest.trim_end_matches('/');
        let (host, port) = match rest.rsplit_once(':') {
            Some((host, port)) => (host, port.parse().ok()?),
            None => (rest, if tls { 443 } else { 80 }),
        };
        if host.is_empty() || host.contains('/') {
            return None;
        }
        Some(Self { tls, host, port })
    }
}

/// The head of the request posting a report of `length` bytes. It names nothing of the device.
pub fn request_head(server: &Server, length: usize, out: &mut String) {
    let _ = write!(
        out,
        "POST {REPORTS_PATH} HTTP/1.1\r\nHost: {}\r\nUser-Agent: esp-miner-rs\r\n\
         Content-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n",
        server.host
    );
}

/// The status code of an HTTP response's status line.
pub fn status_code(line: &[u8]) -> Option<u16> {
    let line = core::str::from_utf8(line).ok()?;
    let mut parts = line.split(' ');
    if !parts.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let code = parts.next()?;
    if code.len() != 3 {
        return None;
    }
    code.parse().ok()
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use super::*;

    #[test]
    fn each_version_is_published_once() {
        assert!(due(0));
        assert!(!due(REPORT_VERSION));
        assert!(!due(REPORT_VERSION + 1));
    }

    #[test]
    fn the_report_wraps_the_register_dump() {
        let mut out = String::new();
        report_head(&mut out);
        out.push_str("{\"format\":1}");
        out.push_str(REPORT_TAIL);
        assert_eq!(out, "{\"version\":1,\"registers\":{\"format\":1}}");
    }

    #[test]
    fn servers_are_read_from_their_url() {
        assert_eq!(
            Server::parse("https://esp-miner-rs-debug.nebula-miner.workers.dev"),
            Some(Server {
                tls: true,
                host: "esp-miner-rs-debug.nebula-miner.workers.dev",
                port: 443
            })
        );
        assert_eq!(
            Server::parse("http://10.0.2.2:8788/"),
            Some(Server {
                tls: false,
                host: "10.0.2.2",
                port: 8788
            })
        );
        assert_eq!(Server::parse("ftp://host"), None);
        assert_eq!(Server::parse("https://"), None);
        assert_eq!(Server::parse("https://host:port"), None);
        assert_eq!(Server::parse("https://host/v1"), None);
    }

    #[test]
    fn the_request_names_only_the_server() {
        let mut out = String::new();
        let server = Server::parse("https://debug.example").unwrap();
        request_head(&server, 1234, &mut out);
        assert_eq!(
            out,
            "POST /v1/reports HTTP/1.1\r\nHost: debug.example\r\nUser-Agent: esp-miner-rs\r\n\
             Content-Type: application/json\r\nContent-Length: 1234\r\nConnection: close\r\n\r\n"
        );
    }

    #[test]
    fn the_status_code_is_read_from_the_status_line() {
        assert_eq!(status_code(b"HTTP/1.1 201 Created"), Some(201));
        assert_eq!(status_code(b"HTTP/1.0 429 Too Many Requests"), Some(429));
        assert_eq!(status_code(b"HTTP/1.1 2010 Created"), None);
        assert_eq!(status_code(b"SSH-2.0-OpenSSH"), None);
        assert_eq!(status_code(b""), None);
    }
}
