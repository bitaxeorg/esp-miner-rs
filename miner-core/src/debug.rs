//! The debug report a device publishes to the debug server, once for each version of it: what it
//! holds, and the HTTP request that carries it.
//!
//! Version 1 is the register dump (`regdump`): `{"version":1,"registers":<its document>}`.
//! Version 2 adds what the cores do while the chips mine (`activity`) and their registers
//! (`coredump`): `{"version":2,"registers":…,"activity":…,"cores":…}`, either `null` when the chain
//! did not come up. Version 3 adds the core registers read right after the hard reset:
//! `{"version":3,…,"coresReset":…}`, `null` when they could not be read. Version 4 adds which
//! bits of a nonce name the chip that found it (`nonce_probe`): `{"version":4,…,"nonceProbe":…}`,
//! `null` when the chain did not come up.

use alloc::{boxed::Box, string::String};
use core::fmt::Write;

use crate::{activity::Activity, coredump::CoreScan, nonce_probe::Probe, regdump::Dump};

/// The version of the report this firmware makes. A device that published an older one may
/// publish this one.
pub const REPORT_VERSION: u16 = 4;

/// Whether a device whose last published report is `published` (0 for none) may publish one.
pub fn due(published: u16) -> bool {
    published < REPORT_VERSION
}

/// A report: the register dump, the cores' activity, the core registers once the chips have mined
/// and right after the hard reset, and the nonce bits that name a chip.
pub struct Report {
    pub registers: Dump,
    pub activity: Option<Box<Activity>>,
    pub cores: Option<Box<CoreScan>>,
    pub cores_reset: Option<Box<CoreScan>>,
    pub nonce_probe: Option<Box<Probe>>,
}

impl Report {
    /// The report, a piece at a time.
    pub fn pieces(&self) -> Pieces<'_> {
        Pieces {
            report: self,
            stage: Stage::Head,
        }
    }

    /// The report's length in bytes.
    pub fn length(&self) -> usize {
        let mut piece = String::new();
        let mut length = 0;
        let mut pieces = self.pieces();
        while pieces.next_into(&mut piece) {
            length += piece.len();
            piece.clear();
        }
        length
    }
}

enum Stage<'a> {
    Head,
    Registers(crate::regdump::Pieces<'a>),
    Activity(Option<crate::activity::Pieces<'a>>),
    Cores(Option<crate::coredump::Pieces<'a>>),
    CoresReset(Option<crate::coredump::Pieces<'a>>),
    NonceProbe(Option<crate::nonce_probe::Pieces<'a>>),
    Done,
}

/// The pieces of a report, in order.
pub struct Pieces<'a> {
    report: &'a Report,
    stage: Stage<'a>,
}

impl Pieces<'_> {
    /// Appends the next piece to `out`; false once the report is whole.
    pub fn next_into(&mut self, out: &mut String) -> bool {
        let report = self.report;
        match &mut self.stage {
            Stage::Head => {
                let _ = write!(out, "{{\"version\":{REPORT_VERSION},\"registers\":");
                self.stage = Stage::Registers(report.registers.pieces());
            }
            Stage::Registers(pieces) => {
                if !pieces.next_into(out) {
                    out.push_str(",\"activity\":");
                    let pieces = report.activity.as_ref().map(|a| a.pieces());
                    if pieces.is_none() {
                        out.push_str("null");
                    }
                    self.stage = Stage::Activity(pieces);
                }
            }
            Stage::Activity(pieces) => {
                if !pieces.as_mut().is_some_and(|p| p.next_into(out)) {
                    out.push_str(",\"cores\":");
                    let pieces = report.cores.as_ref().map(|c| c.pieces());
                    if pieces.is_none() {
                        out.push_str("null");
                    }
                    self.stage = Stage::Cores(pieces);
                }
            }
            Stage::Cores(pieces) => {
                if !pieces.as_mut().is_some_and(|p| p.next_into(out)) {
                    out.push_str(",\"coresReset\":");
                    let pieces = report.cores_reset.as_ref().map(|c| c.pieces());
                    if pieces.is_none() {
                        out.push_str("null");
                    }
                    self.stage = Stage::CoresReset(pieces);
                }
            }
            Stage::CoresReset(pieces) => {
                if !pieces.as_mut().is_some_and(|p| p.next_into(out)) {
                    out.push_str(",\"nonceProbe\":");
                    let pieces = report.nonce_probe.as_ref().map(|p| p.pieces());
                    if pieces.is_none() {
                        out.push_str("null");
                    }
                    self.stage = Stage::NonceProbe(pieces);
                }
            }
            Stage::NonceProbe(pieces) => {
                if !pieces.as_mut().is_some_and(|p| p.next_into(out)) {
                    out.push('}');
                    self.stage = Stage::Done;
                }
            }
            Stage::Done => return false,
        }
        true
    }
}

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
pub use crate::http::status_code;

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
    fn the_report_wraps_its_members() {
        let report = Report {
            registers: crate::regdump::tests::dump(),
            activity: None,
            cores: None,
            cores_reset: None,
            nonce_probe: None,
        };
        let mut out = String::new();
        let mut pieces = report.pieces();
        while pieces.next_into(&mut out) {}
        assert_eq!(out.len(), report.length());
        assert!(out.starts_with("{\"version\":4,\"registers\":{\"format\":1,"));
        assert!(out.ends_with(
            ",\"activity\":null,\"cores\":null,\"coresReset\":null,\"nonceProbe\":null}"
        ));
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["version"], 4);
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
}
