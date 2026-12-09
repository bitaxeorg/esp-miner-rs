//! TLS 1.3 under a Stratum V1 session (`stratumTLS` 1 or 2). The server's certificate chain is
//! checked against root certificates: the common certificate authorities' (1), or those of the
//! pool's `stratumCert` (2); and its validity against the wall clock, once known. The server
//! name, unless the pool is given by address, is sent and must match the certificate.

use core::cell::RefCell;

use alloc::{boxed::Box, vec, vec::Vec};
use embassy_net::tcp::TcpSocket;
use embedded_io_async::{BufRead, ErrorType, Read, ReadReady, Write};
use embedded_tls::{
    pki::CertVerifier, Aes128GcmSha256, Certificate, CertificateEntryRef, CertificateRef,
    CertificateVerifyRef, CryptoProvider, CryptoRngCore, FlushPolicy, TlsCipherSuite, TlsClock,
    TlsConfig, TlsConnection, TlsContext, TlsError, TlsVerifier,
};

use miner_core::x509;

use super::HwRng;

/// Root certificates of the common certificate authorities.
pub const ROOTS: [&[u8]; 15] = [
    include_bytes!("../../certs/isrg-root-x1.der"),
    include_bytes!("../../certs/isrg-root-x2.der"),
    include_bytes!("../../certs/digicert-global-root-g2.der"),
    include_bytes!("../../certs/digicert-global-root-g3.der"),
    include_bytes!("../../certs/gts-root-r1.der"),
    include_bytes!("../../certs/gts-root-r3.der"),
    include_bytes!("../../certs/gts-root-r4.der"),
    include_bytes!("../../certs/amazon-root-ca-1.der"),
    include_bytes!("../../certs/amazon-root-ca-3.der"),
    include_bytes!("../../certs/usertrust-rsa.der"),
    include_bytes!("../../certs/usertrust-ecc.der"),
    include_bytes!("../../certs/globalsign-r3.der"),
    include_bytes!("../../certs/globalsign-ecc-r5.der"),
    include_bytes!("../../certs/godaddy-root-g2.der"),
    include_bytes!("../../certs/starfield-root-g2.der"),
];

/// The largest TLS record: 16 KiB of data and its overhead.
const READ_RECORD: usize = 16_640;
/// The records the miner sends: its messages are short.
const WRITE_RECORD: usize = 4096;
/// The memory a session's record buffers take.
pub const BUFFERS: usize = READ_RECORD + WRITE_RECORD;

/// The wall clock, for the certificates' validity.
struct WallClock;

impl TlsClock for WallClock {
    fn now() -> Option<u64> {
        crate::clock::unix_time().map(u64::from)
    }
}

/// Checks a chain from one root: its signatures, the certificates' validity and the server
/// name. It keeps nothing of the chains it is given.
type ChainVerifier<'a> = CertVerifier<'a, Aes128GcmSha256, WallClock, 16>;

type Transcript = <Aes128GcmSha256 as TlsCipherSuite>::Hash;

/// Checks the server's chain against the roots, then its handshake signature.
struct Verifier<'a> {
    roots: &'a [&'a [u8]],
    host: Option<heapless::String<64>>,
    /// The server's certificate, and the handshake transcript when it came.
    server: Vec<u8>,
    transcript: Option<Transcript>,
}

/// Where the server's chain meets a root: the index of the highest certificate to keep, and
/// the root that issued it. Up from the server's certificate while each one is issued by the
/// next of the chain, the first one whose issuer is a root; the certificates above it (a root
/// itself, or one cross-signed by another root) are left out.
fn anchor<'r>(chain: &[&[u8]], roots: &[&'r [u8]]) -> Option<(usize, &'r [u8])> {
    for (i, der) in chain.iter().enumerate() {
        let issuer = x509::parts(der)?.issuer;
        let root = roots
            .iter()
            .find(|root| x509::parts(root).is_some_and(|r| r.subject == issuer));
        if let Some(root) = root {
            return Some((i, root));
        }
        let next = chain.get(i + 1)?;
        if x509::parts(next)?.subject != issuer {
            return None;
        }
    }
    None
}

