//! Stratum Local session, through `miner_core::stratum_local::Work`: the same role as the other
//! sessions, with the Stratum Local server of a Bitcoin node on the local network, over TCP (the
//! pool's TLS setting does not apply). The merkle roots of the jobs rolled for the chips are
//! hashed by the chip's SHA accelerator.

use alloc::boxed::Box;
use core::{convert::Infallible, fmt::Write as _};

use embassy_futures::select::{select3, Either3};
use embassy_net::{tcp::TcpSocket, Stack};
use embassy_time::{with_timeout, Duration, Instant, Timer};
use embedded_io_async::Write;
use esp_hal::sha::Sha256Context;
use heapless::String;
use miner_core::{
    address,
    pool_config::PoolConfig,
    stratum_local::{
        difficulty_from_target, network_matches, parse_job_id, Job, Work, MAX_USER_IDENTITY_LEN,
    },
    units::network_difficulty,
};
use stratum_local::{
    decode_frame, encode_frame, EncodeError, FrameBuffer, InFlightShares, RegisterRequest,
    RegisterStatus, ShareStatus, StratumMessage, TargetState, MAINNET_MAGIC, REGTEST_MAGIC,
    SIGNET_MAGIC, TESTNET4_MAGIC, TESTNET5_MAGIC,
};

use super::{
    connect, record_process_time, SessionError, CLEAN_JOBS, IDLE_POLL, JOBS, POOL_DIFFICULTY,
    RECONNECT, SHARES, VERSION_MASK, VERSION_MASK_REQUEST,
};
use crate::{status, system, wlog};

/// Longest frame taken from the server: a job carries the template's outputs and merkle path.
const FRAME_MAX: usize = 16 * 1024;
/// Longest frame sent: a share, with the miner's payout output and graffiti.
const OUT_MAX: usize = 1024;
/// How long the server has to answer the registration.
const REGISTER_TIMEOUT: Duration = Duration::from_secs(10);
/// Hashrate announced while the chips haven't said theirs yet, in hashes per second.
const DEFAULT_HASHRATE: f32 = 1.0e12;
/// Shares awaiting the server's answer, at most.
const IN_FLIGHT: usize = 16;

