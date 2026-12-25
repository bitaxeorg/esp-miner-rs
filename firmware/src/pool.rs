//! Pool session, Stratum V1, V2 (`sv2`) or DATUM (`datum`): owns the client, hands jobs to the
//! ASIC task and submits its shares.

#[cfg(feature = "datum")]
mod datum;
mod local;
mod sv2;
#[cfg(feature = "tls")]
pub(crate) mod tls;

use alloc::boxed::Box;
use core::{
    cell::Cell, convert::Infallible, fmt::Write, future::Future, net::Ipv4Addr, pin::Pin,
    str::FromStr,
};

use defmt::{info, warn};
use embassy_futures::select::{select, Either};
use embassy_net::{
    dns::{DnsQueryType, Error as DnsError},
    tcp::{ConnectError, TcpSocket},
    IpAddress, Stack,
};
use embassy_sync::{
    blocking_mutex::{raw::CriticalSectionRawMutex, Mutex},
    channel::Channel,
    signal::Signal,
};
use embassy_time::{Duration, Instant, Timer};
use heapless::Vec;
use heapless::{Deque, String};
use miner_core::{
    coinbase::coinbase_info,
    failover::{Choice, End, Failover},
    job::MiningJob,
    pool_config::PoolConfig,
    share::Share,
    units::network_difficulty,
};
use stratum_v1::{Client, Extensions, Message, VersionRolling};

use crate::{board, net, settings, status, system, wlog};

/// Jobs rolled from the pool work, ready for the chips.
pub static JOBS: Channel<CriticalSectionRawMutex, MiningJob, 2> = Channel::new();
/// Shares found by the chips, to submit.
pub static SHARES: Channel<CriticalSectionRawMutex, Share, 8> = Channel::new();
/// Signaled when the pool settings change: the session ends and the pool is chosen again.
pub static RECONNECT: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Signaled when the pool asks to drop the current work.
pub static CLEAN_JOBS: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Share difficulty set by the pool.
pub static POOL_DIFFICULTY: Mutex<CriticalSectionRawMutex, Cell<f64>> =
    Mutex::new(Cell::new(board::ASIC_DIFFICULTY as f64));
/// Version rolling mask allowed by the pool.
pub static VERSION_MASK: Mutex<CriticalSectionRawMutex, Cell<u32>> =
    Mutex::new(Cell::new(VERSION_MASK_REQUEST));

/// Version rolling mask asked to the pool, and enabled in the chips.
pub const VERSION_MASK_REQUEST: u32 = 0x1fff_e000;

/// The pool of the default settings.
pub const DEFAULT_URL: &str = "public-pool.io";
pub const DEFAULT_PORT: u16 = 21496;
pub const DEFAULT_USER: &str = "1HLQGxzAQWnLore3fWHc2W8UP1CgMv1GKQ.miner1";
/// The fallback pool of the default settings, on Testnet5: its user is a testnet address.
pub const DEFAULT_FALLBACK_URL: &str = "testnet5.p2poolv2.org";
pub const DEFAULT_FALLBACK_PORT: u16 = 3333;
pub const DEFAULT_FALLBACK_USER: &str = "n3BuLaHCwev9V9yzMYoUw9WKy2dNoB8Dps.miner1";
pub const DEFAULT_PASSWORD: &str = "x";
pub const DEFAULT_DIFFICULTY: u32 = 1000;
const CLIENT_NAME: &str = "esp-miner-rs";
/// The longest a check of the primary pool may take, while on the fallback.
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// How long to wait for the pool when there is nothing to do.
const IDLE_POLL: Duration = Duration::from_millis(10);
/// A silent pool connection is dropped after this long.
const SOCKET_TIMEOUT: Duration = Duration::from_secs(300);
/// A Stratum V1 session ends when its pool says nothing for this long before its first job,
const SETUP_SILENCE: Duration = Duration::from_secs(30);
/// or for this long after it.
const WORK_SILENCE: Duration = Duration::from_secs(180);
const SOCKET_KEEP_ALIVE: Duration = Duration::from_secs(60);

/// The Stratum V1 client, over TCP or TLS. A pool paying many addresses in its coinbase sends
/// job notifications of several KiB, so the line buffer is large and the client lives on the
/// heap, in the PSRAM's part of it when there is one.
type StratumClient<C> = Client<C, { 16 * 1024 }, 512>;

/// A Stratum client in PSRAM. It is built on the stack before it is moved there, 16 KiB and more
/// with its line buffer: in a frame of its own, so that the pool task's frame, under which a TLS
/// handshake and its certificate check run, does not keep them.
#[inline(never)]
fn new_client<C>(connection: Sniff<C>) -> alloc::boxed::Box<StratumClient<Sniff<C>>>
where
    C: embedded_io_async::Read + embedded_io_async::ReadReady + embedded_io_async::Write,
{
    crate::system::boxed_external(|| StratumClient::new(connection))
}

