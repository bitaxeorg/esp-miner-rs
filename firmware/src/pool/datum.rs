//! DATUM pool session: the block templates come from the Bitcoin node of the settings, the
//! coinbase split and the share accounting from the DATUM pool (`datum_client`), the jobs from
//! `miner_core::datum::Work`. Needs PSRAM: the templates take megabytes.

use core::{convert::Infallible, fmt::Write as _};

use datum_client::{
    client::{Client, Event, Template as PoolTemplate},
    crypto::{Keys, PublicKeys},
    message::{ShareStatus, ValidationRequest},
    work::target_byte,
};
use defmt::warn;
use embassy_futures::select::select;
use embassy_net::{tcp::TcpSocket, Stack};
use embassy_time::{with_timeout, Duration, Instant, Timer};
use embedded_bitcoin_rpc::{Node, Template};
use heapless::{Deque, String, Vec};
use miner_core::{
    coinbase::coinbase_info,
    datum::{CoinbaseConfig, Work},
    pool_config::PoolConfig,
    units::network_difficulty,
};
use rand_core::RngCore;

use super::{
    connect, open, HwRng, SessionError, CLEAN_JOBS, IDLE_POLL, JOBS, POOL_DIFFICULTY, RECONNECT,
    SHARES, VERSION_MASK, VERSION_MASK_REQUEST,
};
use crate::{status, wlog};

/// Socket buffers of the pool connection: a validation reply (a whole block) goes out through
/// the send buffer.
const POOL_RX: usize = 16 * 1024;
const POOL_TX: usize = 32 * 1024;
/// Socket buffers of the node connections: a template comes in through the receive buffer.
const NODE_RX: usize = 16 * 1024;
const NODE_TX: usize = 4 * 1024;
/// The client's message buffers.
const CLIENT_RX: usize = 32 * 1024;
const CLIENT_TX: usize = 8 * 1024;
/// How often the node's chain tip is checked, and a new template taken without a new block.
const TIP_POLL: Duration = Duration::from_secs(2);
const TEMPLATE_REFRESH: Duration = Duration::from_secs(40);
/// How long the pool's coinbase split is awaited before a job pays the pool alone.
const COINBASER_WAIT: Duration = Duration::from_secs(5);
const NODE_TIMEOUT: Duration = Duration::from_secs(60);
const USER_AGENT: &str = concat!("esp-miner-rs/", env!("CARGO_PKG_VERSION"));

/// Opens a connection to the node.
async fn node_socket<'b>(
    stack: Stack<'b>,
    rx: &'b mut [u8],
    tx: &'b mut [u8],
    node: (&str, u16),
) -> Result<TcpSocket<'b>, SessionError> {
    let mut socket = open(stack, rx, tx, node.0, node.1).await?;
    socket.set_timeout(Some(NODE_TIMEOUT));
    Ok(socket)
}

async fn close(mut socket: TcpSocket<'_>) {
    socket.close();
    let _ = with_timeout(Duration::from_secs(1), socket.flush()).await;
}