impl TlsVerifier<Aes128GcmSha256> for Verifier<'_> {
    fn set_hostname_verification(&mut self, hostname: &str) -> Result<(), TlsError> {
        self.host =
            Some(heapless::String::try_from(hostname).map_err(|_| TlsError::InsufficientSpace)?);
        Ok(())
    }

    fn verify_certificate(
        &mut self,
        transcript: &Transcript,
        cert: CertificateRef,
    ) -> Result<(), TlsError> {
        let chain: Vec<&[u8]> = cert
            .entries
            .iter()
            .filter_map(|entry| match entry {
                CertificateEntryRef::X509(der) => Some(*der),
                CertificateEntryRef::RawPublicKey(_) => None,
            })
            .collect();
        let (top, root) = anchor(&chain, self.roots).ok_or(TlsError::InvalidCertificate)?;
        let mut kept = CertificateRef::with_context(&[]);
        for der in &chain[..=top] {
            kept.add(CertificateEntryRef::X509(der))?;
        }
        let mut verifier = ChainVerifier::new(Certificate::X509(root));
        if let Some(host) = &self.host {
            verifier.set_hostname_verification(host)?;
        }
        verifier.verify_certificate(transcript, kept)?;
        self.server = chain[0].to_vec();
        self.transcript = Some(transcript.clone());
        Ok(())
    }

    fn verify_signature(&mut self, verify: CertificateVerifyRef) -> Result<(), TlsError> {
        use sha2::Digest;
        let transcript = self.transcript.take().ok_or(TlsError::InvalidCertificate)?;
        let mut message = Vec::with_capacity(64 + 34 + 32);
        message.resize(64, 0x20);
        message.extend_from_slice(b"TLS 1.3, server CertificateVerify\x00");
        message.extend_from_slice(&transcript.finalize());
        let key = x509::parts(&self.server)
            .ok_or(TlsError::DecodeError)?
            .public_key;
        if verify_signature(&message, key, &verify)? {
            Ok(())
        } else {
            Err(TlsError::InvalidSignature)
        }
    }
}

/// Whether `verify` signs `message` with `key`.
fn verify_signature(
    message: &[u8],
    key: &[u8],
    verify: &CertificateVerifyRef,
) -> Result<bool, TlsError> {
    use embedded_tls::SignatureScheme;
    macro_rules! ecdsa {
        ($curve:ident) => {{
            use $curve::ecdsa::{signature::Verifier, Signature, VerifyingKey};
            let key = VerifyingKey::from_sec1_bytes(key).map_err(|_| TlsError::DecodeError)?;
            let signature =
                Signature::from_der(verify.signature).map_err(|_| TlsError::DecodeError)?;
            key.verify(message, &signature).is_ok()
        }};
    }
    macro_rules! rsa_pss {
        ($hash:ty) => {{
            use rsa::{
                pkcs1::DecodeRsaPublicKey,
                pss::{Signature, VerifyingKey},
                signature::Verifier,
                RsaPublicKey,
            };
            let key = RsaPublicKey::from_pkcs1_der(key).map_err(|_| TlsError::DecodeError)?;
            let signature =
                Signature::try_from(verify.signature).map_err(|_| TlsError::DecodeError)?;
            VerifyingKey::<$hash>::from(key)
                .verify(message, &signature)
                .is_ok()
        }};
    }
    Ok(match verify.signature_scheme {
        SignatureScheme::EcdsaSecp256r1Sha256 => ecdsa!(p256),
        SignatureScheme::EcdsaSecp384r1Sha384 => ecdsa!(p384),
        SignatureScheme::RsaPssRsaeSha256 => rsa_pss!(sha2::Sha256),
        SignatureScheme::RsaPssRsaeSha384 => rsa_pss!(sha2::Sha384),
        SignatureScheme::RsaPssRsaeSha512 => rsa_pss!(sha2::Sha512),
        _ => return Err(TlsError::InvalidSignatureScheme),
    })
}

struct Provider<'a> {
    rng: HwRng,
    verifier: Verifier<'a>,
}

impl CryptoProvider for Provider<'_> {
    type CipherSuite = Aes128GcmSha256;
    // the miner does not authenticate itself
    type Signature = [u8; 0];

    fn rng(&mut self) -> impl CryptoRngCore {
        &mut self.rng
    }

    fn verifier(&mut self) -> Result<&mut impl TlsVerifier<Self::CipherSuite>, TlsError> {
        Ok(&mut self.verifier)
    }
}