/// A pool session, until it ends.
type BoxedSession<'a> = Pin<Box<dyn Future<Output = Result<Infallible, SessionError>> + 'a>>;

pub(crate) enum SessionError {
    Dns(DnsError),
    NoAddress,
    /// The connection to the address the name gave failed.
    Connect(ConnectError, Ipv4Addr),
    Stratum(stratum_v1::Error),
    /// The user or password is longer than the client takes.
    Credentials,
    /// The pool settings changed.
    Reconfigured,
    Sv2(miner_core::sv2::Error),
    /// The Stratum V2 authority key isn't a base58 public key.
    AuthorityKey,
    /// The Stratum V2 pool requires an authority key, and has none.
    NoAuthorityKey,
    /// No time to check the Stratum V2 pool certificate against.
    NoTime,
    /// The pool asked to connect again.
    Reconnect,
    Datum(datum_client::client::Error),
    /// The Bitcoin node of a DATUM pool failed.
    Node(embedded_bitcoin_rpc::Error),
    /// DATUM needs PSRAM, and this module has none.
    NoPsram,
    /// This firmware is built without DATUM.
    #[cfg(not(feature = "datum"))]
    NoDatum,
    /// The DATUM pool key isn't 128 hex digits.
    DatumKey,
    /// A DATUM pool without a Bitcoin node.
    NoNode,
    #[cfg(feature = "tls")]
    Tls(embedded_tls::TlsError),
    /// TLS with the pool's certificate, and none in its settings.
    NoCertificate,
    /// A TLS pool, on a firmware without TLS.
    NoTls,
    /// A Stratum Local server broke the protocol, or the connection was lost: what went wrong.
    Local(&'static str),
    /// The Stratum Local server refused the session, and why.
    Refused(String<64>),
    /// The Stratum Local server rejected our credentials: do not retry until reconfigured.
    Unauthorized(String<64>),
    /// The Stratum Local payout address belongs to another chain than the server.
    NetworkMismatch,
    /// The Stratum Local payout address is not an address.
    PayoutAddress,
    /// The Stratum V1 pool said nothing for this many seconds.
    Silent(u64),
    /// The Stratum V1 pool refused a request of the session's setup: which, and why.
    SetupRefused(&'static str, String<48>),
}

impl SessionError {
    /// The server's name gave no address: its DNS lookup failed, or found none.
    pub(crate) fn is_name_lookup(&self) -> bool {
        matches!(self, Self::Dns(_) | Self::NoAddress)
    }
}

impl defmt::Format for SessionError {
    fn format(&self, fmt: defmt::Formatter) {
        match self {
            Self::Dns(e) => defmt::write!(fmt, "DNS error: {}", e),
            Self::NoAddress => defmt::write!(fmt, "the name has no IPv4 address"),
            Self::Connect(e, address) => defmt::write!(
                fmt,
                "connect error to {}: {}",
                defmt::Display2Format(address),
                e
            ),
            Self::Credentials => defmt::write!(fmt, "user or password too long"),
            Self::Reconfigured => defmt::write!(fmt, "pool settings changed"),
            Self::Stratum(e) => defmt::write!(fmt, "stratum error: {}", e),
            Self::Sv2(e) => defmt::write!(fmt, "stratum v2 error: {}", e),
            Self::AuthorityKey => defmt::write!(fmt, "invalid authority public key"),
            Self::NoAuthorityKey => {
                defmt::write!(fmt, "authentication required, no authority public key")
            }
            Self::NoTime => defmt::write!(fmt, "no time to check the pool certificate"),
            Self::Reconnect => defmt::write!(fmt, "the pool asked to reconnect"),
            Self::Datum(e) => defmt::write!(fmt, "DATUM error: {}", e),
            Self::Node(e) => defmt::write!(fmt, "Bitcoin node error: {}", e),
            Self::NoPsram => defmt::write!(fmt, "DATUM needs PSRAM"),
            #[cfg(not(feature = "datum"))]
            Self::NoDatum => defmt::write!(fmt, "DATUM is not built into this firmware"),
            Self::DatumKey => defmt::write!(fmt, "invalid DATUM pool key"),
            Self::NoNode => defmt::write!(fmt, "no Bitcoin node for DATUM"),
            #[cfg(feature = "tls")]
            Self::Tls(e) => defmt::write!(fmt, "TLS error: {}", e),
            Self::NoCertificate => defmt::write!(fmt, "no valid TLS certificate"),
            Self::NoTls => defmt::write!(fmt, "this firmware has no TLS"),
            Self::Local(what) => defmt::write!(fmt, "stratum local: {}", what),
            Self::Refused(why) => defmt::write!(fmt, "session refused: {}", why.as_str()),
            Self::Unauthorized(why) => defmt::write!(fmt, "session unauthorized: {}", why.as_str()),
            Self::NetworkMismatch => {
                defmt::write!(fmt, "payout address does not match the server's network")
            }
            Self::PayoutAddress => defmt::write!(fmt, "invalid payout address"),
            Self::Silent(s) => defmt::write!(fmt, "the pool said nothing for {} s", s),
            Self::SetupRefused(request, why) => {
                defmt::write!(fmt, "the pool refused {}: {}", request, why.as_str())
            }
        }
    }
}

impl core::fmt::Display for SessionError {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            Self::Dns(e) => write!(f, "DNS error: {e:?}"),
            Self::NoAddress => f.write_str("the name has no IPv4 address"),
            Self::Connect(e, address) => write!(f, "connect error to {address}: {e:?}"),
            Self::Stratum(e) => write!(f, "stratum error: {e:?}"),
            Self::Credentials => f.write_str("user or password too long"),
            Self::Reconfigured => f.write_str("pool settings changed"),
            Self::Sv2(e) => write!(f, "stratum v2 error: {e:?}"),
            Self::AuthorityKey => f.write_str("invalid authority public key"),
            Self::NoAuthorityKey => f.write_str("authentication required, no authority public key"),
            Self::NoTime => f.write_str("no time to check the pool certificate"),
            Self::Reconnect => f.write_str("the pool asked to reconnect"),
            Self::Datum(e) => write!(f, "DATUM error: {e:?}"),
            Self::Node(e) => write!(f, "Bitcoin node error: {e:?}"),
            Self::NoPsram => f.write_str("DATUM needs PSRAM"),
            #[cfg(not(feature = "datum"))]
            Self::NoDatum => f.write_str("DATUM is not built into this firmware"),
            Self::DatumKey => f.write_str("invalid DATUM pool key"),
            Self::NoNode => f.write_str("no Bitcoin node for DATUM"),
            #[cfg(feature = "tls")]
            Self::Tls(e) => write!(f, "TLS error: {e:?}"),
            Self::NoCertificate => f.write_str("no valid TLS certificate"),
            Self::NoTls => f.write_str("this firmware has no TLS"),
            Self::Local(what) => write!(f, "stratum local: {what}"),
            Self::Refused(why) => write!(f, "session refused: {why}"),
            Self::Unauthorized(why) => write!(f, "session unauthorized: {why}"),
            Self::NetworkMismatch => {
                f.write_str("payout address does not match the server's network")
            }
            Self::PayoutAddress => f.write_str("invalid payout address"),
            Self::Silent(s) => write!(f, "the pool said nothing for {s} s"),
            Self::SetupRefused(request, why) => write!(f, "the pool refused {request}: {why}"),
        }
    }
}

