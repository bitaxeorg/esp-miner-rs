//! Certificates in PEM: base64 blocks between `-----BEGIN CERTIFICATE-----` and
//! `-----END CERTIFICATE-----` lines.

use alloc::vec::Vec;

const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const END: &str = "-----END CERTIFICATE-----";

/// The DER certificates of `pem`, in order. A block whose base64 is invalid is left out.
pub fn certificates(pem: &str) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = pem;
    while let Some(start) = rest.find(BEGIN) {
        let after = &rest[start + BEGIN.len()..];
        let Some(end) = after.find(END) else {
            break;
        };
        if let Some(der) = base64(&after[..end]) {
            if !der.is_empty() {
                out.push(der);
            }
        }
        rest = &after[end + END.len()..];
    }
    out
}

/// The bytes of standard base64 `text`, whitespace ignored; `None` if it is not base64.
pub fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    let mut padding = 0;
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                padding += 1;
                continue;
            }
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            _ => return None,
        };
        if padding > 0 {
            // data after the padding
            return None;
        }
        acc = acc << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    (padding <= 2).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_of_rfc_4648_vectors() {
        for (text, bytes) in [
            ("", &b""[..]),
            ("Zg==", b"f"),
            ("Zm8=", b"fo"),
            ("Zm9v", b"foo"),
            ("Zm9vYg==", b"foob"),
            ("Zm9vYmE=", b"fooba"),
            ("Zm9vYmFy", b"foobar"),
            ("Zm9v\r\nYmFy", b"foobar"),
        ] {
            assert_eq!(base64(text).as_deref(), Some(bytes), "{text}");
        }
        assert_eq!(base64("Zm9v!"), None);
        assert_eq!(base64("Zg==Zg"), None);
    }

    #[test]
    fn certificates_of_a_chain() {
        let pem = "junk\n-----BEGIN CERTIFICATE-----\nMIIB\nAQ==\n-----END CERTIFICATE-----\n\
                   -----BEGIN CERTIFICATE-----\nZm9vYmFy\n-----END CERTIFICATE-----\n\
                   -----BEGIN CERTIFICATE-----\nnot base64!\n-----END CERTIFICATE-----\n";
        let certs = certificates(pem);
        assert_eq!(certs.len(), 2);
        assert_eq!(certs[0], [0x30, 0x82, 0x01, 0x01]);
        assert_eq!(certs[1], b"foobar");
        assert!(certificates("-----BEGIN CERTIFICATE-----\nZm9v").is_empty());
    }
}