/// Runs one session, until the pool connection fails or the node can't be reached.
pub(super) async fn session(
    stack: Stack<'_>,
    pool: &PoolConfig,
    memory: Option<&mut [u8]>,
    authorized: &mut bool,
) -> Result<Infallible, SessionError> {
    let memory = memory.ok_or(SessionError::NoPsram)?;
    crate::system::set_psram_in_use(true);
    let pool_key = PublicKeys::from_hex(pool.datum_pool_key()).ok_or(SessionError::DatumKey)?;
    let node_at = pool.datum_node();
    if node_at.0.is_empty() {
        return Err(SessionError::NoNode);
    }
    let mut host = String::<72>::new();
    let _ = write!(host, "{}:{}", node_at.0, node_at.1);
    let mut node = Node::new(&host, &pool.datum_node_user, &pool.datum_node_password)
        .map_err(SessionError::Node)?;
    let (pool_rx, rest) = memory.split_at_mut(POOL_RX);
    let (pool_tx, rest) = rest.split_at_mut(POOL_TX);
    let (node_rx, rest) = rest.split_at_mut(NODE_RX);
    let (node_tx, rest) = rest.split_at_mut(NODE_TX);
    let (client_rx, rest) = rest.split_at_mut(CLIENT_RX);
    let (client_tx, work_memory) = rest.split_at_mut(CLIENT_TX);

    // the node first: its errors are the likely ones
    let mut socket = node_socket(stack, node_rx, node_tx, node_at).await?;
    let best = node.best_block_hash(&mut socket).await;
    close(socket).await;
    best.map_err(|e| node_error(&node, e))?;

    let socket = connect(stack, pool_rx, pool_tx, pool).await?;
    let mut rng = HwRng::new();
    let identity = Keys::generate(&mut rng);
    let mut client = Client::connect(
        socket, client_rx, client_tx, identity, pool_key, USER_AGENT, &mut rng,
    )
    .await
    .map_err(SessionError::Datum)?;
    *authorized = true;
    let mut extranonce1 = [0u8; 4];
    rng.fill_bytes(&mut extranonce1);
    let mut work = Work::new(work_memory, extranonce1).ok_or(SessionError::NoPsram)?;
    let mut coinbase = coinbase_config(&client, pool);
    apply_difficulty(&mut work, client.config().min_difficulty);
    {
        let motd = client.motd();
        let motd = core::str::from_utf8(motd).unwrap_or("");
        wlog!(
            Info,
            "pool",
            "DATUM pool: {}, prime id {:08x}, minimum difficulty {}",
            motd,
            client.config().prime_id,
            client.config().min_difficulty
        );
    }
    VERSION_MASK.lock(|m| m.set(VERSION_MASK_REQUEST));
    let motd = core::str::from_utf8(client.motd()).unwrap_or("");
    status::update(|s| {
        status::set_str(&mut s.pool_banner, motd);
        s.pool_connected = true;
        s.submitted = 0;
        s.accepted = 0;
        s.rejected = 0;
        s.rejected_reasons.clear();
        s.work_received = 0;
    });

    // the chain tip of the newest template
    let mut tip: Option<[u8; 32]> = None;
    let mut last_tip_check: Option<Instant> = None;
    let mut last_template: Option<Instant> = None;
    let mut refresh = true;
    // the coinbaser asked for: its value, since when, whether for a new block
    let mut pending: Option<(u64, Instant, bool)> = None;
    let mut submitted = Deque::<Instant, 16>::new();
    loop {
        if RECONNECT.signaled() {
            RECONNECT.reset();
            return Err(SessionError::Reconfigured);
        }
        let mut busy = false;

        // the node: a new template on a new block, every TEMPLATE_REFRESH, or when asked
        if pending.is_none() && (refresh || last_tip_check.is_none_or(|t| t.elapsed() >= TIP_POLL))
        {
            last_tip_check = Some(Instant::now());
            let mut socket = node_socket(stack, node_rx, node_tx, node_at).await?;
            let best = node.best_block_hash(&mut socket).await;
            close(socket).await;
            let best = best.map_err(|e| node_error(&node, e))?;
            let new_block = tip != Some(best);
            if new_block || refresh || last_template.is_none_or(|t| t.elapsed() >= TEMPLATE_REFRESH)
            {
                busy = true;
                let started = Instant::now();
                let mut socket = node_socket(stack, node_rx, node_tx, node_at).await?;
                let template = node.block_template(&mut socket, work.next_store()).await;
                close(socket).await;
                let template = template.map_err(|e| node_error(&node, e))?;
                log_template(&template, &work, started);
                let (value, prev) = (template.coinbase_value, template.prev_hash);
                tip = Some(prev);
                status::update(|s| s.network_difficulty = network_difficulty(template.bits));
                crate::clock::follow_ntime(template.cur_time);
                work.template_loaded(template);
                last_template = Some(Instant::now());
                refresh = false;
                // the value left out with the transactions that did not fit
                let value = value - work.latest().map_or(0, |(_, s)| s.dropped().1);
                client
                    .request_coinbaser(value, &prev, &mut rng)
                    .await
                    .map_err(SessionError::Datum)?;
                pending = Some((value, Instant::now(), new_block));
            }
        }

        // the pool
        match client.poll().await.map_err(SessionError::Datum)? {
            None => {}
            Some(event) => {
                busy = true;
                match event {
                    Event::Coinbaser { value } => {
                        if let Some((want, _, new_block)) = pending.filter(|p| p.0 == value) {
                            let index = match client.coinbaser() {
                                Some(c) => work.new_job(&coinbase, c.id, Some(c.outputs(want))),
                                None => work.new_job(&coinbase, 0, None::<core::iter::Empty<_>>),
                            };
                            pending = None;
                            job_ready(&mut client, &work, index, new_block, pool.payout_user());
                        }
                    }
                    Event::Validation(request) => {
                        let job = match request {
                            ValidationRequest::ShortIds { job }
                            | ValidationRequest::Txns { job, .. }
                            | ValidationRequest::Block { job } => job,
                        };
                        let template = work.job_template(job).map(|t| t as &dyn PoolTemplate);
                        client
                            .reply_validation(request, template, &mut rng)
                            .await
                            .map_err(SessionError::Datum)?;
                    }
                    Event::Share(response) => {
                        let response_ms = submitted
                            .pop_front()
                            .map(|t| t.elapsed().as_micros() as f32 / 1000.0);
                        match response.status {
                            ShareStatus::Accepted | ShareStatus::AcceptedTentatively => {
                                wlog!(Info, "pool", "share accepted (job {})", response.job);
                                status::update(|s| {
                                    s.accepted += 1;
                                    if let Some(ms) = response_ms {
                                        s.response_time_ms = Some(ms);
                                        s.response_time_min_ms =
                                            Some(s.response_time_min_ms.map_or(ms, |m| m.min(ms)));
                                        s.response_time_max_ms =
                                            Some(s.response_time_max_ms.map_or(ms, |m| m.max(ms)));
                                    }
                                });
                            }
                            ShareStatus::Rejected(code) => {
                                wlog!(Warn, "pool", "share rejected: reason {}", code);
                                let mut reason = String::<24>::new();
                                let _ = write!(reason, "Rejected, reason {code}");
                                status::record_rejection(&reason);
                            }
                            ShareStatus::Unknown(code) => {
                                warn!("share response {:x}", code);
                            }
                        }
                    }
                    Event::BlockNotify => refresh = true,
                    Event::Info => {
                        let info = core::str::from_utf8(client.info()).unwrap_or("");
                        wlog!(Info, "pool", "DATUM pool: {}", info);
                    }
                    Event::Config => {
                        coinbase = coinbase_config(&client, pool);
                        apply_difficulty(&mut work, client.config().min_difficulty);
                        refresh = true;
                    }
                }
            }
        }
        if let Some((_, since, new_block)) = pending {
            if since.elapsed() >= COINBASER_WAIT {
                wlog!(
                    Warn,
                    "pool",
                    "no coinbase split from the pool: the job pays it alone"
                );
                let index = work.new_job(&coinbase, 0, None::<core::iter::Empty<_>>);
                pending = None;
                job_ready(&mut client, &work, index, new_block, pool.payout_user());
            }
        }

        // the shares, a block to the node first
        while let Ok(share) = SHARES.try_receive() {
            busy = true;
            let Some(s) = work.submission(&share) else {
                warn!("share of a job gone: {}", share.job_id);
                continue;
            };
            if s.is_block {
                wlog!(
                    Info,
                    "pool",
                    "block found at height {}",
                    work.height().unwrap_or(0)
                );
                if let Some(block) = work.block(&s) {
                    let mut socket = node_socket(stack, node_rx, node_tx, node_at).await?;
                    let result = node.submit_block(&mut socket, block.parts()).await;
                    close(socket).await;
                    match result {
                        Ok(None) => wlog!(Info, "pool", "the node took the block"),
                        Ok(Some(reason)) => {
                            wlog!(
                                Error,
                                "pool",
                                "the node refused the block: {}",
                                reason.as_str()
                            )
                        }
                        Err(e) => wlog!(Error, "pool", "block submission failed: {:?}", e),
                    }
                }
            }
            let pow = work.pow(&s, &pool.user);
            if let Some((job, coinbase)) = work.job_data(s.job) {
                client
                    .submit(&pow, &job, &coinbase, &mut rng)
                    .await
                    .map_err(SessionError::Datum)?;
                super::record_process_time(&share);
                if submitted.is_full() {
                    submitted.pop_front();
                }
                let _ = submitted.push_back(Instant::now());
                status::update(|s| s.submitted += 1);
            }
        }

        while !JOBS.is_full() {
            let Some(job) = work.roll_job() else {
                break;
            };
            busy = true;
            let _ = JOBS.try_send(job);
        }
        if !busy {
            select(Timer::after(IDLE_POLL), SHARES.ready_to_receive()).await;
        }
    }
}