impl From<stratum_v1::Error> for SessionError {
    fn from(e: stratum_v1::Error) -> Self {
        Self::Stratum(e)
    }
}

/// The pools of the settings: whether the user asks for the fallback, the primary, and the
/// fallback when it is configured and not the primary.
fn configured_pools() -> (bool, Option<PoolConfig>, Option<PoolConfig>) {
    settings::with(|s| {
        let pool = |index: u16| {
            s.pools
                .get(usize::from(index))
                .and_then(|p| PoolConfig::parse(p))
        };
        let fallback = if s.secondary_pool_index == s.primary_pool_index {
            None
        } else {
            pool(s.secondary_pool_index)
        };
        (s.use_fallback_stratum, pool(s.primary_pool_index), fallback)
    })
}

/// Returns once the primary pool takes a TCP connection, checked every `every`.
async fn primary_answers(stack: Stack<'_>, pool: &PoolConfig, every: Duration) {
    let (mut rx, mut tx) = ([0; 64], [0; 64]);
    loop {
        Timer::after(every).await;
        let check = embassy_time::with_timeout(
            CHECK_TIMEOUT,
            open(stack, &mut rx, &mut tx, pool.host(), pool.effective_port()),
        )
        .await;
        if let Ok(Ok(mut socket)) = check {
            socket.abort();
            let _ = socket.flush().await;
            wlog!(
                Info,
                "pool",
                "primary pool {}:{} answers again",
                pool.host(),
                pool.effective_port()
            );
            return;
        }
    }
}

/// Records the time a share took from the chip's nonce to its submission.
fn record_process_time(share: &Share) {
    let ms = Instant::now().as_micros().saturating_sub(share.found_us) as f32 / 1000.0;
    status::update(|s| s.process_time_ms = Some(ms));
}

/// The hardware random number generator, random from the radio's noise while Wi-Fi runs.
pub(crate) struct HwRng(esp_hal::rng::Rng);

impl HwRng {
    pub(crate) fn new() -> Self {
        Self(esp_hal::rng::Rng::new())
    }
}

impl rand_core::RngCore for HwRng {
    fn next_u32(&mut self) -> u32 {
        self.0.random()
    }

    fn next_u64(&mut self) -> u64 {
        u64::from(self.0.random()) << 32 | u64::from(self.0.random())
    }