/// The TCP socket, shared by the TLS layer and the readiness check of [`TlsStream`].
pub struct Shared<'s, 'a>(&'s RefCell<TcpSocket<'a>>);

impl ErrorType for Shared<'_, '_> {
    type Error = embassy_net::tcp::Error;
}

// The socket is borrowed again only by `TlsStream::read_ready`, which runs between the calls of
// the TLS layer, never during one.
#[allow(clippy::await_holding_refcell_ref)]
impl Read for Shared<'_, '_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        self.0.borrow_mut().read(buf).await
    }
}

#[allow(clippy::await_holding_refcell_ref)]
impl Write for Shared<'_, '_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        self.0.borrow_mut().write(buf).await
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.0.borrow_mut().flush().await
    }
}

/// The record buffers of a TLS session: in PSRAM when the module has it, else on the heap.
pub struct Buffers<'p>(Memory<'p>);

enum Memory<'p> {
    Psram(&'p mut [u8]),
    Heap(Box<[u8]>),
}

impl<'p> Buffers<'p> {
    pub fn new(psram: Option<&'p mut [u8]>) -> Self {
        Self(match psram {
            Some(memory) if memory.len() >= READ_RECORD + WRITE_RECORD => {
                Memory::Psram(&mut memory[..READ_RECORD + WRITE_RECORD])
            }
            _ => Memory::Heap(vec![0; READ_RECORD + WRITE_RECORD].into_boxed_slice()),
        })
    }

    /// The read and write buffers.
    fn split(&mut self) -> (&mut [u8], &mut [u8]) {
        let all: &mut [u8] = match &mut self.0 {
            Memory::Psram(memory) => memory,
            Memory::Heap(memory) => memory,
        };
        all.split_at_mut(READ_RECORD)
    }
}

/// A TLS connection the Stratum client can poll: readable once decrypted data is waiting or the
/// socket has received something; each write goes out at once.
pub struct TlsStream<'s, 'a> {
    tls: TlsConnection<'s, Shared<'s, 'a>, Aes128GcmSha256>,
    socket: &'s RefCell<TcpSocket<'a>>,
    /// The TLS layer holds decrypted data not read yet.
    pending: bool,
}

/// Opens TLS over `socket` to `host`, checking the server against `roots`.
pub async fn open<'s, 'a>(
    socket: &'s RefCell<TcpSocket<'a>>,
    buffers: &'s mut Buffers<'_>,
    host: &str,
    roots: &[&[u8]],
) -> Result<TlsStream<'s, 'a>, TlsError> {
    let (read, write) = buffers.split();
    let mut tls = TlsConnection::new(Shared(socket), read, write);
    tls.set_flush_policy(FlushPolicy::Relaxed);
    // a name, not an address: sent to the server, and checked against its certificate
    let named = host.parse::<core::net::IpAddr>().is_err();
    let config = if named {
        TlsConfig::new().with_server_name(host)
    } else {
        TlsConfig::new()
    };
    let mut provider = Box::new(Provider {
        rng: HwRng::new(),
        verifier: Verifier {
            roots,
            host: None,
            server: Vec::new(),
            transcript: None,
        },
    });
    tls.open(TlsContext::new(&config, &mut *provider)).await?;
    Ok(TlsStream {
        tls,
        socket,
        pending: false,
    })
}

impl ErrorType for TlsStream<'_, '_> {
    type Error = TlsError;
}

impl Read for TlsStream<'_, '_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        let data = self.tls.fill_buf().await?;
        let n = data.len().min(buf.len());
        buf[..n].copy_from_slice(&data[..n]);
        self.pending = data.len() > n;
        self.tls.consume(n);
        Ok(n)
    }
}

impl ReadReady for TlsStream<'_, '_> {
    fn read_ready(&mut self) -> Result<bool, Self::Error> {
        if self.pending {
            return Ok(true);
        }
        let mut socket = self
            .socket
            .try_borrow_mut()
            .map_err(|_| TlsError::InternalError)?;
        socket.read_ready().map_err(|_| TlsError::ConnectionClosed)
    }
}

impl Write for TlsStream<'_, '_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        let n = self.tls.write(buf).await?;
        // the Stratum client never flushes: each message goes out as it is written
        self.tls.flush().await?;
        Ok(n)
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.tls.flush().await
    }
}