/// The coinbase settings from the pool's configuration and ours.
fn coinbase_config<
    IO: embedded_io_async::Read + embedded_io_async::ReadReady + embedded_io_async::Write,
>(
    client: &Client<'_, IO>,
    pool: &PoolConfig,
) -> CoinbaseConfig {
    let c = client.config();
    let mac = esp_hal::efuse::base_mac_address();
    let mac = mac.as_bytes();
    CoinbaseConfig {
        pool_tag: Vec::from_slice(&c.coinbase_tag).unwrap_or_default(),
        pool_script: Vec::from_slice(&c.payout_script).unwrap_or_default(),
        prime_id: c.prime_id,
        miner_tag: Vec::from_slice(pool.datum_tag().as_bytes()).unwrap_or_default(),
        // tells this miner apart from the others with the same tags
        unique_id: u16::from_le_bytes([mac[4], mac[5]]).max(1),
    }
}

/// Shares at the pool's minimum difficulty, a power of two.
fn apply_difficulty(work: &mut Work<'_>, min_difficulty: u64) {
    let target = target_byte(min_difficulty);
    work.set_target_byte(target);
    let difficulty = (1u64 << target.min(63)) as f64;
    POOL_DIFFICULTY.lock(|d| d.set(difficulty));
    status::update(|s| s.pool_difficulty = difficulty);
}

