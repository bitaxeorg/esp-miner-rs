//! The parts of an X.509 certificate (DER) a TLS chain is built from: issuer, subject and public
//! key.

/// Parts of a certificate, borrowed from its DER.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parts<'a> {
    /// The issuer's name, its whole encoding.
    pub issuer: &'a [u8],
    /// The subject's name, its whole encoding.
    pub subject: &'a [u8],
    /// The subject's public key: a SEC1 point, or a PKCS #1 RSA key.
    pub public_key: &'a [u8],
}

/// A DER element.
struct Element<'a> {
    tag: u8,
    content: &'a [u8],
    /// The data after it.
    rest: &'a [u8],
    /// Its whole encoding.
    whole: &'a [u8],
}

/// The DER element at the start of `data`.
fn element(data: &[u8]) -> Option<Element<'_>> {
    let (&tag, rest) = data.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first & 0x80 == 0 {
        (usize::from(first), rest)
    } else {
        let n = usize::from(first & 0x7f);
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        let len = rest[..n]
            .iter()
            .fold(0usize, |len, b| len << 8 | usize::from(*b));
        (len, &rest[n..])
    };
    if rest.len() < len {
        return None;
    }
    let header = data.len() - rest.len();
    Some(Element {
        tag,
        content: &rest[..len],
        rest: &rest[len..],
        whole: &data[..header + len],
    })
}

const SEQUENCE: u8 = 0x30;
const BIT_STRING: u8 = 0x03;
/// `[0]`, the version of a v2 or v3 certificate.
const VERSION: u8 = 0xa0;

/// The parts of the certificate `der`, `None` if it is not one.
pub fn parts(der: &[u8]) -> Option<Parts<'_>> {
    let certificate = element(der).filter(|e| e.tag == SEQUENCE)?;
    let tbs = element(certificate.content).filter(|e| e.tag == SEQUENCE)?;
    let first = element(tbs.content)?;
    let rest = if first.tag == VERSION {
        first.rest
    } else {
        tbs.content
    };
    let serial = element(rest)?;
    let algorithm = element(serial.rest)?;
    let issuer = element(algorithm.rest)?;
    let validity = element(issuer.rest)?;
    let subject = element(validity.rest)?;
    let key_info = element(subject.rest).filter(|e| e.tag == SEQUENCE)?;
    let key_algorithm = element(key_info.content)?;
    let key = element(key_algorithm.rest).filter(|e| e.tag == BIT_STRING)?;
    let (&unused, public_key) = key.content.split_first()?;
    (unused == 0).then_some(Parts {
        issuer: issuer.whole,
        subject: subject.whole,
        public_key,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISRG_X1: &[u8] = include_bytes!("../../firmware/certs/isrg-root-x1.der");
    const ISRG_X2: &[u8] = include_bytes!("../../firmware/certs/isrg-root-x2.der");
    const GTS_R1: &[u8] = include_bytes!("../../firmware/certs/gts-root-r1.der");

    #[test]
    fn roots_are_self_issued() {
        for der in [ISRG_X1, ISRG_X2, GTS_R1] {
            let p = parts(der).unwrap();
            assert_eq!(p.issuer, p.subject);
            assert_eq!(p.subject[0], SEQUENCE);
        }
        assert_ne!(
            parts(ISRG_X1).unwrap().subject,
            parts(ISRG_X2).unwrap().subject
        );
    }

    #[test]
    fn public_keys() {
        // P-384: an uncompressed point
        let x2 = parts(ISRG_X2).unwrap().public_key;
        assert_eq!((x2.len(), x2[0]), (97, 0x04));
        // RSA 4096: a PKCS #1 sequence of the modulus and the exponent
        let x1 = parts(ISRG_X1).unwrap().public_key;
        assert_eq!(x1[0], SEQUENCE);
        assert!(x1.len() > 512);
    }

    #[test]
    fn not_a_certificate() {
        assert_eq!(parts(b""), None);
        assert_eq!(parts(&[0x30, 0x03, 0x02, 0x01, 0x01]), None);
        assert_eq!(parts(&ISRG_X2[..100]), None);
    }
}