/// Runs one session, until the connection fails or the server breaks the protocol.
pub(super) async fn session(
    stack: Stack<'_>,
    rx_buf: &mut [u8],
    tx_buf: &mut [u8],
    pool: &PoolConfig,
    authorized: &mut bool,
) -> Result<Infallible, SessionError> {
    if pool.url.trim().starts_with("stratum-local+tls://") {
        return Err(SessionError::Local(
            "Stratum Local runs over TCP, without TLS",
        ));
    }
    if pool.user.len() > MAX_USER_IDENTITY_LEN {
        return Err(SessionError::Credentials);
    }
    let payout = match pool.payout_address.trim() {
        "" => None,
        address => Some(address::script_of(address).ok_or(SessionError::PayoutAddress)?),
    };
    let mut socket = connect(stack, rx_buf, tx_buf, pool).await?;
    let mut frames = system::boxed_external(FrameBuffer::<FRAME_MAX>::new);
    let mut out: Box<[u8; OUT_MAX]> = system::boxed_external(|| [0; OUT_MAX]);

    let expected_ghs = status::with(|s| s.expected_hashrate_ghs);
    let nominal = if expected_ghs > 0.0 {
        expected_ghs * 1.0e9
    } else {
        DEFAULT_HASHRATE
    } as u64;
    let mut agent = String::<96>::new();
    let _ = write!(
        agent,
        "esp-miner-rs/{} ({} {}; {})",
        env!("CARGO_PKG_VERSION"),
        env!("BOARD_TITLE"),
        env!("BOARD_VERSION"),
        crate::board::ASIC_MODEL
    );
    let register = StratumMessage::RegisterRequest(RegisterRequest {
        user_identity: &pool.user,
        user_agent: &agent,
        nominal_hash_rate: nominal,
    });
    send(&mut socket, &register, &mut out[..]).await?;
    with_timeout(REGISTER_TIMEOUT, frames.read_frame(&mut socket))
        .await
        .map_err(|_| SessionError::Local("no answer to the registration"))?
        .map_err(|_| SessionError::Local("connection lost"))?;
    let mut work = {
        let frame = frames.frame().unwrap_or_default();
        let Ok(StratumMessage::RegisterResponse(r)) = decode_frame(frame) else {
            return Err(SessionError::Local("no answer to the registration"));
        };
        if r.status != RegisterStatus::Accepted {
            let mut reason = String::new();
            status::set_str(&mut reason, r.reject_reason);
            return Err(if r.status == RegisterStatus::Unauthorized {
                SessionError::Unauthorized(reason)
            } else {
                SessionError::Refused(reason)
            });
        }
        if let Some((network, _)) = &payout {
            if !network_matches(*network, r.network_magic) {
                wlog!(
                    Error,
                    "pool",
                    "server is on {}, which does not match the payout address",
                    network_name(r.network_magic)
                );
                return Err(SessionError::NetworkMismatch);
            }
        }
        wlog!(
            Info,
            "pool",
            "stratum local session open on {}: {} ({}), extranonce prefix of {} bytes",
            network_name(r.network_magic),
            r.server_identity,
            r.server_agent,
            r.session_extranonce.len()
        );
        Work::new(
            r.session_extranonce,
            payout.as_ref().map(|(_, script)| script.as_slice()),
            pool.graffiti.as_bytes(),
        )
    };
    frames.consume();
    *authorized = true;
    VERSION_MASK.lock(|m| m.set(VERSION_MASK_REQUEST));
    status::update(|s| {
        s.pool_connected = true;
        s.submitted = 0;
        s.accepted = 0;
        s.rejected = 0;
        s.rejected_reasons.clear();
        s.work_received = 0;
    });
    // the payout to check the coinbase against: the payout address, else the user's
    let payout_user = match pool.payout_address.trim() {
        "" => pool.payout_user(),
        address => pool.decode_coinbase.then_some(address),
    };

    let mut target = TargetState::new();
    let mut in_flight = InFlightShares::<IN_FLIGHT, Instant>::new();
    // the job the chips' jobs could not be rolled from, said once
    let mut refused = None;
    loop {
        if RECONNECT.signaled() {
            RECONNECT.reset();
            return Err(SessionError::Reconfigured);
        }
        while !JOBS.is_full() && target.ready_for_jobs(nominal) {
            match work.roll::<Sha256Context>() {
                Ok(Some(job)) => {
                    let _ = JOBS.try_send(job);
                }
                Ok(None) => break,
                Err(e) => {
                    let id = work.newest().map(|j| j.job_id);
                    if refused != id {
                        refused = id;
                        wlog!(Warn, "pool", "job {} refused: {}", id.unwrap_or(0), e);
                    }
                    break;
                }
            }
        }
        while in_flight.len() < IN_FLIGHT {
            let Ok(share) = SHARES.try_receive() else {
                break;
            };
            let Some((job_id, _)) = parse_job_id(&share.job_id) else {
                continue;
            };
            let Some(share_id) = in_flight.allocate(job_id, Instant::now()) else {
                wlog!(Warn, "pool", "too many shares awaiting the server's answer");
                continue;
            };
            let Some(len) = work.submission(&share, share_id, &mut out[..]) else {
                in_flight.take(job_id, share_id);
                wlog!(
                    Warn,
                    "pool",
                    "share of job {} dropped, its job is gone",
                    job_id
                );
                continue;
            };
            socket
                .write_all(&out[..len])
                .await
                .map_err(|_| SessionError::Local("connection lost"))?;
            record_process_time(&share);
            status::update(|s| s.submitted += 1);
        }
        let share_ready = async {
            if in_flight.len() < IN_FLIGHT {
                SHARES.ready_to_receive().await;
            } else {
                core::future::pending::<()>().await;
            }
        };
        let read = select3(
            frames.read_frame(&mut socket),
            share_ready,
            Timer::after(IDLE_POLL),
        )
        .await;
        if let Either3::First(read) = read {
            read.map_err(|_| SessionError::Local("connection lost"))?;
            let decoded = decode_frame(frames.frame().unwrap_or_default());
            match decoded {
                Ok(message) => {
                    handle(message, &mut work, &mut target, &mut in_flight, payout_user);
                }
                Err(_) => {
                    frames.consume();
                    wlog!(Warn, "pool", "malformed stratum local frame, disconnecting");
                    return Err(SessionError::Local("malformed frame"));
                }
            }
            frames.consume();
        }
    }
}