    fn fill_bytes(&mut self, dest: &mut [u8]) {
        self.0.read(dest);
    }

    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core::Error> {
        self.0.read(dest);
        Ok(())
    }
}

impl rand_core::CryptoRng for HwRng {}

/// Keeps a session with the pool of the settings open, reconnecting after any error: on the
/// primary pool, on the fallback once the primary failed (until the primary answers again), or
/// on the fallback alone when the user asks for it. `psram`, when the module has it, holds what
/// a DATUM session needs.
#[embassy_executor::task]
pub async fn pool_task(
    stack: Stack<'static>,
    rx_buf: &'static mut [u8; 1536],
    tx_buf: &'static mut [u8; 1536],
    mut psram: Option<&'static mut [u8]>,
) {
    let mut failover = Failover::new();
    // why the primary pool failed last
    let mut primary_error = String::<64>::new();
    let mut station = net::station_address();
    loop {
        net::station_up(&mut station).await;
        if RECONNECT.signaled() {
            RECONNECT.reset();
            failover.reset();
        }
        let (forced, primary, fallback) = configured_pools();
        let choice = failover.choose(forced, primary.is_some(), fallback.is_some());
        // the pool's settings slot, for its TLS certificate
        let slot = settings::with(|s| {
            usize::from(if choice.is_fallback() {
                s.secondary_pool_index
            } else {
                s.primary_pool_index
            })
        });
        let (pool, check) = match (choice, &primary, &fallback) {
            (Choice::Primary, Some(pool), _) => (pool, None),
            (Choice::Fallback { check_primary_ms }, _, Some(pool)) => (
                pool,
                check_primary_ms
                    .zip(primary.as_ref())
                    .map(|(ms, primary)| (Duration::from_millis(ms), primary)),
            ),
            _ if failover.refused() => {
                wlog!(
                    Error,
                    "pool",
                    "no pool left to mine on: waiting for new pool settings"
                );
                status::update(|s| s.pool_connected = false);
                RECONNECT.wait().await;
                failover.reset();
                continue;
            }
            _ => {
                wlog!(Error, "pool", "no pool configured");
                status::update(|s| s.pool_connected = false);
                let wait = failover.ended(Choice::Nothing, End::Failed, false);
                wait_or_reconfigured(&mut failover, wait).await;
                continue;
            }
        };
        status::update(|s| {
            s.pool_url = String::try_from(pool.host()).unwrap_or_default();
            s.pool_port = pool.effective_port();
            s.pool_user = String::try_from(pool.user.as_str()).unwrap_or_default();
            s.using_fallback = choice.is_fallback();
            if choice.is_fallback() && !forced {
                let error = if primary_error.is_empty() {
                    "Pool unreachable"
                } else {
                    primary_error.as_str()
                };
                status::set_str(&mut s.primary_pool_error, error);
            } else {
                s.primary_pool_error.clear();
            }
        });
        // whether the session got going, for the failover: authorized, or a first job on
        // Stratum V1
        let mut authorized = false;
        let (rx, tx) = (&mut rx_buf[..], &mut tx_buf[..]);
        // Each kind of session in PSRAM and polled through a trait object: its state leaves the
        // task's future, in the internal RAM the main stack would lose, and its frame is not
        // merged with the other kinds' into one, below which a TLS handshake overflowed the stack.
        let running: BoxedSession<'_> = if pool.is_datum() {
            #[cfg(feature = "datum")]
            let ended: BoxedSession<'_> = Box::into_pin(system::boxed_external(|| {
                datum::session(stack, pool, psram.as_deref_mut(), &mut authorized)
            }));
            #[cfg(not(feature = "datum"))]
            let ended: BoxedSession<'_> =
                Box::pin(async { Err::<Infallible, _>(SessionError::NoDatum) });
            ended
        } else if pool.is_sl() {
            Box::into_pin(system::boxed_external(|| {
                local::session(stack, rx, tx, pool, &mut authorized)
            }))
        } else if pool.is_sv2() {
            Box::into_pin(system::boxed_external(|| {
                sv2::session(stack, rx, tx, pool, &mut authorized)
            }))
        } else {
            Box::into_pin(system::boxed_external(|| {
                session(
                    stack,
                    rx,
                    tx,
                    pool,
                    slot,
                    psram.as_deref_mut(),
                    &mut authorized,
                )
            }))
        };
        let session = async {
            let Err(e) = running.await;
            e
        };
        let outcome = match check {
            Some((every, primary)) => {
                match select(session, primary_answers(stack, primary, every)).await {
                    Either::First(e) => Err(e),
                    Either::Second(()) => Ok(()),
                }
            }
            None => Err(session.await),
        };
        let end = match &outcome {
            Ok(()) => End::PrimaryBack,
            Err(e) => {
                wlog!(Error, "pool", "session ended: {}", e);
                if matches!(e, SessionError::Unauthorized(_)) {
                    // not tried again with the same credentials
                    End::Refused
                } else if authorized {
                    End::HadWork
                } else {
                    End::Failed
                }
            }
        };
        if choice == Choice::Primary && matches!(end, End::Failed | End::Refused) {
            if let Err(e) = &outcome {
                primary_error.clear();
                let _ = write!(primary_error, "{e}");
            }
        }
        crate::system::set_psram_in_use(false);
        status::update(|s| {
            s.pool_connected = false;
            s.pool_banner.clear();
            s.share_batch = 1;
        });
        // jobs and shares of the old session are stale
        JOBS.clear();
        SHARES.clear();
        CLEAN_JOBS.signal(());
        if matches!(outcome, Err(SessionError::Reconfigured)) {
            failover.reset();
            continue;
        }
        let wait = failover.ended(choice, end, fallback.is_some());
        if wait > 0 {
            wait_or_reconfigured(&mut failover, wait).await;
        }
    }
}

