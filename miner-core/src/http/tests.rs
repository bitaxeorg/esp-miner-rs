use alloc::{format, string::String};

use super::*;

const ASSET: &str =
    "https://github.com/bitaxeorg/esp-miner-rs/releases/download/v0.3.0/esp-miner-rs-bitaxe-204.bin";

fn feed(head: &mut Head, bytes: &[u8]) -> Result<Option<usize>, HeadError> {
    for (i, &b) in bytes.iter().enumerate() {
        if head.push(b)? {
            return Ok(Some(i + 1));
        }
    }
    Ok(None)
}

#[test]
fn addresses_are_taken_apart() {
    assert_eq!(
        Url::parse(ASSET),
        Some(Url {
            tls: true,
            host: "github.com",
            port: 443,
            target: "/bitaxeorg/esp-miner-rs/releases/download/v0.3.0/esp-miner-rs-bitaxe-204.bin",
        })
    );
    assert_eq!(
        Url::parse("https://release-assets.githubusercontent.com/a/b?sp=r&sig=x%3D#frag"),
        Some(Url {
            tls: true,
            host: "release-assets.githubusercontent.com",
            port: 443,
            target: "/a/b?sp=r&sig=x%3D",
        })
    );
    assert_eq!(
        Url::parse("http://10.0.2.2:8080"),
        Some(Url {
            tls: false,
            host: "10.0.2.2",
            port: 8080,
            target: "/",
        })
    );
    assert_eq!(Url::parse("ftp://host/file"), None);
    assert_eq!(Url::parse("https://user@host/file"), None);
    assert_eq!(Url::parse("https:///file"), None);
    assert_eq!(Url::parse("https://host:port/file"), None);
    assert_eq!(Url::parse("https://host?query"), None);
    assert_eq!(Url::parse("https://host/a b"), None);
}

#[test]
fn the_request_names_the_server_and_the_target() {
    let mut out = String::new();
    get_request(&Url::parse(ASSET).unwrap(), &mut out);
    assert_eq!(
        out,
        "GET /bitaxeorg/esp-miner-rs/releases/download/v0.3.0/esp-miner-rs-bitaxe-204.bin HTTP/1.1\r\n\
         Host: github.com\r\nUser-Agent: esp-miner-rs\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    out.clear();
    get_request(&Url::parse("http://10.0.2.2:8080/x").unwrap(), &mut out);
    assert!(out.starts_with("GET /x HTTP/1.1\r\nHost: 10.0.2.2:8080\r\n"));
}

#[test]
fn a_redirection_keeps_its_location_and_skips_long_headers() {
    let location = format!(
        "https://release-assets.githubusercontent.com/github-production-release-asset/1/2?{}",
        "sig=abc&".repeat(160)
    );
    let policy = "a".repeat(LINE_MAX + 100);
    let response = format!(
        "HTTP/1.1 302 Found\r\nServer: GitHub.com\r\nContent-Security-Policy: {policy}\r\n\
         Location: {location}\r\nContent-Length: 0\r\n\r\nbody"
    );
    let mut head = Head::new();
    let end = feed(&mut head, response.as_bytes()).unwrap();
    assert_eq!(end, Some(response.len() - 4));
    assert_eq!(head.status, 302);
    assert!(is_redirect(head.status));
    assert_eq!(head.location.as_deref(), Some(location.as_str()));
    assert_eq!(head.content_length, Some(0));
}

#[test]
fn a_file_has_its_length() {
    let mut head = Head::new();
    let response = b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
                     content-length: 3746704\r\nContent-Length: 3746704\r\n\r\n";
    assert_eq!(feed(&mut head, response), Ok(Some(response.len())));
    assert_eq!(head.status, 200);
    assert_eq!(head.content_length, Some(3_746_704));
    assert!(!head.chunked && head.location.is_none());

    let mut chunked = Head::new();
    feed(
        &mut chunked,
        b"HTTP/1.1 200 OK\nTransfer-Encoding: chunked\n\n",
    )
    .unwrap();
    assert!(chunked.chunked);
}

#[test]
fn bad_heads_are_refused() {
    assert_eq!(
        feed(&mut Head::new(), b"SSH-2.0-OpenSSH\r\n"),
        Err(HeadError::NotHttp)
    );
    assert_eq!(
        feed(
            &mut Head::new(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nContent-Length: 13\r\n"
        ),
        Err(HeadError::BadLength)
    );
    assert_eq!(
        feed(
            &mut Head::new(),
            b"HTTP/1.1 200 OK\r\nContent-Length: +5\r\n"
        ),
        Err(HeadError::BadLength)
    );
    let long = format!(
        "HTTP/1.1 302 Found\r\nLocation: https://x/{}\r\n",
        "a".repeat(LINE_MAX)
    );
    assert_eq!(
        feed(&mut Head::new(), long.as_bytes()),
        Err(HeadError::BadLocation)
    );
    let endless = format!("HTTP/1.1 200 OK\r\n{}", "X-A: b\r\n".repeat(HEAD_MAX / 8));
    assert_eq!(
        feed(&mut Head::new(), endless.as_bytes()),
        Err(HeadError::TooLong)
    );
}

#[test]
fn redirections_are_resolved() {
    let from = Url::parse(ASSET).unwrap();
    let mut out = String::new();
    assert!(resolve(&from, "https://example.com/a?b", &mut out));
    assert_eq!(out, "https://example.com/a?b");
    assert!(resolve(&from, "//cdn.example.com/f", &mut out));
    assert_eq!(out, "https://cdn.example.com/f");
    assert!(resolve(&from, "/other/path", &mut out));
    assert_eq!(out, "https://github.com/other/path");
    let local = Url::parse("http://10.0.2.2:8080/x").unwrap();
    assert!(resolve(&local, "/y", &mut out));
    assert_eq!(out, "http://10.0.2.2:8080/y");
    assert!(!resolve(&from, "relative/path", &mut out));
}

#[test]
fn release_files_have_their_address() {
    assert!(valid_tag("v0.3.0"));
    assert!(valid_tag("0.3.0-rc.1+build_2"));
    assert!(!valid_tag(""));
    assert!(!valid_tag(".."));
    assert!(!valid_tag("v0.3.0/../x"));
    assert!(!valid_tag("v0.3.0?x"));
    assert!(!valid_tag(&"1".repeat(33)));
    let mut out = String::new();
    release_asset_url(
        "bitaxeorg/esp-miner-rs",
        "v0.3.0",
        "esp-miner-rs-bitaxe-204.bin",
        &mut out,
    );
    assert_eq!(out, ASSET);
}

#[test]
fn the_status_code_is_read_from_the_status_line() {
    assert_eq!(status_code(b"HTTP/1.1 201 Created"), Some(201));
    assert_eq!(status_code(b"HTTP/1.0 429 Too Many Requests"), Some(429));
    assert_eq!(status_code(b"HTTP/1.1 2010 Created"), None);
    assert_eq!(status_code(b"SSH-2.0-OpenSSH"), None);
    assert_eq!(status_code(b""), None);
}