/// A new job is built (or failed): the client forgets the job it replaces, and the chips drop
/// their work on a new block.
fn job_ready<
    IO: embedded_io_async::Read + embedded_io_async::ReadReady + embedded_io_async::Write,
>(
    client: &mut Client<'_, IO>,
    work: &Work<'_>,
    index: Result<u8, miner_core::datum::JobError>,
    new_block: bool,
    payout_user: Option<&str>,
) {
    let index = match index {
        Ok(i) => i,
        Err(e) => {
            wlog!(Error, "pool", "no DATUM job: {:?}", e);
            return;
        }
    };
    client.new_job(index);
    if new_block {
        JOBS.clear();
        CLEAN_JOBS.signal(());
    }
    let info = work
        .job_data(index)
        .and_then(|(_, c)| coinbase_info(c.coinb1, c.coinb2, 4, 8, payout_user));
    status::update(|s| {
        s.work_received += 1;
        s.coinbase = info;
    });
}

fn log_template(template: &Template, work: &Work<'_>, started: Instant) {
    let (dropped, fees) = work.latest().map_or((0, 0), |(_, s)| s.dropped());
    wlog!(
        Info,
        "pool",
        "template {}: {} transactions, {} kB, {} ms",
        template.height,
        template.txn_count,
        template.txn_size / 1000,
        started.elapsed().as_millis()
    );
    if dropped > 0 {
        wlog!(
            Warn,
            "pool",
            "{} transactions left out for lack of memory ({} sats of fees)",
            dropped,
            fees
        );
    }
}

fn node_error(node: &Node, e: embedded_bitcoin_rpc::Error) -> SessionError {
    if let embedded_bitcoin_rpc::Error::Rpc(code) = e {
        wlog!(
            Error,
            "pool",
            "node error {}: {}",
            code,
            node.error_message()
        );
    }
    SessionError::Node(e)
}