/// Waits `ms`, or until the pool settings change.
async fn wait_or_reconfigured(failover: &mut Failover, ms: u64) {
    if let Either::Second(()) = select(Timer::after_millis(ms), RECONNECT.wait()).await {
        failover.reset();
    }
}

/// Resolves the pool host and opens a TCP connection to it.
async fn connect<'a>(
    stack: Stack<'a>,
    rx_buf: &'a mut [u8],
    tx_buf: &'a mut [u8],
    pool: &PoolConfig,
) -> Result<TcpSocket<'a>, SessionError> {
    wlog!(
        Info,
        "pool",
        "connecting to {}:{}",
        pool.host(),
        pool.effective_port()
    );
    let mut socket = open(stack, rx_buf, tx_buf, pool.host(), pool.effective_port()).await?;
    socket.set_keep_alive(Some(SOCKET_KEEP_ALIVE));
    info!("connected!");
    Ok(socket)
}

/// Resolves `host` and opens a TCP connection to it.
pub(crate) async fn open<'a>(
    stack: Stack<'a>,
    rx_buf: &'a mut [u8],
    tx_buf: &'a mut [u8],
    host: &str,
    port: u16,
) -> Result<TcpSocket<'a>, SessionError> {
    let address = match Ipv4Addr::from_str(host) {
        Ok(address) => address,
        Err(_) => stack
            .dns_query(host, DnsQueryType::A)
            .await
            .map_err(SessionError::Dns)?
            .iter()
            .find_map(|a| match a {
                IpAddress::Ipv4(a) => Some(*a),
                #[allow(unreachable_patterns)]
                _ => None,
            })
            .ok_or(SessionError::NoAddress)?,
    };
    let mut socket = TcpSocket::new(stack, rx_buf, tx_buf);
    socket.set_timeout(Some(SOCKET_TIMEOUT));
    socket
        .connect((address, port))
        .await
        .map_err(|e| SessionError::Connect(e, address))?;
    Ok(socket)
}

/// The `stratumCert` of pool slot `slot` in the settings: PEM certificates.
pub fn stored_certificate(slot: usize) -> alloc::string::String {
    settings::with(|s| {
        let mut pem = alloc::string::String::new();
        if let Some(json) = s.pools.get(slot) {
            for (key, value) in miner_core::json_read::members(json).flatten() {
                if miner_core::json_read::key_is(key, "stratumCert") {
                    let _ = miner_core::json_read::string_into(value, &mut pem);
                }
            }
        }
        pem
    })
}

/// The DER certificates of the `stratumCert` of pool slot `slot`.
fn stored_certificates(slot: usize) -> alloc::vec::Vec<alloc::vec::Vec<u8>> {
    miner_core::pem::certificates(&stored_certificate(slot))
}

/// Runs one session, until the connection fails, the client can't send, the pool refuses its
/// setup or stays silent. A pool message the client can't parse is dropped, and the session goes
/// on. `had_work` is set at the pool's first job. With `stratumTLS`, over TLS: checked against
/// the common certificate authorities (1), or the certificates of the pool's `stratumCert` (2,
/// from settings slot `slot`).
async fn session(
    stack: Stack<'_>,
    rx_buf: &mut [u8],
    tx_buf: &mut [u8],
    pool: &PoolConfig,
    slot: usize,
    psram: Option<&mut [u8]>,
    had_work: &mut bool,
) -> Result<Infallible, SessionError> {
    let user = String::<64>::try_from(pool.user.as_str()).map_err(|_| SessionError::Credentials)?;
    let password =
        String::<64>::try_from(pool.password.as_str()).map_err(|_| SessionError::Credentials)?;
    let credentials = (user, password);
    let custom = if pool.tls == 2 {
        let certs = stored_certificates(slot);
        if certs.is_empty() {
            return Err(SessionError::NoCertificate);
        }
        certs
    } else {
        alloc::vec::Vec::new()
    };
    if pool.tls != 0 && cfg!(not(feature = "tls")) {
        return Err(SessionError::NoTls);
    }
    let socket = connect(stack, rx_buf, tx_buf, pool).await?;
    if pool.tls == 0 {
        return run(new_client(Sniff::new(socket)), pool, &credentials, had_work).await;
    }
    #[cfg(feature = "tls")]
    {
        tls_session(socket, pool, &custom, psram, &credentials, had_work).await
    }
    #[cfg(not(feature = "tls"))]
    {
        let _ = (custom, psram);
        Err(SessionError::NoTls)
    }
}

