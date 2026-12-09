//! What the device needs of HTTP/1.1 to download a file itself: an address taken apart, the GET
//! request for it, the head of the answer read a byte at a time (its status, length and
//! redirection, the other headers skipped however long), and where GitHub serves a release's
//! file.

use alloc::{string::String, vec::Vec};
use core::fmt::Write;

/// An absolute `http://` or `https://` address.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Url<'a> {
    pub tls: bool,
    pub host: &'a str,
    pub port: u16,
    /// The path and the query, `/` at least.
    pub target: &'a str,
}

impl<'a> Url<'a> {
    /// The parts of `url`; None for another scheme, user information, a host that is not a name
    /// or an IPv4 address, or a query without a path.
    pub fn parse(url: &'a str) -> Option<Self> {
        let (tls, rest) = if let Some(rest) = url.strip_prefix("https://") {
            (true, rest)
        } else {
            (false, url.strip_prefix("http://")?)
        };
        let rest = rest.split('#').next().unwrap_or(rest);
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, target) = rest.split_at(end);
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host, port.parse().ok()?),
            None => (authority, if tls { 443 } else { 80 }),
        };
        let host_ok = host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
        if host.is_empty() || !host_ok || target.starts_with('?') {
            return None;
        }
        if !target.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        let target = if target.is_empty() { "/" } else { target };
        Some(Self {
            tls,
            host,
            port,
            target,
        })
    }

    fn default_port(&self) -> bool {
        self.port == if self.tls { 443 } else { 80 }
    }
}

/// The GET request for `url`. It names nothing of the device but its firmware.
pub fn get_request(url: &Url, out: &mut String) {
    let _ = write!(out, "GET {} HTTP/1.1\r\nHost: {}", url.target, url.host);
    if !url.default_port() {
        let _ = write!(out, ":{}", url.port);
    }
    out.push_str("\r\nUser-Agent: esp-miner-rs\r\nAccept: */*\r\nConnection: close\r\n\r\n");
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

/// Whether `status` sends the client to the address of its `Location`.
pub fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// The bytes of a header line kept: a `Location` longer than that is refused, other headers
/// longer than that are skipped.
pub const LINE_MAX: usize = 4096;
/// The longest head read.
pub const HEAD_MAX: usize = 32 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HeadError {
    /// The first line is not an HTTP/1.x status line.
    NotHttp,
    /// The head goes on beyond [`HEAD_MAX`].
    TooLong,
    /// A `Location` longer than [`LINE_MAX`], or not text.
    BadLocation,
    /// A `Content-Length` that is not a number, or two that differ.
    BadLength,
}

/// The head of an HTTP response, taken a byte at a time.
#[derive(Debug, Default)]
pub struct Head {
    /// 0 until the status line is read.
    pub status: u16,
    pub content_length: Option<u64>,
    /// A `Transfer-Encoding` other than `identity`.
    pub chunked: bool,
    pub location: Option<String>,
    line: Vec<u8>,
    /// The current line is longer than what [`line`](Self::line) keeps.
    overflow: bool,
    read: usize,
}

impl Head {
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes the next byte of the response; `Ok(true)` once it ended the head, the body starting
    /// with the next one.
    pub fn push(&mut self, byte: u8) -> Result<bool, HeadError> {
        self.read += 1;
        if self.read > HEAD_MAX {
            return Err(HeadError::TooLong);
        }
        if byte != b'\n' {
            if self.line.len() < LINE_MAX {
                self.line.push(byte);
            } else {
                self.overflow = true;
            }
            return Ok(false);
        }
        let mut line = core::mem::take(&mut self.line);
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        let overflow = core::mem::replace(&mut self.overflow, false);
        let done = self.take_line(&line, overflow);
        line.clear();
        self.line = line;
        done
    }

    fn take_line(&mut self, line: &[u8], overflow: bool) -> Result<bool, HeadError> {
        if self.status == 0 {
            self.status = status_code(line)
                .filter(|_| !overflow)
                .ok_or(HeadError::NotHttp)?;
            return Ok(false);
        }
        if line.is_empty() {
            return Ok(true);
        }
        let Some(colon) = line.iter().position(|&b| b == b':') else {
            return Ok(false);
        };
        let (name, value) = (&line[..colon], line[colon + 1..].trim_ascii());
        if name.eq_ignore_ascii_case(b"location") {
            let location = core::str::from_utf8(value)
                .ok()
                .filter(|_| !overflow)
                .ok_or(HeadError::BadLocation)?;
            self.location = Some(location.into());
        } else if name.eq_ignore_ascii_case(b"content-length") {
            let length = core::str::from_utf8(value)
                .ok()
                .filter(|v| !overflow && !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|v| v.parse().ok())
                .ok_or(HeadError::BadLength)?;
            if self.content_length.is_some_and(|known| known != length) {
                return Err(HeadError::BadLength);
            }
            self.content_length = Some(length);
        } else if name.eq_ignore_ascii_case(b"transfer-encoding") {
            self.chunked = !value.eq_ignore_ascii_case(b"identity");
        }
        Ok(false)
    }
}

/// Where a redirection from `from` to `location` leads, written to `out`: an absolute address,
/// one without its scheme, or a path on the same server. False for a relative path.
pub fn resolve(from: &Url, location: &str, out: &mut String) -> bool {
    out.clear();
    if location.starts_with("https://") || location.starts_with("http://") {
        out.push_str(location);
    } else if location.starts_with("//") {
        out.push_str(if from.tls { "https:" } else { "http:" });
        out.push_str(location);
    } else if location.starts_with('/') {
        let _ = write!(
            out,
            "{}://{}",
            if from.tls { "https" } else { "http" },
            from.host
        );
        if !from.default_port() {
            let _ = write!(out, ":{}", from.port);
        }
        out.push_str(location);
    } else {
        return false;
    }
    true
}

/// Whether `tag` can name a release in an address: 1 to 32 letters, digits, `.`, `-`, `_` or
/// `+`, not starting with a `.`.
pub fn valid_tag(tag: &str) -> bool {
    (1..=32).contains(&tag.len())
        && !tag.starts_with('.')
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
}

/// The address where GitHub serves the file `asset` of the release `tag` of `repo`
/// (`owner/name`).
pub fn release_asset_url(repo: &str, tag: &str, asset: &str, out: &mut String) {
    out.clear();
    let _ = write!(
        out,
        "https://github.com/{repo}/releases/download/{tag}/{asset}"
    );
}

#[cfg(test)]
mod tests;