async fn send(
    socket: &mut TcpSocket<'_>,
    message: &StratumMessage<'_>,
    out: &mut [u8],
) -> Result<(), SessionError> {
    let len = encode_frame(message, out).map_err(|e| match e {
        EncodeError::InvalidField => SessionError::Local("invalid field in frame"),
        _ => SessionError::Local("frame too long"),
    })?;
    socket
        .write_all(&out[..len])
        .await
        .map_err(|_| SessionError::Local("connection lost"))
}

fn handle(
    message: StratumMessage<'_>,
    work: &mut Work,
    target: &mut TargetState,
    in_flight: &mut InFlightShares<IN_FLIGHT, Instant>,
    payout_user: Option<&str>,
) {
    match message {
        StratumMessage::MiningJob(job) => {
            let job_id = job.job_id;
            let ntime = job.ntime;
            let nbits = job.nbits;
            let unallocated_sats = job.unallocated_sats;
            match work.new_job(Job::from_wire(&job)) {
                Ok(clean) => {
                    if clean {
                        // a new block: the jobs rolled before are stale
                        JOBS.clear();
                        CLEAN_JOBS.signal(());
                        if work.unpaid() {
                            wlog!(
                                Warn,
                                "pool",
                                "no payout address: a block found would leave {} sats unclaimed",
                                unallocated_sats
                            );
                        }
                    }
                    crate::clock::follow_ntime(ntime);
                    let coinbase = work.coinbase_info(payout_user);
                    status::update(|s| {
                        s.work_received += 1;
                        s.network_difficulty = network_difficulty(nbits);
                        s.coinbase = coinbase;
                    });
                }
                Err(e) => {
                    wlog!(Warn, "pool", "job {} refused: {}", job_id, e);
                }
            }
        }
        StratumMessage::SetTarget(set) => {
            target.apply(&set);
            let difficulty = difficulty_from_target(set.target);
            work.set_target(difficulty, set.target_id);
            // drop queued jobs rolled under the previous target without preempting the chips
            JOBS.clear();
            wlog!(Info, "pool", "difficulty {}", difficulty);
            POOL_DIFFICULTY.lock(|d| d.set(difficulty));
            status::update(|s| s.pool_difficulty = difficulty);
        }
        StratumMessage::ShareResponse(response) => {
            let sent = in_flight.take(response.job_id, response.share_id);
            match response.status {
                ShareStatus::Accepted => {
                    let ms = sent.map(|t| t.elapsed().as_micros() as f32 / 1000.0);
                    status::update(|s| {
                        s.share_batch = 1;
                        s.accepted += 1;
                        if let Some(ms) = ms {
                            s.response_time_ms = Some(ms);
                            s.response_time_min_ms =
                                Some(s.response_time_min_ms.map_or(ms, |m| m.min(ms)));
                            s.response_time_max_ms =
                                Some(s.response_time_max_ms.map_or(ms, |m| m.max(ms)));
                        }
                    });
                }
                status => {
                    let reason = match (status, response.reason) {
                        (_, reason) if !reason.is_empty() => reason,
                        (ShareStatus::Stale, _) => "stale-share",
                        _ => "Share rejected",
                    };
                    wlog!(Warn, "pool", "share rejected: {}", reason);
                    status::record_rejection(reason);
                }
            }
            if response.block_found {
                wlog!(
                    Info,
                    "pool",
                    "the server found a block with share {}",
                    response.share_id
                );
            }
        }
        // registration messages, once the session is open
        _ => {}
    }
}

/// The network a server's magic names.
fn network_name(magic: u32) -> &'static str {
    match magic {
        MAINNET_MAGIC => "mainnet",
        TESTNET4_MAGIC => "testnet4",
        TESTNET5_MAGIC => "testnet5",
        SIGNET_MAGIC => "signet",
        REGTEST_MAGIC => "regtest",
        _ => "an unknown network",
    }
}