/// The Stratum V1 session over TLS on `socket`, against the common roots or `custom` ones.
#[cfg(feature = "tls")]
async fn tls_session(
    socket: TcpSocket<'_>,
    pool: &PoolConfig,
    custom: &[alloc::vec::Vec<u8>],
    psram: Option<&mut [u8]>,
    credentials: &(String<64>, String<64>),
    had_work: &mut bool,
) -> Result<Infallible, SessionError> {
    let roots: alloc::vec::Vec<&[u8]> = if pool.tls == 2 {
        custom.iter().map(|c| c.as_slice()).collect()
    } else {
        tls::ROOTS.to_vec()
    };
    let socket = core::cell::RefCell::new(socket);
    let mut buffers = tls::Buffers::new(psram);
    let stream = tls::open(&socket, &mut buffers, pool.host(), &roots)
        .await
        .map_err(SessionError::Tls)?;
    wlog!(Info, "pool", "TLS session open");
    run(new_client(Sniff::new(stream)), pool, credentials, had_work).await
}

/// The reason of the last failed answer of the pool.
static LAST_ERROR: Mutex<CriticalSectionRawMutex, core::cell::RefCell<Option<String<48>>>> =
    Mutex::new(core::cell::RefCell::new(None));

/// When the pool last sent something.
static LAST_HEARD: Mutex<CriticalSectionRawMutex, Cell<Instant>> =
    Mutex::new(Cell::new(Instant::from_ticks(0)));

/// The setup request of a Stratum V1 session whose answer is awaited: each answer brings the
/// next request, so a failed answer during the setup is this one's.
#[derive(Clone, Copy, PartialEq)]
enum Setup {
    Configure,
    Subscribe,
    Authorize,
    Done,
}

impl Setup {
    fn after(self, msg: &Message) -> Self {
        match msg {
            Message::Configured => Self::Subscribe,
            Message::Connected => Self::Authorize,
            Message::Authorized => Self::Done,
            _ => self,
        }
    }

    fn request(self) -> &'static str {
        match self {
            Self::Configure => "mining.configure",
            Self::Subscribe => "mining.subscribe",
            Self::Authorize | Self::Done => "mining.authorize",
        }
    }
}

/// `bytes` in hexadecimal, for the lab's log lines.
#[cfg(feature = "lab")]
pub fn lab_hex(bytes: &[u8]) -> String<64> {
    let mut out = String::new();
    for b in bytes {
        let _ = core::fmt::Write::write_fmt(&mut out, format_args!("{b:02x}"));
    }
    out
}

/// The pool connection, its lines read on the way for what the Stratum client doesn't report:
/// the reason of a failed answer, and the pool's message for the user (its banner).
struct Sniff<C> {
    inner: C,
    line: Vec<u8, 512>,
    /// The line is longer than kept: it is skipped (job notifications, nothing looked for).
    overflow: bool,
}

impl<C> Sniff<C> {
    fn new(inner: C) -> Self {
        Self {
            inner,
            line: Vec::new(),
            overflow: false,
        }
    }

    fn see(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if b == b'\n' {
                if !self.overflow {
                    if let Ok(text) = core::str::from_utf8(&self.line) {
                        #[cfg(feature = "lab")]
                        wlog!(Info, "rx", "{}", text);
                        notice(text);
                    }
                }
                self.line.clear();
                self.overflow = false;
            } else if self.line.push(b).is_err() {
                self.overflow = true;
            }
        }
    }
}

fn notice(line: &str) {
    match miner_core::stratum_line::inspect(line) {
        Some(miner_core::stratum_line::Notice::Error(reason)) => {
            LAST_ERROR.lock(|e| *e.borrow_mut() = Some(reason));
        }
        Some(miner_core::stratum_line::Notice::ShowMessage(message)) => {
            wlog!(Info, "pool", "pool message: {}", message);
            status::update(|s| status::set_str(&mut s.pool_banner, &message));
        }
        Some(miner_core::stratum_line::Notice::VersionMask(mask)) => {
            if mask != VERSION_MASK_REQUEST {
                wlog!(Info, "pool", "version mask {:#010x} granted", mask);
            }
            VERSION_MASK.lock(|m| m.set(mask));
        }
        None => {}
    }
}

impl<C: embedded_io_async::ErrorType> embedded_io_async::ErrorType for Sniff<C> {
    type Error = C::Error;
}

impl<C: embedded_io_async::Read> embedded_io_async::Read for Sniff<C> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        let n = self.inner.read(buf).await?;
        if n > 0 {
            LAST_HEARD.lock(|h| h.set(Instant::now()));
        }
        self.see(&buf[..n]);
        Ok(n)
    }
}

