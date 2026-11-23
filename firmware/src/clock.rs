//! Wall-clock time, which a Stratum V2 handshake checks the pool's certificate against: from an
//! SNTP server when the settings ask for NTP (kept up by [`ntp_task`]), else from the ntime of the
//! pool's jobs, taken once an hour.

use core::cell::Cell;

use embassy_net::{
    dns::DnsQueryType,
    udp::{PacketMetadata, UdpSocket},
    IpAddress, Stack,
};
use embassy_sync::blocking_mutex::{raw::CriticalSectionRawMutex, Mutex};
use embassy_time::{with_timeout, Duration, Instant};
use miner_core::sntp;

use crate::wlog;

/// The NTP servers asked.
const SERVER: &str = "pool.ntp.org";
const ATTEMPTS: u32 = 3;
const TIMEOUT: Duration = Duration::from_secs(3);
/// A synchronization is used this long before the server is asked again.
const VALID: Duration = Duration::from_secs(6 * 3600);
/// How often the clock follows the pool's ntime, without NTP.
const NTIME_PERIOD: Duration = Duration::from_secs(3600);
/// How often [`ntp_task`] checks whether to synchronize.
const NTP_CHECK: Duration = Duration::from_secs(30);

/// The last synchronization: the Unix time at an instant, and whether an SNTP server gave it.
#[derive(Clone, Copy)]
struct Sync {
    time: u32,
    at: Instant,
    from_ntp: bool,
}

static SYNC: Mutex<CriticalSectionRawMutex, Cell<Option<Sync>>> = Mutex::new(Cell::new(None));

/// The Unix time, if it was ever synchronized.
pub fn unix_time() -> Option<u32> {
    let sync = SYNC.lock(Cell::get)?;
    Some(sync.time.wrapping_add(sync.at.elapsed().as_secs() as u32))
}

/// The ntime of a pool job: the clock follows it once an hour, unless NTP keeps it.
pub fn follow_ntime(ntime: u32) {
    if crate::settings::with(|s| s.use_ntp) {
        return;
    }
    SYNC.lock(|sync| {
        if sync.get().is_none_or(|s| s.at.elapsed() >= NTIME_PERIOD) {
            sync.set(Some(Sync {
                time: ntime,
                at: Instant::now(),
                from_ntp: false,
            }));
        }
    });
}

/// Keeps the clock synchronized with the SNTP server while the settings ask for NTP and the
/// station has an address.
#[embassy_executor::task]
pub async fn ntp_task(stack: Stack<'static>) {
    loop {
        embassy_time::Timer::after(NTP_CHECK).await;
        let wanted = crate::settings::with(|s| s.use_ntp);
        let stale = SYNC
            .lock(Cell::get)
            .is_none_or(|s| !s.from_ntp || s.at.elapsed() >= VALID);
        if wanted && stale && stack.config_v4().is_some() {
            synchronize(stack).await;
        }
    }
}

async fn synchronize(stack: Stack<'_>) -> Option<u32> {
    for _ in 0..ATTEMPTS {
        if let Some(time) = query(stack).await {
            SYNC.lock(|s| {
                s.set(Some(Sync {
                    time,
                    at: Instant::now(),
                    from_ntp: true,
                }))
            });
            wlog!(Info, "time", "synchronized with {}: {}", SERVER, time);
            return Some(time);
        }
    }
    wlog!(Warn, "time", "no answer from {}", SERVER);
    None
}

/// The Unix time, from a recent synchronization or else from the server; an old
/// synchronization when the server doesn't answer.
pub async fn now(stack: Stack<'_>) -> Option<u32> {
    if SYNC
        .lock(Cell::get)
        .is_some_and(|s| s.from_ntp && s.at.elapsed() < VALID)
    {
        return unix_time();
    }
    synchronize(stack).await.or_else(unix_time)
}

async fn query(stack: Stack<'_>) -> Option<u32> {
    let address = stack
        .dns_query(SERVER, DnsQueryType::A)
        .await
        .ok()?
        .iter()
        .find_map(|a| match a {
            IpAddress::Ipv4(a) => Some(*a),
            #[allow(unreachable_patterns)]
            _ => None,
        })?;
    let mut rx_meta = [PacketMetadata::EMPTY; 1];
    let mut tx_meta = [PacketMetadata::EMPTY; 1];
    let mut rx_buf = [0; sntp::PACKET_LEN];
    let mut tx_buf = [0; sntp::PACKET_LEN];
    let mut socket = UdpSocket::new(stack, &mut rx_meta, &mut rx_buf, &mut tx_meta, &mut tx_buf);
    socket.bind(0).ok()?;
    socket
        .send_to(&sntp::request(), (address, sntp::PORT))
        .await
        .ok()?;
    let mut answer = [0; sntp::PACKET_LEN];
    let (n, _) = with_timeout(TIMEOUT, socket.recv_from(&mut answer))
        .await
        .ok()?
        .ok()?;
    sntp::unix_time(&answer[..n])
}