impl<C: embedded_io_async::ReadReady> embedded_io_async::ReadReady for Sniff<C> {
    fn read_ready(&mut self) -> Result<bool, Self::Error> {
        self.inner.read_ready()
    }
}

impl<C: embedded_io_async::Write> embedded_io_async::Write for Sniff<C> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        self.inner.write(buf).await
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        self.inner.flush().await
    }
}

/// The Stratum V1 session over an open connection. It ends when the pool refuses `configure`,
/// `subscribe` or `authorize`, or says nothing for `SETUP_SILENCE` before its first job
/// (`had_work` then set) and `WORK_SILENCE` after it.
async fn run<
    C: embedded_io_async::Read + embedded_io_async::ReadReady + embedded_io_async::Write,
>(
    mut client: alloc::boxed::Box<StratumClient<C>>,
    pool: &PoolConfig,
    credentials: &(String<64>, String<64>),
    had_work: &mut bool,
) -> Result<Infallible, SessionError> {
    let mut setup = Setup::Configure;
    let mut authorized = false;
    let mut silence = SETUP_SILENCE;
    LAST_ERROR.lock(|e| *e.borrow_mut() = None);
    LAST_HEARD.lock(|h| h.set(Instant::now()));
    client.enable_software_rolling(false, true, false);
    // no version rolling until the pool grants a mask
    VERSION_MASK.lock(|m| m.set(0));
    client
        .send_configure(Extensions {
            version_rolling: Some(VersionRolling {
                mask: Some(VERSION_MASK_REQUEST),
                min_bit_count: Some(16),
            }),
            minimum_difficulty: (pool.suggested_difficulty > 0)
                .then_some(pool.suggested_difficulty),
            subscribe_extranonce: pool.extranonce_subscribe.then_some(()),
            info: None,
        })
        .await?;

    // when each share awaiting the pool's answer was submitted
    let mut submitted = Deque::<Instant, 16>::new();
    // the pool's difficulty when its current work came: a new difficulty applies to the work
    // that follows it
    let mut work_difficulty = POOL_DIFFICULTY.lock(Cell::get);
    loop {
        if RECONNECT.signaled() {
            RECONNECT.reset();
            return Err(SessionError::Reconfigured);
        }
        let mut busy = false;
        match client.poll_message().await {
            Ok(Some(msg)) => {
                busy = true;
                setup = setup.after(&msg);
                if matches!(msg, Message::Work { .. }) {
                    *had_work = true;
                    silence = WORK_SILENCE;
                }
                handle_message(
                    &mut client,
                    msg,
                    &mut authorized,
                    credentials,
                    &mut submitted,
                    &mut work_difficulty,
                    pool,
                )
                .await?;
            }
            Ok(None) => {}
            Err(stratum_v1::Error::Network) => return Err(stratum_v1::Error::Network.into()),
            Err(e) => {
                busy = true;
                warn!("pool message dropped: {}", e);
            }
        }
        if setup != Setup::Done {
            if let Some(why) = LAST_ERROR.lock(|e| e.borrow_mut().take()) {
                return Err(SessionError::SetupRefused(setup.request(), why));
            }
        }
        if LAST_HEARD.lock(Cell::get).elapsed() >= silence {
            return Err(SessionError::Silent(silence.as_secs()));
        }
        if authorized {
            while let Ok(share) = SHARES.try_receive() {
                busy = true;
                #[cfg(feature = "lab")]
                wlog!(
                    Info,
                    "pool",
                    "submit job {} en2 {} ntime {:08x} nonce {:08x} vb {:08x}",
                    share.job_id,
                    lab_hex(&share.extranonce2),
                    share.ntime,
                    share.nonce,
                    share.version_bits.unwrap_or(0)
                );
                client
                    .send_submit(stratum_v1::Share {
                        job_id: share.job_id.as_str().into(),
                        extranonce2: share.extranonce2.to_vec(),
                        ntime: share.ntime,
                        nonce: share.nonce,
                        version_bits: share.version_bits,
                    })
                    .await?;
                record_process_time(&share);
                if submitted.is_full() {
                    submitted.pop_front();
                }
                let _ = submitted.push_back(Instant::now());
                status::update(|s| s.submitted += 1);
            }
            while !JOBS.is_full() {
                match client.roll_job().await {
                    Ok(job) => {
                        busy = true;
                        let _ = JOBS.try_send(MiningJob::from_stratum_v1(
                            String::try_from(job.job_id.as_str()).unwrap_or_default(),
                            &job.extranonce2,
                            job.header.version,
                            job.header.prev_blockhash,
                            job.header.merkle_root,
                            job.header.ntime,
                            job.header.nbits,
                            VERSION_MASK.lock(Cell::get),
                            work_difficulty,
                        ));
                    }
                    // no work received yet
                    Err(stratum_v1::Error::NoWork) => break,
                    Err(e) => return Err(e.into()),
                }
            }
        }
        if !busy {
            if authorized {
                select(Timer::after(IDLE_POLL), SHARES.ready_to_receive()).await;
            } else {
                // shares wait for the authorization: waiting on them would not yield
                Timer::after(IDLE_POLL).await;
            }
        }
    }
}

async fn handle_message<
    C: embedded_io_async::Read + embedded_io_async::ReadReady + embedded_io_async::Write,
>(
    client: &mut StratumClient<C>,
    msg: Message,
    authorized: &mut bool,
    credentials: &(String<64>, String<64>),
    submitted: &mut Deque<Instant, 16>,
    work_difficulty: &mut f64,
    pool: &PoolConfig,
) -> Result<(), SessionError> {
    match msg {
        Message::Configured => client.send_connect(Some(CLIENT_NAME.into())).await?,
        Message::Connected => {
            client
                .send_authorize(credentials.0.as_str().into(), credentials.1.as_str().into())
                .await?
        }
        Message::Authorized => {
            *authorized = true;
            wlog!(Info, "pool", "authorized");
            // offered in `mining.configure` too, which most pools ignore
            if pool.suggested_difficulty > 0 {
                client
                    .send_suggest_difficulty(pool.suggested_difficulty)
                    .await?;
            }
            status::update(|s| {
                s.pool_connected = true;
                s.submitted = 0;
                s.accepted = 0;
                s.rejected = 0;
                s.rejected_reasons.clear();
                s.work_received = 0;
            });
        }
        Message::Share { accepted, rejected } => {
            let response_ms = submitted
                .pop_front()
                .map(|t| t.elapsed().as_micros() as f32 / 1000.0);
            let was_rejected = status::with(|s| rejected > s.rejected);
            if was_rejected {
                let reason = LAST_ERROR.lock(|e| e.borrow_mut().take());
                status::note_rejection(
                    reason
                        .as_deref()
                        .unwrap_or(miner_core::stratum_line::UNKNOWN),
                );
                wlog!(
                    Warn,
                    "pool",
                    "share rejected ({} accepted, {} rejected)",
                    accepted,
                    rejected
                );
            } else {
                wlog!(
                    Info,
                    "pool",
                    "share accepted ({} accepted, {} rejected)",
                    accepted,
                    rejected
                );
            }
            status::update(|s| {
                s.accepted = accepted;
                s.rejected = rejected;
                if let Some(ms) = response_ms {
                    s.response_time_ms = Some(ms);
                    s.response_time_min_ms = Some(s.response_time_min_ms.map_or(ms, |m| m.min(ms)));
                    s.response_time_max_ms = Some(s.response_time_max_ms.map_or(ms, |m| m.max(ms)));
                }
            });
        }
        Message::DifficultySuggestion { difficulty, result } => {
            if let Ok(true) = result {
                wlog!(Info, "pool", "suggested difficulty {} accepted", difficulty);
            } else {
                // the reason read on the way is the suggestion's, not a share's
                let reason = LAST_ERROR.lock(|e| e.borrow_mut().take());
                wlog!(
                    Info,
                    "pool",
                    "suggested difficulty {} not accepted: {}",
                    difficulty,
                    reason
                        .as_deref()
                        .unwrap_or(miner_core::stratum_line::UNKNOWN)
                );
            }
        }
        Message::VersionMask(mask) => VERSION_MASK.lock(|m| m.set(mask)),
        Message::Difficulty(diff) => {
            wlog!(Info, "pool", "difficulty {}", diff);
            POOL_DIFFICULTY.lock(|d| d.set(diff));
            status::update(|s| s.pool_difficulty = diff);
        }
        Message::Work { clean_jobs } => {
            *work_difficulty = POOL_DIFFICULTY.lock(Cell::get);
            if clean_jobs {
                // the new work is already in the client: the jobs rolled next use it
                JOBS.clear();
                CLEAN_JOBS.signal(());
            }
            let difficulty = client
                .work()
                .map_or(0.0, |work| network_difficulty(work.nbits));
            if let Some(work) = client.work() {
                crate::clock::follow_ntime(work.ntime);
                #[cfg(feature = "lab")]
                wlog!(
                    Info,
                    "pool",
                    "work job {} clean {} ntime {:08x} version {:08x} difficulty {}",
                    work.job_id,
                    clean_jobs,
                    work.ntime,
                    work.version,
                    *work_difficulty
                );
            }
            let coinbase = client.work().and_then(|work| {
                coinbase_info(
                    &work.coinb1,
                    &work.coinb2,
                    client.extranonce1().len(),
                    client.extranonce2_size(),
                    pool.payout_user(),
                )
            });
            status::update(|s| {
                s.work_received += 1;
                s.network_difficulty = difficulty;
                s.coinbase = coinbase;
            });
        }
    }
    Ok(())
}
