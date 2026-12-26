//! ASIC chain: brings the chips up with bm13xx-chain, feeds them jobs and checks their nonces.

use alloc::boxed::Box;
use core::{
    cell::Cell,
    convert::Infallible,
    fmt::Write,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};

use bm13xx_asic::{
    core_register::{
        ClockSelectCtrl, CoreRegister, GoldTicketCnt, HashClockCounterV2, HashClockCtrlV2,
    },
    register::{
        AutoWorkCfg, ChipIdentification, CoreRegisterControl, PLL1Parameter, Register, TicketMask,
    },
    Asic, CmdDelay,
};
use bm13xx_chain::{Baud, Chain, Sensor, SensorRead, HASHES_PER_COUNT, MAX_HASH_DOMAINS};
use bm13xx_protocol::{
    command::{Command, Destination},
    response::ResponseType,
};
use defmt::{debug, error, info, warn};
use embassy_sync::{blocking_mutex::raw::NoopRawMutex, mutex::Mutex};
use embassy_time::{with_deadline, with_timeout, Delay, Duration, Instant, Timer};
use esp_hal::{
    gpio::Output,
    uart::{self, Uart},
    Async,
};
use fugit::HertzU64;
use heapless::String;
use miner_core::{
    activity::{self, Activity, ChipCounters, RX_HEAD},
    core_diag::{
        self as cd, CoreReading, Diagnosis, End as DiagEnd, Phase as DiagPhase,
        Progress as DiagProgress,
    },
    core_tune::Plan as TunePlan,
    coredump::{self, CoreScan},
    debug::Report,
    hashrate::{CounterMeter, DomainWatch, HashCounters, HashrateMeter},
    job::{JobBook, MiningJob},
    line_errors::LineErrors,
    midstate::{self, MAX_MIDSTATES},
    nonce_probe::{self, Probe},
    regdump::{Dump, TxLog, PASSES, RX_MAX},
    scoreboard::Entry,
    share::{check_nonce, CheckedNonce, Share},
    timing::{asic_difficulty, job_interval_ms, midstate_job_versions},
};

use crate::{
    board, cores, coretune, debug,
    pool::{CLEAN_JOBS, JOBS, POOL_DIFFICULTY, SHARES, VERSION_MASK_REQUEST},
    power::{self, NEW_FREQUENCY, POWER_READY, RESTART_CHAIN},
    stats,
    status::{self, ChipHashrate},
    system, wlog,
};

/// How often to poll the chain for responses.
const POLL_PERIOD: Duration = Duration::from_millis(5);
/// How often to poll it during a core diagnosis, whose nonces come at difficulty 1.
const DIAG_POLL_PERIOD: Duration = Duration::from_millis(1);
/// After a core diagnosis puts the chips' difficulty back, the nonces found before still arrive.
const DIAG_DRAIN: Duration = Duration::from_millis(20);
/// The chips' supply tiers are read again this long after a round of readings ends.
const TIER_PERIOD: Duration = Duration::from_secs(10);
const RETRY_DELAY: Duration = Duration::from_secs(5);
const RESET_DURATION: Duration = Duration::from_millis(100);
/// Baudrate of the chips after a reset.
const DEFAULT_BAUDRATE: u32 = 115_200;
/// A register dump: how long the UART is left alone after the chips leave reset, how long the
/// answer to a register read is waited for, and the quiet that ends it.
const UART_SETTLE: Duration = Duration::from_millis(20);
const ANSWER_TIMEOUT: Duration = Duration::from_millis(30);
const ANSWER_GAP: Duration = Duration::from_millis(5);
/// A core register read's answer: waited for longer, as each core answers, with pauses of more
/// than 10 ms in the middle at times.
const CORE_ANSWER_TIMEOUT: Duration = Duration::from_millis(50);
const CORE_ANSWER_GAP: Duration = Duration::from_millis(30);
/// The answer to a read of `CORE_RESPONSE` at most.
const LATCHED_BYTES: usize = 512;
/// After the write that starts a core register's measurement.
const CORE_MEASURE_DELAY: Duration = Duration::from_millis(10);
/// How long the debug report's chips mine fixed jobs.
const ACTIVITY_WINDOW: Duration = Duration::from_secs(60);
/// The nonce probe walks the nonce offset on the chips that have one.
const PROBE_OFFSETS: bool = cfg!(any(
    feature = "asic-bm1368",
    feature = "asic-bm1370",
    feature = "asic-bm1372"
));
/// Silence that ends a drain of the chain's responses, and its longest wait.
const PROBE_DRAIN_QUIET: Duration = Duration::from_millis(20);
const PROBE_DRAIN_MAX: Duration = Duration::from_secs(1);
/// How long a chip moved to another address has to answer there.
const PROBE_ANSWER_WAIT: Duration = Duration::from_millis(100);
/// Enough for the 16 or 32 job ids the chain cycles through.
const JOB_IDS: usize = 32;
/// The hashrate is measured over 1 minute (6 buckets of 10 s), 10 minutes (60 of 10 s) and 1
/// hour (60 of 1 minute).
const BUCKET_10S_MS: u64 = 10_000;
const BUCKET_1MIN_MS: u64 = 60_000;
/// Hashes behind a nonce at difficulty 1.
const HASHES_PER_DIFFICULTY: f64 = 4_294_967_296.0;
/// How often to publish the hashrate.
const STATUS_PERIOD: Duration = Duration::from_secs(1);
/// How often to read the hash counters of the chips.
const COUNTER_PERIOD: Duration = Duration::from_secs(5);
/// How long nonces below a raised chip difficulty are still taken: those found before.
const RAISE_GRACE: Duration = Duration::from_secs(1);
/// The least time between two restarts of the chain for a stopped hash domain, so that a chip
/// whose domain stops again at once does not keep the chain restarting.
const DOMAIN_RESTART_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// When the chain was last restarted for a stopped hash domain, in seconds since the start (0:
/// never, or not since mining last stopped).
static DOMAIN_RESTART_S: AtomicU32 = AtomicU32::new(0);
/// Receive errors of the ASIC UART the chain went on after.
static RX_ERRORS: AtomicU32 = AtomicU32::new(0);

type UartError = <Uart<'static, Async> as embedded_io::ErrorType>::Error;
type ChainError = bm13xx_chain::Error<UartError, Infallible, Infallible>;

/// The serial link to the chips, with the baudrate control bm13xx-chain needs.
pub struct AsicUart {
    uart: Uart<'static, Async>,
    config: uart::Config,
    /// The frames written, while a register dump records them.
    frames: Option<TxLog>,
    /// The first bytes read, while the debug report's chips mine: the buffer and its length.
    tap: Option<(Box<[u8]>, usize)>,
    /// The bytes received badly.
    errors: LineErrors,
}

impl AsicUart {
    /// `config` must be the configuration `uart` was created with.
    pub fn new(uart: Uart<'static, Async>, config: uart::Config) -> Self {
        Self {
            uart,
            config,
            frames: None,
            tap: None,
            errors: LineErrors::default(),
        }
    }

    fn baudrate(&self) -> u32 {
        self.config.baudrate()
    }

    /// Records the frames written from now on into `frames`, until `stop_recording`.
    fn record(&mut self, frames: TxLog) {
        self.frames = Some(frames);
    }

    fn stop_recording(&mut self) -> Option<TxLog> {
        self.frames.take()
    }

    /// Keeps the bytes read from now on in `buffer`, as many as it holds, until `stop_tap`.
    fn tap(&mut self, buffer: Box<[u8]>) {
        self.tap = Some((buffer, 0));
    }

    fn stop_tap(&mut self) -> Option<(Box<[u8]>, usize)> {
        self.tap.take()
    }

    fn set_baudrate(&mut self, baudrate: u32) {
        self.config = self.config.with_baudrate(baudrate);
        if let Err(e) = self.uart.apply_config(&self.config) {
            error!("setting the ASIC baudrate to {} failed: {}", baudrate, e);
        }
    }
}

impl embedded_io::ErrorType for AsicUart {
    type Error = UartError;
}

impl embedded_io_async::Read for AsicUart {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        let read = match embedded_io_async::Read::read(&mut self.uart, buf).await {
            Ok(read) => read,
            // the driver resets the FIFO: the bytes lost leave a broken frame, which the chain
            // drops, so the chain goes on
            Err(uart::IoError::Rx(uart::RxError::FifoOverflowed)) => {
                RX_ERRORS.fetch_add(1, Ordering::Relaxed);
                return Ok(0);
            }
            // a byte received badly (a glitch, a framing error) breaks a frame too
            Err(uart::IoError::Rx(e)) if self.errors.tolerate(Instant::now().as_millis()) => {
                RX_ERRORS.fetch_add(1, Ordering::Relaxed);
                wlog!(Warn, "asic", "receive error from the chips: {:?}", e);
                return Ok(0);
            }
            Err(e) => return Err(e),
        };
        if let Some((tap, length)) = self.tap.as_mut() {
            let kept = read.min(tap.len() - *length);
            tap[*length..*length + kept].copy_from_slice(&buf[..kept]);
            *length += kept;
        }
        Ok(read)
    }
}

impl embedded_io::ReadReady for AsicUart {
    fn read_ready(&mut self) -> Result<bool, Self::Error> {
        embedded_io::ReadReady::read_ready(&mut self.uart)
    }
}

impl embedded_io_async::Write for AsicUart {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        let written = embedded_io_async::Write::write(&mut self.uart, buf).await?;
        let baudrate = self.baudrate();
        if let Some(frames) = self.frames.as_mut() {
            frames.record(Instant::now().as_millis(), baudrate, &buf[..written]);
        }
        Ok(written)
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        embedded_io_async::Write::flush(&mut self.uart).await
    }
}

/// The UART of a chain, shared with the frequency ramp, which writes its frames between two
/// chain calls: one task makes both.
#[derive(Clone, Copy)]
struct SharedUart<'a, 'u>(&'a Mutex<NoopRawMutex, &'u mut AsicUart>);

impl SharedUart<'_, '_> {
    /// Writes a frame to the chips.
    async fn send(&self, frame: &[u8]) -> Result<(), ChainError> {
        let mut uart = self.0.lock().await;
        embedded_io_async::Write::write_all(&mut **uart, frame)
            .await
            .map_err(bm13xx_chain::Error::Io)
    }
}

impl embedded_io::ErrorType for SharedUart<'_, '_> {
    type Error = UartError;
}

impl embedded_io_async::Read for SharedUart<'_, '_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        let mut uart = self.0.lock().await;
        embedded_io_async::Read::read(&mut **uart, buf).await
    }
}

impl embedded_io::ReadReady for SharedUart<'_, '_> {
    fn read_ready(&mut self) -> Result<bool, Self::Error> {
        match self.0.try_lock() {
            Ok(mut uart) => embedded_io::ReadReady::read_ready(&mut **uart),
            Err(_) => Ok(false),
        }
    }
}

impl embedded_io_async::Write for SharedUart<'_, '_> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        let mut uart = self.0.lock().await;
        embedded_io_async::Write::write(&mut **uart, buf).await
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        let mut uart = self.0.lock().await;
        embedded_io_async::Write::flush(&mut **uart).await
    }
}

impl Baud for SharedUart<'_, '_> {
    fn set_baudrate(&mut self, baudrate: u32) {
        if let Ok(mut uart) = self.0.try_lock() {
            uart.set_baudrate(baudrate);
        }
    }
}

/// A frequency in MHz as the chips' crates take it.
fn hertz(mhz: f32) -> HertzU64 {
    HertzU64::kHz((mhz * 1000.0) as u64)
}

/// A frequency change while mining: the chip model gives the PLL steps toward the new
/// frequency, each sent once the delay of the one before is over, the chain mining meanwhile. The
/// hash counting number follows (the chain writes it only at its bring-up), before the first step
/// when the chips go faster, after the last when they slow down; at the new frequency, the chips'
/// difficulty follows the new hashrate.
struct Ramp {
    /// The frequency asked for, in MHz.
    target: f32,
    next: Instant,
}

/// A model of the chips at `frequency` MHz, for the frames the chain doesn't send while mining:
/// the PLL steps of a frequency change, its hash counting number, a new version mask.
/// Brought to the chain's state through every step from the reset frequency.
fn chip_model(frequency: f32) -> board::Asic {
    let mut model = board::Asic::default();
    while model.set_hash_freq_next(hertz(frequency)).is_some() {}
    model
}

/// The frames that give the chips their hash counting number and their version mask.
type HashCountingSteps = heapless::Vec<CmdDelay, 4>;

/// The hash counting number of the chips of `chain` at `model`'s frequency, how long a core works
/// on its share of the nonces, and the version mask `mask`. A chip faster than its number is for
/// goes on into the next chip's share, and both return the same nonces.
fn hash_counting(
    model: &mut board::Asic,
    mask: u32,
    chain: &AsicChain<'_, '_, '_>,
) -> HashCountingSteps {
    let (asics, interval) = (chain.asic_cnt, chain.asic_addr_interval);
    core::iter::from_fn(|| model.set_version_rolling_next(mask, asics, interval)).collect()
}

/// Sends the frames of [`hash_counting`] to the chips.
async fn set_hash_counting(
    shared: SharedUart<'_, '_>,
    steps: HashCountingSteps,
) -> Result<(), ChainError> {
    for step in steps {
        shared.send(&step.cmd).await?;
        Timer::after_millis(u64::from(step.delay_ms)).await;
    }
    Ok(())
}

/// The versions the chips hash a job of `mask` with: those of the mask's bits they roll, or, for
/// a job of midstates, the part of them the chain's cores sweep once (`midstate_job_versions`).
fn rolled_versions(mask: u32, chain: &AsicChain<'_, '_, '_>) -> f32 {
    if board::HW_VERSION_ROLLING {
        (1u64 << (mask & VERSION_MASK_REQUEST).count_ones()) as f32
    } else {
        midstate_job_versions(
            midstate::count(mask, MAX_MIDSTATES) as u32,
            board::Asic::default().core_count() as u32,
            chain.asic_cnt as u32,
            chain.asic_addr_interval as u32,
        )
    }
}

/// How long the chips of `chain` take to hash a job of `mask` at `expected_ghs`.
fn job_interval(expected_ghs: f32, mask: u32, chain: &AsicChain<'_, '_, '_>) -> Duration {
    Duration::from_millis(u64::from(job_interval_ms(
        expected_ghs,
        rolled_versions(mask, chain),
    )))
}

/// The hashrate of `asic_count` chips at `frequency` MHz, in GH/s.
fn hashrate_ghs(frequency: f32, asic_count: usize) -> f32 {
    frequency * board::SMALL_CORE_COUNT as f32 * asic_count as f32 / 1000.0
}

/// The chips' difficulty for `asic_count` chips at `frequency` MHz.
fn difficulty_for(frequency: f32, asic_count: usize) -> u32 {
    let expected_ghs =
        f64::from(frequency) * board::SMALL_CORE_COUNT as f64 * asic_count as f64 / 1000.0;
    let difficulty = asic_difficulty(expected_ghs);
    if crate::selftest::active() {
        // nonces often enough to measure the hashrate in the test's 30 seconds
        miner_core::self_test::difficulty(difficulty)
    } else if !board::HASH_COUNTERS && crate::autotune::testing() {
        // a hashrate measured from the nonces: 8 times as many of them, a point's measure
        // √8 times less noisy (difficulty 8 instead of 64 on a Max)
        (difficulty / AUTOTUNE_NONCE_FACTOR).max(1)
    } else {
        difficulty
    }
}

/// How many times as many nonces the chips report while an auto-tune runs its points, on chips
/// without hash counters.
const AUTOTUNE_NONCE_FACTOR: u32 = 8;

/// The chips' BI (busy) input isn't driven on the Bitaxe.
struct NoBusy;

impl embedded_hal::digital::ErrorType for NoBusy {
    type Error = Infallible;
}

impl embedded_hal::digital::OutputPin for NoBusy {
    fn set_low(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }

    fn set_high(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// Brings the chain up each time the core power comes up, then mines until mining stops. Starts
/// over after any chain error, and when the frequency changes. The chips are held in reset while
/// not mining.
///
/// `reset` is the chips' NRST, active low.
#[embassy_executor::task]
pub async fn asic_task(mut uart: AsicUart, mut reset: Output<'static>) {
    loop {
        POWER_READY.wait().await;
        while power::mining() {
            RESTART_CHAIN.reset();
            if debug::take_dump_request() {
                // in PSRAM: its chain, jobs and buffers would grow the task's future, in the
                // internal RAM the main stack would lose
                Box::into_pin(system::boxed_external(|| run_dump(&mut uart, &mut reset))).await;
                continue;
            }
            let result = run_chain(&mut uart, &mut reset).await;
            CHIPS_RUNNING.store(false, Ordering::Relaxed);
            coretune::set_applied(false);
            cores::interrupt(if result.is_err() {
                "A chain error brought the chips up again"
            } else if power::mining() {
                "The chips were brought up again"
            } else {
                "Mining stopped"
            })
            .await;
            if result.is_err() || power::mining() {
                status::update(|s| s.chain_restarts += 1);
            }
            if let Err(e) = result {
                wlog!(Error, "asic", "chain error: {:?}", e);
                let message = status_text(format_args!("Chain error: {e:?}"));
                status::update(|s| s.asic_status = Some(message));
                Timer::after(RETRY_DELAY).await;
            }
        }
        debug::drop_request();
        cores::interrupt("Mining stopped").await;
        reset.set_low();
        // a resume may bring a stopped hash domain back at once
        DOMAIN_RESTART_S.store(0, Ordering::Relaxed);
        status::update(|s| {
            s.hashrate_ghs = 0.0;
            s.hashrate_1m = 0.0;
            s.expected_hashrate_ghs = 0.0;
            s.asic_status = None;
        });
    }
}

/// A chain on the shared UART, the chips' NRST its reset.
type AsicChain<'a, 'u, 'r> =
    Chain<board::Asic, SharedUart<'a, 'u>, NoBusy, &'r mut Output<'static>, Delay>;

/// Brings an enumerated chain up to mine at `frequency`, the chips' difficulty at `difficulty`.
async fn configure(
    chain: &mut AsicChain<'_, '_, '_>,
    frequency: f32,
    difficulty: u32,
) -> Result<(), ChainError> {
    chain.set_domain_cnt(board::VOLTAGE_DOMAINS);
    chain.init(difficulty).await?;
    chain.change_baudrate(board::ASIC_BAUDRATE).await?;
    chain.reset_all_cores().await?;
    chain.set_hash_freq(hertz(frequency)).await?;
    if board::HW_VERSION_ROLLING {
        chain.enable_version_rolling(VERSION_MASK_REQUEST).await?;
    }
    Ok(())
}

/// The debug report the Logs page asks for: the chips hard reset and every register address read
/// twice, then the chain brought up as for mining with the frames it is sent recorded, every
/// address read twice again, a minute of fixed jobs with every nonce counted by core, the cores'
/// registers read, and the nonce bits that name a chip probed. Mining starts over after it.
async fn run_dump(uart: &mut AsicUart, reset: &mut Output<'static>) {
    CHIPS_RUNNING.store(false, Ordering::Relaxed);
    let Some(mut dump) = debug::new_dump() else {
        wlog!(Error, "asic", "register dump: no memory left for it");
        debug::dumped(Err("no memory left for the register dump"));
        return;
    };
    wlog!(Info, "asic", "register dump: hard resetting the ASIC");
    reset.set_low();
    uart.set_baudrate(DEFAULT_BAUDRATE);
    Timer::after(RESET_DURATION).await;
    reset.set_high();
    Timer::after(RESET_DURATION + UART_SETTLE).await;
    let reset_frequency = board::Asic::default().hash_freq().to_raw() as f32 / 1e6;
    let mut ok = true;
    for pass in 0..PASSES {
        ok = ok && scan(uart, &mut dump, "reset", pass, reset_frequency).await;
    }
    let mut activity = None;
    let mut cores = None;
    let mut cores_reset = None;
    let mut probe = None;
    if ok {
        let chips = dump
            .summary()
            .map_or(1, |s| usize::from(s.chip_count).max(1));
        cores_reset = Some(Box::new(
            run_reset_core_reads(uart, chips, reset_frequency).await,
        ));
        // the chain's enumeration only releases the reset: undo the writes tested
        reset.set_low();
        Timer::after(RESET_DURATION).await;
    }
    if ok {
        let frequency = power::target().1;
        if let Some(frames) = dump.take_tx() {
            uart.record(frames);
        }
        let shared_uart = Mutex::<NoopRawMutex, _>::new(&mut *uart);
        let shared = SharedUart(&shared_uart);
        let chain = match Chain::enumerate(
            board::Asic::default(),
            shared,
            NoBusy,
            &mut *reset,
            Delay,
        )
        .await
        {
            Ok(mut chain) => {
                let difficulty = difficulty_for(frequency, chain.asic_cnt);
                configure(&mut chain, frequency, difficulty)
                    .await
                    .map(|()| chain)
            }
            Err(e) => Err(e),
        };
        if let Some(frames) = shared_uart.lock().await.stop_recording() {
            dump.put_tx(frames);
        }
        match chain {
            Ok(mut chain) => {
                dump.set_init("ok", chain.asic_cnt as u8);
                for pass in 0..PASSES {
                    let mut uart = shared_uart.lock().await;
                    ok = ok && scan(&mut uart, &mut dump, "init", pass, frequency).await;
                }
                if ok {
                    activity = Some(Box::new(run_activity(&mut chain, shared, frequency).await));
                    cores = Some(Box::new(
                        run_core_reads(&mut chain, &shared_uart, frequency).await,
                    ));
                    probe = Some(Box::new(
                        run_nonce_probe(&mut chain, shared, frequency).await,
                    ));
                }
            }
            Err(e) => {
                wlog!(
                    Warn,
                    "asic",
                    "register dump: the chain did not come up: {:?}",
                    e
                );
                dump.set_init(&status_text(format_args!("Chain error: {e:?}")), 0);
            }
        }
    }
    if ok {
        dump.state = miner_core::regdump::State::Done;
        wlog!(Info, "asic", "debug report made");
        debug::dumped(Ok(Report {
            registers: dump,
            activity,
            cores,
            cores_reset,
            nonce_probe: probe,
        }));
    } else {
        wlog!(Warn, "asic", "register dump failed: {}", dump.error);
        debug::dumped(Err("the register dump failed"));
    }
}

/// The debug report's minute of fixed jobs (`miner_core::activity`), the chips at difficulty 1:
/// what the chain sends kept from its start, the chips' counters read before and after.
async fn run_activity(
    chain: &mut AsicChain<'_, '_, '_>,
    shared: SharedUart<'_, '_>,
    frequency: f32,
) -> Activity {
    debug::making(debug::Phase::Mining);
    let model = board::Asic::default();
    let Some(mut activity) = debug::new_activity(chain.asic_cnt, model.core_small_core_count())
    else {
        let mut empty = Activity::new(Box::new([]), 0, 1);
        let _ = empty.status.push_str("no memory left for it");
        return empty;
    };
    if let Some(tap) = system::zeroed_bytes(RX_HEAD) {
        shared.0.lock().await.tap(tap);
    }
    let outcome = measure_activity(chain, shared, frequency, &mut activity).await;
    if let Some((tap, length)) = shared.0.lock().await.stop_tap() {
        activity.set_rx(&tap[..length]);
    }
    if let Err(e) = outcome {
        activity.status = status_text(format_args!("Chain error: {e:?}"))
            .chars()
            .take(64)
            .collect();
    }
    let (valid, invalid) = activity.nonces();
    wlog!(
        Info,
        "asic",
        "debug: {} nonces at difficulty 1 in {} ms, {} invalid, {} of unknown jobs",
        valid,
        activity.duration_ms,
        invalid,
        activity.unknown_job
    );
    activity
}

/// Mines fixed jobs for `ACTIVITY_WINDOW` with the chips at difficulty 1, every nonce counted.
async fn measure_activity(
    chain: &mut AsicChain<'_, '_, '_>,
    shared: SharedUart<'_, '_>,
    frequency: f32,
    activity: &mut Activity,
) -> Result<(), ChainError> {
    let mut model = chip_model(frequency);
    activity.frequency = frequency;
    activity.difficulty = 1;
    activity.version_mask = if board::HW_VERSION_ROLLING {
        VERSION_MASK_REQUEST
    } else {
        0
    };
    shared
        .send(&Command::write_reg(
            TicketMask::ADDR,
            TicketMask::from_difficulty(1).val(),
            Destination::All,
        ))
        .await?;
    let start = Instant::now();
    activity.reading(0, read_counters(chain).await?);
    let mut book = JobBook::<JOB_IDS>::new();
    let mut chip_mask = activity.version_mask;
    let mut midstate_job: u8 = 0;
    let expected = chain.theoretical_hashrate_ghs();
    let mut next_job = Instant::now();
    let mut jobs: u64 = 0;
    let status = loop {
        if start.elapsed() >= ACTIVITY_WINDOW {
            break "done";
        }
        if !power::mining() {
            break "mining stopped";
        }
        if Instant::now() >= next_job {
            let job = miner_core::self_test::job(jobs);
            jobs += 1;
            let id = send_work(
                chain,
                shared,
                &mut model,
                &mut chip_mask,
                &mut midstate_job,
                &job,
            )
            .await?;
            next_job = Instant::now() + job_interval(expected, job.version_mask, chain);
            book.insert(id, job);
            activity.jobs += 1;
        }
        while let Some(resp) = chain.poll_response().await? {
            count_nonce(activity, &book, &model, chain, &resp);
        }
        Timer::after(Duration::from_millis(1)).await;
    };
    activity.duration_ms = start.elapsed().as_millis();
    let _ = activity.status.push_str(status);
    let counters = read_counters(chain).await?;
    activity.reading(start.elapsed().as_millis(), counters);
    Ok(())
}

/// Each chip's hash counters and nonce error counter.
async fn read_counters(
    chain: &mut AsicChain<'_, '_, '_>,
) -> Result<alloc::vec::Vec<ChipCounters>, ChainError> {
    let mut chips = alloc::vec::Vec::with_capacity(chain.asic_cnt);
    for i in 0..chain.asic_cnt {
        let total = chain.read_hash_counter(i).await?;
        let domains = chain
            .read_hash_domain_counters(i)
            .await?
            .map(|values| values.iter().take(activity::MAX_DOMAINS).copied().collect());
        let errors = chain.read_register(i, NONCE_ERROR_COUNTER).await?;
        chips.push(ChipCounters {
            total,
            domains,
            errors,
        });
    }
    Ok(chips)
}

/// Counts a response of the debug report's minute of fixed jobs.
fn count_nonce(
    activity: &mut Activity,
    book: &JobBook<JOB_IDS>,
    model: &board::Asic,
    chain: &AsicChain<'_, '_, '_>,
    resp: &ResponseType,
) {
    let Some(n) = nonce_response(resp) else {
        activity.other_responses += 1;
        return;
    };
    let Some(job) = book.get(n.job_id as u8) else {
        activity.unknown_job += 1;
        return;
    };
    let checked = check_job_nonce(job, &n);
    let chip = if chain.asic_cnt == 1 {
        Some(0)
    } else {
        model.nonce_chip_index(
            n.nonce,
            board::HW_VERSION_ROLLING,
            chain.asic_cnt,
            chain.asic_addr_interval,
        )
    };
    activity.record(
        chip,
        activity::core_of(n.nonce),
        n.small_core,
        activity::meets_difficulty_1(&checked.hash),
    );
}

/// The debug report's nonce probe (`miner_core::nonce_probe`): one chip at a time answers at
/// difficulty 1 on a fixed job, at its own address, then chip 0 at each address of
/// `nonce_probe::ADDRESSES` and, with `PROBE_OFFSETS`, at address 0 with each nonce offset. The
/// addresses and offsets it changes last until the chain's next reset.
async fn run_nonce_probe(
    chain: &mut AsicChain<'_, '_, '_>,
    shared: SharedUart<'_, '_>,
    frequency: f32,
) -> Probe {
    debug::making(debug::Phase::ProbingNonces);
    let measurements = nonce_probe::measurements(chain.asic_cnt, PROBE_OFFSETS);
    let (Some(mut probe), Some(tap)) = (
        debug::new_nonce_probe(measurements),
        system::zeroed_bytes(nonce_probe::RX_BYTES),
    ) else {
        let mut empty = Probe::new(Box::new([]));
        let _ = empty.status.push_str("no memory left for it");
        return empty;
    };
    probe.frequency = frequency;
    let job = miner_core::self_test::job(0);
    let mask = if board::HW_VERSION_ROLLING {
        job.version_mask & VERSION_MASK_REQUEST
    } else {
        job.version_mask
    };
    probe.job = Some(nonce_probe::Job {
        version: job.version,
        version_mask: mask,
        prev_blockhash: job.prev_blockhash_display(),
        merkle_root: job.merkle_root_display(),
        ntime: job.ntime,
        nbits: job.nbits,
    });
    let mut jobs = ProbeJobs {
        model: chip_model(frequency),
        chip_mask: if board::HW_VERSION_ROLLING {
            VERSION_MASK_REQUEST
        } else {
            0
        },
        midstate_job: 0,
        book: JobBook::new(),
        interval: job_interval(chain.theoretical_hashrate_ghs(), job.version_mask, chain),
        job,
        tap: Some(tap),
    };
    let status = match probe_nonces(chain, shared, &mut jobs, &mut probe).await {
        Ok(status) => status_text(format_args!("{status}")),
        Err(e) => status_text(format_args!("Chain error: {e:?}")),
    };
    // a measurement a chain error cut leaves the tap on
    let _ = shared.0.lock().await.stop_tap();
    probe.status = status.chars().take(64).collect();
    wlog!(
        Info,
        "asic",
        "debug: {} nonce probe measurements: {}",
        probe.measurements().len(),
        probe.status.as_str()
    );
    probe
}

/// The nonce probe's jobs: the fixed job, its `ntime` moved on by one for each job of a
/// measurement.
struct ProbeJobs {
    model: board::Asic,
    chip_mask: u32,
    midstate_job: u8,
    book: JobBook<JOB_IDS>,
    interval: Duration,
    job: MiningJob,
    /// The buffer keeping a measurement's first responses.
    tap: Option<Box<[u8]>>,
}

impl ProbeJobs {
    /// Sends the measurement's job `n`; its chain job id.
    async fn send(
        &mut self,
        chain: &mut AsicChain<'_, '_, '_>,
        shared: SharedUart<'_, '_>,
        n: u32,
    ) -> Result<u8, ChainError> {
        let mut job = self.job.clone();
        job.ntime = job.ntime.wrapping_add(n);
        let id = send_work(
            chain,
            shared,
            &mut self.model,
            &mut self.chip_mask,
            &mut self.midstate_job,
            &job,
        )
        .await?;
        self.book.insert(id, job);
        Ok(id)
    }
}

/// The nonce probe's three walks; how it ended.
async fn probe_nonces(
    chain: &mut AsicChain<'_, '_, '_>,
    shared: SharedUart<'_, '_>,
    jobs: &mut ProbeJobs,
    probe: &mut Probe,
) -> Result<&'static str, ChainError> {
    use nonce_probe::Phase;
    let quiet = TicketMask::from_difficulty(1 << 31).val();
    shared
        .send(&Command::write_reg(
            TicketMask::ADDR,
            quiet,
            Destination::All,
        ))
        .await?;
    for chip in 0..chain.asic_cnt {
        if !power::mining() {
            return Ok("mining stopped");
        }
        let address = (chip * chain.asic_addr_interval) as u8;
        if !probe.begin(Phase::Chip, chip as u8, address, None, None) {
            return Ok("no room left");
        }
        measure_probe(chain, shared, jobs, address, probe).await?;
    }
    shared
        .send(&Command::write_reg(
            nonce_probe::OFFSET_REGISTER,
            0,
            Destination::Chip(0),
        ))
        .await?;
    for address in nonce_probe::ADDRESSES {
        if !power::mining() {
            return Ok("mining stopped");
        }
        let taken = readdress(chain, shared, address).await?;
        if !probe.begin(Phase::Address, 0, address, Some(0), Some(taken)) {
            return Ok("no room left");
        }
        if taken {
            measure_probe(chain, shared, jobs, address, probe).await?;
        } else {
            probe.finish(0);
        }
    }
    if !PROBE_OFFSETS {
        return Ok("done");
    }
    let taken = readdress(chain, shared, 0).await?;
    for step in 0..=nonce_probe::OFFSET_BITS {
        if !power::mining() {
            return Ok("mining stopped");
        }
        let offset = nonce_probe::offset(step);
        if !probe.begin(Phase::Offset, 0, 0, Some(offset), Some(taken)) {
            return Ok("no room left");
        }
        if taken {
            shared
                .send(&Command::write_reg(
                    nonce_probe::OFFSET_REGISTER,
                    offset,
                    Destination::Chip(0),
                ))
                .await?;
            measure_probe(chain, shared, jobs, 0, probe).await?;
        } else {
            probe.finish(0);
        }
    }
    Ok("done")
}

/// One measurement of the nonce probe, begun in `probe`: the chips quiet, what they sent before
/// dropped, then new jobs with the chip at `address` alone at difficulty 1, until enough valid
/// nonces or the window's end; the chips quiet again after.
async fn measure_probe(
    chain: &mut AsicChain<'_, '_, '_>,
    shared: SharedUart<'_, '_>,
    jobs: &mut ProbeJobs,
    address: u8,
    probe: &mut Probe,
) -> Result<(), ChainError> {
    drain(chain).await?;
    jobs.book.clear();
    let window = Duration::from_millis(nonce_probe::WINDOW_MS);
    let start = Instant::now();
    let mut sent = 0;
    probe.job_sent(jobs.send(chain, shared, sent).await?);
    sent += 1;
    let mut next_job = Instant::now() + jobs.interval;
    shared
        .send(&Command::write_reg(
            TicketMask::ADDR,
            TicketMask::from_difficulty(1).val(),
            Destination::Chip(address),
        ))
        .await?;
    if let Some(tap) = jobs.tap.take() {
        shared.0.lock().await.tap(tap);
    }
    while start.elapsed() < window && probe.valid() < nonce_probe::ENOUGH && power::mining() {
        if Instant::now() >= next_job {
            probe.job_sent(jobs.send(chain, shared, sent).await?);
            sent += 1;
            next_job = Instant::now() + jobs.interval;
        }
        while let Some(resp) = chain.poll_response().await? {
            probe_nonce(probe, &jobs.book, &resp);
        }
        Timer::after(Duration::from_millis(1)).await;
    }
    probe.finish(start.elapsed().as_millis());
    if let Some((tap, length)) = shared.0.lock().await.stop_tap() {
        probe.set_rx(&tap[..length]);
        jobs.tap = Some(tap);
    }
    shared
        .send(&Command::write_reg(
            TicketMask::ADDR,
            TicketMask::from_difficulty(1 << 31).val(),
            Destination::All,
        ))
        .await
}

/// Counts a response of a nonce probe's measurement.
fn probe_nonce(probe: &mut Probe, book: &JobBook<JOB_IDS>, resp: &ResponseType) {
    let Some(n) = nonce_response(resp) else {
        return;
    };
    match book.get(n.job_id as u8) {
        Some(job) => {
            let checked = check_job_nonce(job, &n);
            probe.record(n.nonce, activity::meets_difficulty_1(&checked.hash));
        }
        None => probe.record_other_job(),
    }
}

/// Reads and drops the chain's responses until it has been silent `PROBE_DRAIN_QUIET`.
async fn drain(chain: &mut AsicChain<'_, '_, '_>) -> Result<(), ChainError> {
    let start = Instant::now();
    let mut heard = Instant::now();
    while start.elapsed() < PROBE_DRAIN_MAX {
        if chain.poll_response().await?.is_some() {
            heard = Instant::now();
        } else if heard.elapsed() >= PROBE_DRAIN_QUIET {
            break;
        } else {
            Timer::after(Duration::from_millis(1)).await;
        }
    }
    Ok(())
}

/// Gives chip 0 `address` and the other chips addresses never walked, in chain order, as an
/// enumeration does; whether chip 0 alone answered at `address`.
async fn readdress(
    chain: &mut AsicChain<'_, '_, '_>,
    shared: SharedUart<'_, '_>,
    address: u8,
) -> Result<bool, ChainError> {
    let inactive = Command::chain_inactive();
    shared.send(&inactive).await?;
    if !board::Asic::default().core_reset_at_enumeration() {
        for _ in 0..2 {
            Timer::after_millis(2).await;
            shared.send(&inactive).await?;
        }
    }
    Timer::after_millis(30).await;
    let addresses = core::iter::once(address).chain(nonce_probe::other_addresses());
    for chip_address in addresses.take(chain.asic_cnt) {
        shared.send(&Command::set_chip_addr(chip_address)).await?;
        Timer::after_millis(10).await;
    }
    Timer::after_millis(100).await;
    drain(chain).await?;
    shared
        .send(&Command::read_reg(
            ChipIdentification::ADDR,
            Destination::Chip(address),
        ))
        .await?;
    let start = Instant::now();
    let mut answers = 0;
    let mut at_address = false;
    while start.elapsed() < PROBE_ANSWER_WAIT {
        while let Some(resp) = chain.poll_response().await? {
            if let ResponseType::Reg(r) = resp {
                if r.reg_addr == ChipIdentification::ADDR {
                    answers += 1;
                    at_address = r.chip_addr == address;
                }
            }
        }
        Timer::after(Duration::from_millis(1)).await;
    }
    Ok(answers == 1 && at_address)
}

/// Reads the chips' core registers (`miner_core::coredump::plan`), the nonces kept away by the
/// highest ticket mask and the reads' returns let through `MISC_CONTROL`, which is put back after.
async fn run_core_reads(
    chain: &mut AsicChain<'_, '_, '_>,
    uart: &Mutex<NoopRawMutex, &mut AsicUart>,
    frequency: f32,
) -> CoreScan {
    debug::making(debug::Phase::ReadingCores);
    let cores = board::Asic::default()
        .core_count()
        .min(usize::from(u16::MAX)) as u16;
    let Some(mut scan) = debug::new_core_scan(chain.asic_cnt, cores, cores) else {
        return no_core_scan();
    };
    let status = match chain.read_register(0, coredump::MISC_CONTROL).await {
        Ok(Some(misc_control)) => {
            let mut uart = uart.lock().await;
            let read = read_cores(
                &mut uart,
                misc_control,
                chain.asic_cnt,
                frequency,
                cores,
                coredump::plan(cores),
                &mut scan,
            );
            read.await
        }
        Ok(None) => Ok(status_text(format_args!("MISC_CONTROL did not answer"))),
        Err(e) => Err(e),
    };
    finish_core_scan(scan, status, "")
}

/// The debug report's core registers right after the hard reset, before the init writes any:
/// each register read on all the cores of the `chips` chips, all at address 0, then the writes
/// tested (`miner_core::coredump::plan_reset`), which the reset before the init undoes.
async fn run_reset_core_reads(uart: &mut AsicUart, chips: usize, frequency: f32) -> CoreScan {
    let cores = board::Asic::default()
        .core_count()
        .min(usize::from(u16::MAX)) as u16;
    let Some(mut scan) = debug::new_reset_core_scan(chips, cores) else {
        return no_core_scan();
    };
    let mut rx = [0u8; RX_MAX];
    let n = read_register(uart, coredump::MISC_CONTROL, 9 * chips, &mut rx).await;
    let status = if n >= 9 && rx[..2] == [0xAA, 0x55] {
        let misc_control = u32::from_be_bytes([rx[2], rx[3], rx[4], rx[5]]);
        let plan = coredump::plan_reset();
        read_cores(uart, misc_control, chips, frequency, cores, plan, &mut scan).await
    } else {
        Ok(status_text(format_args!("MISC_CONTROL did not answer")))
    };
    finish_core_scan(scan, status, " at reset")
}

fn no_core_scan() -> CoreScan {
    let mut empty = CoreScan::new(Box::new([]));
    let _ = empty.status.push_str("no memory left for it");
    empty
}

fn finish_core_scan(
    mut scan: CoreScan,
    status: Result<String<128>, ChainError>,
    stage: &str,
) -> CoreScan {
    let status = status.unwrap_or_else(|e| status_text(format_args!("Chain error: {e:?}")));
    scan.status = status.chars().take(64).collect();
    wlog!(
        Info,
        "asic",
        "debug: {} core register reads{} ({} dropped): {}",
        scan.count(),
        stage,
        scan.dropped(),
        scan.status.as_str()
    );
    scan
}

/// Makes the core register reads of `plan` on `chips` chips of `cores` cores, `MISC_CONTROL`
/// read as `misc_control` and put back after.
async fn read_cores(
    uart: &mut AsicUart,
    misc_control: u32,
    chips: usize,
    frequency: f32,
    cores: u16,
    plan: impl Iterator<Item = coredump::CoreRead>,
    scan: &mut CoreScan,
) -> Result<String<128>, ChainError> {
    let frame = 11;
    let Some(mut rx) = system::zeroed_bytes(frame * chips * (usize::from(cores) + 2)) else {
        return Ok(status_text(format_args!("no memory left for the answers")));
    };
    let Some(mut latched) = system::zeroed_bytes(LATCHED_BYTES) else {
        return Ok(status_text(format_args!("no memory left for the answers")));
    };
    scan.set_chain(uart.baudrate(), frequency);
    let quiet = TicketMask::from_difficulty(1 << 31).val();
    write_frame(
        uart,
        &Command::write_reg(TicketMask::ADDR, quiet, Destination::All),
    )
    .await?;
    scan.set_ticket_mask(quiet);
    // the nonces found before
    Timer::after(Duration::from_millis(200)).await;
    let (n, _) = exchange(
        uart,
        &miner_core::regdump::read_command(coredump::CORE_RESPONSE),
        1,
        &mut latched,
        ANSWER_TIMEOUT,
        ANSWER_GAP,
    )
    .await;
    scan.set_before(&latched[..n]);
    let written = misc_control | coredump::CORE_READ_RETURNS;
    write_frame(
        uart,
        &Command::write_reg(coredump::MISC_CONTROL, written, Destination::All),
    )
    .await?;
    scan.set_misc_control(misc_control, written);
    Timer::after(CORE_MEASURE_DELAY).await;
    let control =
        |value: u32| Command::write_reg(coredump::CORE_REGISTER_CONTROL, value, Destination::All);
    let mut status = status_text(format_args!("done"));
    let mut receive_errors = 0;
    for read in plan {
        if !power::mining() {
            status = status_text(format_args!("mining stopped"));
            break;
        }
        if let Some(measure) = read.measure {
            write_frame(uart, &control(measure.control(measure.value))).await?;
            Timer::after(CORE_MEASURE_DELAY).await;
        }
        let expected = if read.core.is_some() {
            3
        } else {
            usize::from(cores) + 2
        };
        let limit = (frame * chips * expected).min(rx.len());
        let (answered, lost) = exchange(
            uart,
            &control(read.control()),
            1,
            &mut rx[..limit],
            CORE_ANSWER_TIMEOUT,
            CORE_ANSWER_GAP,
        )
        .await;
        let (n, lost_latched) = exchange(
            uart,
            &miner_core::regdump::read_command(coredump::CORE_RESPONSE),
            1,
            &mut latched,
            ANSWER_TIMEOUT,
            ANSWER_GAP,
        )
        .await;
        receive_errors += lost + lost_latched;
        if let Some(measure) = read.measure {
            write_frame(uart, &control(measure.control(measure.undo))).await?;
        }
        scan.record(&read, &rx[..answered], &latched[..n]);
    }
    write_frame(
        uart,
        &Command::write_reg(coredump::MISC_CONTROL, misc_control, Destination::All),
    )
    .await?;
    if receive_errors > 0 {
        status = status_text(format_args!("{status}, {receive_errors} receive errors"));
    }
    Ok(status)
}

/// Writes `frame` to the chips.
async fn write_frame(uart: &mut AsicUart, frame: &[u8]) -> Result<(), ChainError> {
    use embedded_io_async::Write;
    uart.write_all(frame)
        .await
        .map_err(bm13xx_chain::Error::Io)?;
    uart.flush().await.map_err(bm13xx_chain::Error::Io)
}

/// Reads every register address on the whole chain into a new scan of `dump`, the chips at
/// `frequency` MHz; false when it has no room for one.
async fn scan(
    uart: &mut AsicUart,
    dump: &mut Dump,
    stage: &'static str,
    pass: u8,
    frequency: f32,
) -> bool {
    let core_voltage_mv = status::with(|s| s.vcore_v).map_or(0, |v| (v * 1000.0 + 0.5) as i32);
    if !dump.begin_scan(stage, pass, uart.baudrate(), core_voltage_mv, frequency) {
        dump.error = "no room for another scan";
        return false;
    }
    let mut rx = [0u8; RX_MAX];
    for reg in 0..=255u8 {
        let received = read_register(uart, reg, dump.expected(), &mut rx).await;
        dump.record(reg, &rx[..received]);
    }
    if let Some(found) = dump.summary() {
        wlog!(
            Info,
            "asic",
            "register dump: {} pass {}: {} baud, {} chip(s), chip id {:04x}, {}-byte frames, {} of 256 addresses answered",
            stage,
            pass,
            found.baud,
            found.chip_count,
            found.chip_id,
            found.frame_length,
            found.answered
        );
    }
    true
}

/// Reads register `reg` on every chip: the bytes the chain answers, `expected` of them waited for
/// at first, then whatever follows without a gap.
async fn read_register(
    uart: &mut AsicUart,
    reg: u8,
    expected: usize,
    rx: &mut [u8; RX_MAX],
) -> usize {
    let command = miner_core::regdump::read_command(reg);
    exchange(uart, &command, expected, rx, ANSWER_TIMEOUT, ANSWER_GAP)
        .await
        .0
}

/// Receive errors an exchange goes on after: a byte lost to an overflowed FIFO, a framing error.
const RECEIVE_ERRORS: u32 = 16;

/// Writes `frame` to the chips and reads what the chain answers into `rx`: `expected` bytes
/// (at least one) waited for until `timeout`, then whatever follows without a gap of `gap`. What
/// came before is dropped. Returns the bytes read and the receive errors met, after each of which
/// it reads on.
async fn exchange(
    uart: &mut AsicUart,
    frame: &[u8],
    expected: usize,
    rx: &mut [u8],
    timeout: Duration,
    gap: Duration,
) -> (usize, u32) {
    use embedded_io_async::{Read, Write};
    while let Ok(true) = embedded_io::ReadReady::read_ready(uart) {
        if !matches!(uart.read(rx).await, Ok(n) if n > 0) {
            break;
        }
    }
    if uart.write_all(frame).await.is_err() || uart.flush().await.is_err() {
        return (0, 0);
    }
    let mut received = 0;
    let mut errors = 0;
    let deadline = Instant::now() + timeout;
    let expected = expected.clamp(1, rx.len());
    while received < expected {
        match with_deadline(deadline, uart.read(&mut rx[received..expected])).await {
            Ok(Ok(n)) if n > 0 => received += n,
            // nothing read: a receive error
            Ok(Ok(_) | Err(_)) if errors < RECEIVE_ERRORS => errors += 1,
            _ => break,
        }
    }
    if received == 0 {
        return (0, errors);
    }
    while received < rx.len() {
        match with_timeout(gap, uart.read(&mut rx[received..])).await {
            Ok(Ok(n)) if n > 0 => received += n,
            Ok(Ok(_) | Err(_)) if errors < RECEIVE_ERRORS => errors += 1,
            _ => break,
        }
    }
    (received, errors)
}

async fn run_chain(uart: &mut AsicUart, reset: &mut Output<'static>) -> Result<(), ChainError> {
    let mut frequency = power::target().1;
    // Start from reset chips at their default baudrate, also after a chain error.
    // `enumerate` releases the reset.
    CHIPS_RUNNING.store(false, Ordering::Relaxed);
    reset.set_low();
    uart.set_baudrate(DEFAULT_BAUDRATE);
    Timer::after(RESET_DURATION).await;
    power::bring_up_voltage().await;
    let uart = Mutex::<NoopRawMutex, _>::new(uart);
    let shared = SharedUart(&uart);
    let mut chain = Chain::enumerate(board::Asic::default(), shared, NoBusy, reset, Delay).await?;
    wlog!(Info, "asic", "{} ASIC(s) found", chain.asic_cnt);
    if chain.asic_cnt == 0 {
        let message = status_text(format_args!("ASIC chain detection failed"));
        status::update(|s| s.asic_status = Some(message));
        Timer::after(RETRY_DELAY).await;
        return Ok(());
    }
    // a nonce every 1.5 to 3 seconds at the hashrate the chain will have
    let difficulty = difficulty_for(frequency, chain.asic_cnt);
    ASIC_DIFFICULTY.store(difficulty, Ordering::Relaxed);
    wlog!(Info, "asic", "ASIC difficulty {}", difficulty);
    configure(&mut chain, frequency, difficulty).await?;
    let mut expected = chain.theoretical_hashrate_ghs() as f32;
    wlog!(
        Info,
        "asic",
        "mining at {} MHz, {} GH/s expected, a new job every {} ms",
        frequency,
        expected,
        job_interval(expected, VERSION_MASK_REQUEST, &chain).as_millis()
    );
    let asics = chain.asic_cnt as u8;
    status::update(|s| {
        s.asic_status = None;
        s.expected_hashrate_ghs = expected;
        s.asic_count = asics;
        s.frequency_mhz = frequency;
    });
    CHIPS_RUNNING.store(true, Ordering::Relaxed);

    let mut book = JobBook::<JOB_IDS>::new();
    let mut ramp: Option<Ramp> = None;
    let mut model = chip_model(frequency);
    // the frequency the chips' hash counting number and the time between two jobs are for, never
    // under the one they run at
    let mut counting_frequency = frequency;
    // the version bits the chips roll
    let mut chip_mask = if board::HW_VERSION_ROLLING {
        VERSION_MASK_REQUEST
    } else {
        0
    };
    // the job id of the last midstate job (chips without hardware version rolling)
    let mut midstate_job: u8 = 0;
    // a raised chip difficulty, taken once the nonces found before it are in
    let mut raised: Option<(u32, Instant)> = None;
    let mut next_job = Instant::now();
    let now = Instant::now().as_millis();
    let mut meter_1m = HashrateMeter::<6>::new(now, BUCKET_10S_MS);
    let mut meter_10m = HashrateMeter::<60>::new(now, BUCKET_10S_MS);
    let mut meter_1h = HashrateMeter::<60>::new(now, BUCKET_1MIN_MS);
    let mut invalid_10m = HashrateMeter::<60>::new(now, BUCKET_10S_MS);
    // Hashes the chips count, in nonces at difficulty 1.
    let mut counters = HashCounters::<{ board::ASIC_COUNT as usize }>::default();
    let mut domain_counters =
        HashCounters::<{ board::ASIC_COUNT as usize * MAX_HASH_DOMAINS }>::default();
    let mut counters_read = Instant::now();
    let mut counted_1m = CounterMeter::<6>::new(now, BUCKET_10S_MS);
    let mut counted_10m = CounterMeter::<60>::new(now, BUCKET_10S_MS);
    let mut counted_1h = CounterMeter::<60>::new(now, BUCKET_1MIN_MS);
    // a hash domain that stops while the others of its chip go on
    let mut domain_watch =
        DomainWatch::<{ board::ASIC_COUNT as usize * MAX_HASH_DOMAINS }>::default();
    let mut next_counters = Instant::now();
    let mut next_status = Instant::now();
    // a core diagnosis, while one runs
    let mut diag: Option<Diag> = None;
    // the slowed cores on the chips, and whether to look again at the plan for them
    let mut tuned: Option<TunePlan> = None;
    let mut retune = coretune::supported();
    // the chips' supply tiers (BM1370: one per hash domain), read one step at a time between the
    // loop's other work: the reading running, its chip and channel
    let tiers_read = reads_tiers();
    let mut tiers = [[f32::NAN; cd::TIERS]; board::ASIC_COUNT as usize];
    let mut tier_read: Option<(SensorRead, usize, usize)> = None;
    let mut next_tiers = Instant::now() + TIER_PERIOD;
    loop {
        if !power::mining() || RESTART_CHAIN.signaled() {
            return Ok(());
        }
        if let Some(dg) = diag.as_mut() {
            match dg.stage {
                DiagStage::Counting => {
                    let end = if cores::stop_asked() {
                        Some(DiagEnd::Stopped)
                    } else if NEW_FREQUENCY.signaled() {
                        Some(DiagEnd::FrequencyChanged)
                    } else if Instant::now() >= dg.deadline {
                        Some(DiagEnd::Completed)
                    } else {
                        None
                    };
                    if let Some(end) = end {
                        set_chip_difficulty(shared, asic_difficulty_now()).await?;
                        dg.d.duration_ms = dg.started.elapsed().as_millis();
                        dg.d.end = Some(end);
                        dg.stage = DiagStage::Draining(Instant::now() + DIAG_DRAIN);
                        cores::set_progress(Some(dg.progress(DiagPhase::Reading)));
                    }
                }
                DiagStage::Draining(until) if Instant::now() >= until => {
                    end_diagnosis(&mut chain, shared, &model, dg).await?;
                    dg.stage = DiagStage::Read;
                }
                _ => {}
            }
        } else if ramp.is_none() && tier_read.is_none() && (retune || coretune::take_changed()) {
            retune = false;
            let wanted = coretune::plan_for(frequency).await;
            if wanted != tuned {
                if let Some(plan) = tuned.take() {
                    untune_cores(&mut chain, shared, &plan).await?;
                }
                if let Some(plan) = wanted {
                    if tune_cores(&mut chain, shared, &model, &plan).await? {
                        tuned = Some(plan);
                    } else {
                        untune_cores(&mut chain, shared, &plan).await?;
                        coretune::pll_failed().await;
                    }
                }
                coretune::set_applied(tuned.is_some());
            }
        }
        if diag.is_none() && ramp.is_none() && raised.is_none() && tier_read.is_none() {
            if let Some(seconds) = cores::take_request() {
                diag = start_diagnosis(&mut chain, shared, &model, seconds, frequency).await?;
                if let (Some(dg), Some(plan)) = (diag.as_mut(), tuned.as_ref()) {
                    dg.d.slowed_cores =
                        plan.chips.iter().map(alloc::vec::Vec::len).sum::<usize>() as u32;
                }
            }
        }
        #[cfg(feature = "lab")]
        if diag.is_none() && tier_read.is_none() {
            if let Some(script) = crate::lab::take() {
                let output = run_lab(&mut chain, shared, &model, &script).await;
                crate::lab::answer(output);
            }
        }
        if tiers_read && diag.is_none() {
            let mut read_one = None;
            if let Some((read, chip, channel)) = tier_read.as_mut() {
                if let Some(mv) = chain.sensor_step(read).await? {
                    if let Some(t) = tiers.get_mut(*chip).and_then(|t| t.get_mut(*channel)) {
                        *t = mv.unwrap_or(f32::NAN);
                    }
                    read_one = Some((*chip, *channel));
                }
            } else if ramp.is_none() && Instant::now() >= next_tiers {
                tier_read = Some((SensorRead::new(0, Sensor::SupplyVoltage(0)), 0, 0));
            }
            if let Some((chip, channel)) = read_one {
                // the next channel, the next chip, or the round's end
                let (chip, channel) = if channel + 1 < cd::TIERS {
                    (chip, channel + 1)
                } else {
                    (chip + 1, 0)
                };
                tier_read = (chip < chain.asic_cnt.min(tiers.len())).then(|| {
                    let sensor = Sensor::SupplyVoltage(channel as u8);
                    (SensorRead::new(chip, sensor), chip, channel)
                });
                if tier_read.is_none() {
                    next_tiers = Instant::now() + TIER_PERIOD;
                }
            }
        }
        // a new frequency waits for the end of a diagnosis, which it ends
        if let Some(target) = diag.is_none().then(|| NEW_FREQUENCY.try_take()).flatten() {
            if !board::LIVE_FREQUENCY && target != frequency {
                wlog!(
                    Info,
                    "asic",
                    "frequency {} MHz to {} MHz: bringing the chain up again",
                    frequency,
                    target
                );
                return Ok(());
            }
            match ramp.as_mut() {
                Some(ramp) => ramp.target = target,
                None if target != frequency => {
                    wlog!(
                        Info,
                        "asic",
                        "frequency {} MHz to {} MHz",
                        frequency,
                        target
                    );
                    // the slowed cores follow PLL1, which the ramp leaves where it is
                    if let Some(plan) = tuned.take() {
                        untune_cores(&mut chain, shared, &plan).await?;
                        coretune::set_applied(false);
                    }
                    ramp = Some(Ramp {
                        target,
                        next: Instant::now(),
                    });
                }
                None => {}
            }
            // before the chips go faster; when they slow down, once they have
            if ramp.is_some() && target > counting_frequency {
                if board::HW_VERSION_ROLLING {
                    let steps = hash_counting(&mut chip_model(target), chip_mask, &chain);
                    set_hash_counting(shared, steps).await?;
                    // a core already past its new number goes on through the other chips'
                    // shares, up to its next job
                    next_job = Instant::now();
                }
                counting_frequency = target;
            }
        }
        if let Some((difficulty, at)) = raised {
            if Instant::now() >= at {
                ASIC_DIFFICULTY.store(difficulty, Ordering::Relaxed);
                raised = None;
            }
        }
        if let Some(r) = ramp.as_mut().filter(|r| Instant::now() >= r.next) {
            if let Some(step) = model.set_hash_freq_next(hertz(r.target)) {
                shared.send(&step.cmd).await?;
                r.next = Instant::now() + Duration::from_millis(u64::from(step.delay_ms));
            } else {
                frequency = r.target;
                if board::HW_VERSION_ROLLING {
                    let steps = hash_counting(&mut model, chip_mask, &chain);
                    set_hash_counting(shared, steps).await?;
                }
                counting_frequency = frequency;
                let reached = model.hash_freq().to_kHz() as f32 / 1000.0;
                ramp = None;
                let difficulty = difficulty_for(reached, chain.asic_cnt);
                let before = asic_difficulty_now();
                if difficulty != before {
                    let mask = TicketMask::from_difficulty(difficulty).val();
                    shared
                        .send(&Command::write_reg(
                            TicketMask::ADDR,
                            mask,
                            Destination::All,
                        ))
                        .await?;
                    wlog!(Info, "asic", "ASIC difficulty {}", difficulty);
                    if difficulty < before {
                        ASIC_DIFFICULTY.store(difficulty, Ordering::Relaxed);
                    } else {
                        // the nonces found before arrive meanwhile
                        raised = Some((difficulty, Instant::now() + RAISE_GRACE));
                    }
                }
                expected = hashrate_ghs(reached, chain.asic_cnt);
                wlog!(
                    Info,
                    "asic",
                    "mining at {} MHz, {} GH/s expected, a new job every {} ms",
                    frequency,
                    expected,
                    job_interval(expected, chip_mask, &chain).as_millis()
                );
                status::update(|s| {
                    s.expected_hashrate_ghs = expected;
                    s.frequency_mhz = frequency;
                });
                let asked = power::target().1;
                if asked != frequency {
                    // changed again at the end of the ramp
                    NEW_FREQUENCY.signal(asked);
                }
                retune = coretune::supported();
            }
        }
        let (asics, interval) = (chain.asic_cnt, chain.asic_addr_interval);
        while let Some(resp) = chain.poll_response().await? {
            let now = Instant::now().as_millis();
            let counting = diag.as_mut().map(|dg| Counting {
                d: &mut dg.d,
                model: &model,
                chips: asics,
                interval,
            });
            match handle_response(&book, resp, counting) {
                Some(Ok(difficulty)) => {
                    // in nonces of difficulty 1: the chips' difficulty can change
                    let weight = asic_difficulty_now();
                    meter_1m.record_n(now, weight);
                    meter_10m.record_n(now, weight);
                    meter_1h.record_n(now, weight);
                    status::update(|s| {
                        s.nonces_valid += 1;
                        s.best_difficulty = s.best_difficulty.max(difficulty);
                        s.best_difficulty_ever = s.best_difficulty_ever.max(difficulty);
                        s.total_hashes += asic_difficulty_now() as f64 * HASHES_PER_DIFFICULTY;
                        if s.network_difficulty > 0.0 && difficulty >= s.network_difficulty {
                            s.block_found += 1;
                            s.show_new_block = true;
                        }
                    });
                }
                Some(Err(())) => {
                    invalid_10m.record_n(now, asic_difficulty_now());
                    status::update(|s| s.nonces_invalid += 1);
                }
                None => {}
            }
        }
        if diag
            .as_ref()
            .is_some_and(|dg| matches!(dg.stage, DiagStage::Read))
        {
            if let Some(dg) = diag.take() {
                cores::finish(dg.d).await;
            }
        }
        // during a diagnosis the nonces of several chips at difficulty 1 would overflow the
        // responses the chain keeps while it waits for a register
        let read_counters = diag.is_none() || chain.asic_cnt == 1;
        if board::HASH_COUNTERS && read_counters && Instant::now() >= next_counters {
            let seconds = counters_read.elapsed().as_millis() as f32 / 1000.0;
            counters_read = Instant::now();
            let ghs = |counts: u32| {
                if seconds > 0.0 {
                    counts as f32 * HASHES_PER_COUNT as f32 / seconds / 1e9
                } else {
                    0.0
                }
            };
            let mut counts = 0u32;
            let mut chips = heapless::Vec::<ChipHashrate, { board::ASIC_COUNT as usize }>::new();
            for i in 0..chain.asic_cnt {
                let mut chip = ChipHashrate::default();
                if let Some(value) = chain.read_hash_counter(i).await? {
                    let delta = counters.delta(i, value);
                    counts = counts.saturating_add(delta);
                    chip.total = ghs(delta);
                }
                if let Some(value) = chain.read_register(i, NONCE_ERROR_COUNTER).await? {
                    chip.error_count = value;
                }
                if let Some(values) = chain.read_hash_domain_counters(i).await? {
                    for (d, value) in values.iter().enumerate() {
                        let delta = domain_counters.delta(i * MAX_HASH_DOMAINS + d, *value);
                        let _ = chip.domains.push(ghs(delta));
                    }
                }
                if let Some(chip_tiers) = tiers.get(i).filter(|_| tiers_read) {
                    for &mv in chip_tiers {
                        let _ = chip.tiers.push(mv);
                    }
                }
                let _ = chips.push(chip);
            }
            let mut stopped = None;
            if ramp.is_some() {
                domain_watch.clear();
            } else {
                for (i, chip) in chips.iter().enumerate() {
                    if let Some(d) = domain_watch.reading_with_tiers(
                        i,
                        MAX_HASH_DOMAINS,
                        &chip.domains,
                        &chip.tiers,
                    ) {
                        stopped.get_or_insert((i, d, chip.domains.clone(), chip.tiers.clone()));
                    }
                }
            }
            let at = Instant::now().as_millis();
            status::update(|s| {
                s.chip_hashrates = chips;
                s.chip_hashrates_at_ms = at;
                s.counted_hashes += f64::from(counts) * HASHES_PER_COUNT as f64;
                if stopped.is_some() {
                    s.domain_stops += 1;
                }
            });
            let now = Instant::now().as_millis();
            counted_1m.record(now, counts);
            counted_10m.record(now, counts);
            counted_1h.record(now, counts);
            next_counters = Instant::now() + COUNTER_PERIOD;
            if let Some((chip, domain, rates, chip_tiers)) = stopped {
                let now_s = (Instant::now().as_secs() as u32).max(1);
                let last = DOMAIN_RESTART_S.load(Ordering::Relaxed);
                // slowed cores can starve another domain: the chain comes back without them
                let dropped = tuned.is_some() && coretune::domain_stopped(chip, domain).await;
                if dropped || last == 0 || now_s - last >= DOMAIN_RESTART_INTERVAL.as_secs() as u32
                {
                    DOMAIN_RESTART_S.store(now_s, Ordering::Relaxed);
                    if chip_tiers.is_empty() {
                        wlog!(
                            Warn,
                            "asic",
                            "chip {} hash domain {} stopped (domains {} GH/s): restarting the chain",
                            chip,
                            domain,
                            Whole(&rates)
                        );
                    } else {
                        wlog!(
                            Warn,
                            "asic",
                            "chip {} hash domain {} stopped (domains {} GH/s, tiers {} mV): restarting the chain",
                            chip,
                            domain,
                            Whole(&rates),
                            Whole(&chip_tiers)
                        );
                    }
                    return Ok(());
                }
                warn!(
                    "chip {} hash domain {} stopped, the chain restarted less than {} min ago",
                    chip,
                    domain,
                    DOMAIN_RESTART_INTERVAL.as_secs() / 60
                );
            }
        }
        if Instant::now() >= next_status {
            let now = Instant::now().as_millis();
            let nonce_10m = meter_10m.ghs(now, 1);
            let (h1, h10, h60) = if board::HASH_COUNTERS {
                (
                    counted_1m.ghs(now),
                    counted_10m.ghs(now),
                    counted_1h.ghs(now),
                )
            } else {
                (meter_1m.ghs(now, 1), nonce_10m, meter_1h.ghs(now, 1))
            };
            let invalid = invalid_10m.ghs(now, 1);
            let errors = if nonce_10m + invalid > 0.0 {
                invalid / (nonce_10m + invalid) * 100.0
            } else {
                0.0
            };
            status::update(|s| {
                s.hashrate_ghs = h10 as f32;
                s.hashrate_1m = h1 as f32;
                s.hashrate_10m = h10 as f32;
                s.hashrate_1h = h60 as f32;
                s.error_percentage = errors as f32;
            });
            if let Some(dg) = diag
                .as_ref()
                .filter(|dg| matches!(dg.stage, DiagStage::Counting))
            {
                cores::set_progress(Some(dg.progress(DiagPhase::Counting)));
            }
            next_status = Instant::now() + STATUS_PERIOD;
        }
        if CLEAN_JOBS.signaled() {
            CLEAN_JOBS.reset();
            book.clear();
            next_job = Instant::now();
        }
        if Instant::now() >= next_job {
            if let Ok(job) = JOBS.try_receive() {
                let mask = job.version_mask & VERSION_MASK_REQUEST;
                if board::HW_VERSION_ROLLING && ramp.is_some() && mask != chip_mask {
                    // with the number the chips have, not that of the frequency the ramp is at
                    wlog!(Info, "asic", "version mask {:#010x}", mask);
                    let steps = hash_counting(&mut chip_model(counting_frequency), mask, &chain);
                    set_hash_counting(shared, steps).await?;
                    chip_mask = mask;
                }
                let id = send_work(
                    &mut chain,
                    shared,
                    &mut model,
                    &mut chip_mask,
                    &mut midstate_job,
                    &job,
                )
                .await?;
                let hashrate = if ramp.is_some() {
                    expected.max(hashrate_ghs(counting_frequency, chain.asic_cnt))
                } else {
                    expected
                };
                // a job that rolls fewer versions lasts less
                next_job = Instant::now() + job_interval(hashrate, job.version_mask, &chain);
                LAST_JOB_MS.store(Instant::now().as_millis() as u32, Ordering::Relaxed);
                book.insert(id, job);
            }
        }
        let now = Instant::now();
        let poll = now
            + if diag.is_some() {
                DIAG_POLL_PERIOD
            } else {
                POLL_PERIOD
            };
        // the next job is sent on time, not up to a polling period late
        Timer::at(if next_job > now {
            poll.min(next_job)
        } else {
            poll
        })
        .await;
    }
}

/// A core diagnosis in progress (`miner_core::core_diag`).
struct Diag {
    d: Box<Diagnosis>,
    /// When the chips went to difficulty 1, and when the window ends.
    started: Instant,
    deadline: Instant,
    /// The chain's dropped bytes and the UART's receive errors at the start.
    dropped: usize,
    line_errors: u32,
    stage: DiagStage,
}

enum DiagStage {
    Counting,
    /// The chips' difficulty back, the nonces found before still arriving until then.
    Draining(Instant),
    /// The cores read: done once the responses kept meanwhile are counted.
    Read,
}

impl Diag {
    fn progress(&self, phase: DiagPhase) -> DiagProgress {
        DiagProgress {
            phase,
            elapsed_s: self.started.elapsed().as_secs() as u32,
            duration_s: self.d.asked_s,
            nonces: self.d.nonces(),
        }
    }
}

/// Where a core diagnosis counts a nonce: its chip and core.
struct Counting<'a> {
    d: &'a mut Diagnosis,
    model: &'a board::Asic,
    chips: usize,
    interval: usize,
}

impl Counting<'_> {
    fn record(&mut self, nonce: u32, valid: Option<bool>) {
        let chip = if self.chips == 1 {
            Some(0)
        } else {
            self.model
                .nonce_chip_index(nonce, board::HW_VERSION_ROLLING, self.chips, self.interval)
        };
        self.d.record(chip, self.model.nonce_core(nonce), valid);
    }
}

/// Whether the board's chips read their supply tiers (the BM1370's four hash domains in series).
fn reads_tiers() -> bool {
    board::Asic::default()
        .supply_voltage_next(Destination::Chip(0), 0)
        .is_some()
}

/// Writes the chips' ticket mask: they return the nonces of `difficulty` and above.
async fn set_chip_difficulty(
    shared: SharedUart<'_, '_>,
    difficulty: u32,
) -> Result<(), ChainError> {
    shared
        .send(&Command::write_reg(
            TicketMask::ADDR,
            TicketMask::from_difficulty(difficulty).val(),
            Destination::All,
        ))
        .await
}

/// A chip's hit counter and the hits it dropped.
async fn read_chip_counters(
    chain: &mut AsicChain<'_, '_, '_>,
    chip: usize,
) -> Result<cd::ChipCounters, ChainError> {
    Ok(cd::ChipCounters {
        hits: chain.read_hash_counter(chip).await?,
        errors: chain.read_register(chip, NONCE_ERROR_COUNTER).await?,
    })
}

/// Starts a core diagnosis of `seconds`: each core's hit count read where the chips have one,
/// then the chips at difficulty 1. `None` when the cores cannot be read.
async fn start_diagnosis(
    chain: &mut AsicChain<'_, '_, '_>,
    shared: SharedUart<'_, '_>,
    model: &board::Asic,
    seconds: u32,
    frequency: f32,
) -> Result<Option<Diag>, ChainError> {
    cores::set_progress(Some(DiagProgress {
        phase: DiagPhase::Starting,
        elapsed_s: 0,
        duration_s: seconds,
        nonces: 0,
    }));
    let line_errors = RX_ERRORS.load(Ordering::Relaxed);
    let core_count = model.core_count();
    let domains = model.hash_domain_counter_regs().len().max(1);
    let chips = chain.asic_cnt;
    let readings = system::boxed_slice_external(chips * core_count, CoreReading::default());
    let mut d = system::boxed_external(|| {
        Diagnosis::new(readings, chips, core_count, domains, seconds, frequency)
    });
    d.set_small_cores(cores::small_cores());
    d.core_counts = cores::counts_cores();
    if d.core_counts {
        if !chain.enable_core_reads(true).await? {
            cores::interrupt("A chip did not answer").await;
            return Ok(None);
        }
        let mut counts = alloc::vec![None; core_count];
        let mut answered = 0;
        for i in 0..d.chips() {
            d.rx_errors += read_core_values(chain, i, GoldTicketCnt(0), &mut counts).await?;
            answered += counts.iter().flatten().count();
            d.set_counts(i, false, &counts);
            let counters = read_chip_counters(chain, i).await?;
            d.set_counters(i, false, counters);
        }
        chain.enable_core_reads(false).await?;
        if answered == 0 {
            cores::interrupt("No core answered").await;
            return Ok(None);
        }
        wlog!(
            Info,
            "cores",
            "core diagnosis: {} cores of {} chip(s) read, chips at difficulty 1 for {} s",
            answered,
            d.chips(),
            seconds
        );
    } else {
        wlog!(
            Info,
            "cores",
            "core diagnosis: the nonces of {} chip(s) counted by core, chips at difficulty 1 for {} s",
            d.chips(),
            seconds
        );
    }
    set_chip_difficulty(shared, 1).await?;
    let started = Instant::now();
    let diag = Diag {
        d,
        started,
        deadline: started + Duration::from_secs(u64::from(seconds)),
        dropped: chain.rx_dropped_bytes(),
        line_errors,
        stage: DiagStage::Counting,
    };
    cores::set_progress(Some(diag.progress(DiagPhase::Counting)));
    Ok(Some(diag))
}

/// Reads the cores at the end of a diagnosis, where the chips have hit counts: every core's hit
/// count and its chip's counters first, then the cores' hash clocks.
async fn end_diagnosis(
    chain: &mut AsicChain<'_, '_, '_>,
    shared: SharedUart<'_, '_>,
    model: &board::Asic,
    diag: &mut Diag,
) -> Result<(), ChainError> {
    let d = &mut diag.d;
    let core_count = d.cores();
    if d.core_counts && chain.enable_core_reads(true).await? {
        let mut counts = alloc::vec![None; core_count];
        for i in 0..d.chips() {
            d.rx_errors += read_core_values(chain, i, GoldTicketCnt(0), &mut counts).await?;
            d.set_counts(i, true, &counts);
            let counters = read_chip_counters(chain, i).await?;
            d.set_counters(i, true, counters);
        }
        let mut clocks = alloc::vec![None; core_count];
        for i in 0..d.chips() {
            let chip = (i * chain.asic_addr_interval) as u8;
            write_cores(shared, chip, HashClockCtrlV2(1)).await?;
            Timer::after(CORE_MEASURE_DELAY).await;
            let read = read_core_values(chain, i, HashClockCounterV2(0), &mut counts).await;
            write_cores(shared, chip, HashClockCtrlV2(0)).await?;
            d.rx_errors += read?;
            for (clock, count) in clocks.iter_mut().zip(&counts) {
                *clock = count
                    .and_then(|c| model.core_hash_clock_freq(c))
                    .map(|f| f.to_kHz() as f32 / 1000.0);
            }
            d.set_clocks(i, &clocks);
        }
        chain.enable_core_reads(false).await?;
    }
    if reads_tiers() {
        for i in 0..d.chips() {
            for channel in 0..cd::TIERS {
                let mv = chain.read_chip_supply_voltage(i, channel as u8).await?;
                d.set_tier(i, channel, mv);
            }
        }
    }
    d.dropped_bytes = chain.rx_dropped_bytes().saturating_sub(diag.dropped) as u32;
    d.rx_errors += RX_ERRORS
        .load(Ordering::Relaxed)
        .wrapping_sub(diag.line_errors);
    Ok(())
}

/// Reads `reg` on every core of chip `chip` into `values`, by core. Their answers come back to
/// back, which the UART's receive FIFO may not hold: a receive error is counted, not a chain
/// error, and the cores whose answer is missing are read again one at a time, all of them together
/// first when none answered. Returns the receive errors.
async fn read_core_values<R: CoreRegister + Copy>(
    chain: &mut AsicChain<'_, '_, '_>,
    chip: usize,
    reg: R,
    values: &mut [Option<u16>],
) -> Result<u32, ChainError> {
    values.fill(None);
    let mut errors = 0;
    for _ in 0..2 {
        match chain.read_core_register(chip, None, reg, values).await {
            Ok(_) => {}
            Err(bm13xx_chain::Error::Io(_)) => errors += 1,
            Err(e) => return Err(e),
        }
        if values.iter().any(Option::is_some) {
            break;
        }
    }
    // answers are also lost without an error; a chip none of whose cores answered twice is silent
    if values.iter().all(Option::is_none) {
        return Ok(errors);
    }
    for core in 0..values.len() {
        if values[core].is_some() {
            continue;
        }
        match chain
            .read_core_register(chip, Some(core as u16), reg, values)
            .await
        {
            Ok(_) => {}
            Err(bm13xx_chain::Error::Io(_)) => errors += 1,
            Err(e) => return Err(e),
        }
    }
    Ok(errors)
}

/// Values rounded to whole numbers, separated by spaces, so that a log line keeps to the web
/// log's line length.
struct Whole<'a>(&'a [f32]);

impl core::fmt::Display for Whole<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for (i, v) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{v:.0}")?;
        }
        Ok(())
    }
}

/// A core register by its number, for the lab commands.
#[cfg(feature = "lab")]
#[derive(Clone, Copy)]
struct RawCoreReg(u8, u8);

#[cfg(feature = "lab")]
impl CoreRegister for RawCoreReg {
    fn id(&self) -> u8 {
        self.0
    }
    fn val(&self) -> u8 {
        self.1
    }
}

/// Runs a lab script (`crate::lab`) on the chain, each command echoed before its output.
#[cfg(feature = "lab")]
async fn run_lab(
    chain: &mut AsicChain<'_, '_, '_>,
    shared: SharedUart<'_, '_>,
    model: &board::Asic,
    script: &str,
) -> alloc::string::String {
    let mut out = alloc::string::String::new();
    for line in script.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let _ = writeln!(out, "> {line}");
        match lab_command(chain, shared, model, line, &mut out).await {
            Ok(()) => {}
            Err(LabError::Usage(usage)) => {
                let _ = writeln!(out, "usage: {usage}");
            }
            Err(LabError::Chain(e)) => {
                let _ = writeln!(out, "chain error: {e:?}");
            }
        }
    }
    out
}

#[cfg(feature = "lab")]
enum LabError {
    Usage(&'static str),
    Chain(ChainError),
}

#[cfg(feature = "lab")]
impl From<ChainError> for LabError {
    fn from(e: ChainError) -> Self {
        LabError::Chain(e)
    }
}

/// Writes `values`, by core, as runs of cores with the same value.
#[cfg(feature = "lab")]
fn write_runs<T: PartialEq + Copy>(
    out: &mut alloc::string::String,
    values: &[Option<T>],
    show: impl Fn(&mut alloc::string::String, T),
) {
    let mut start = 0;
    while start < values.len() {
        let mut end = start;
        while end + 1 < values.len() && values[end + 1] == values[start] {
            end += 1;
        }
        if end == start {
            let _ = write!(out, "{start}:");
        } else {
            let _ = write!(out, "{start}-{end}:");
        }
        match values[start] {
            Some(v) => show(out, v),
            None => out.push('-'),
        }
        out.push(if end + 1 < values.len() { ' ' } else { '\n' });
        start = end + 1;
    }
}

#[cfg(feature = "lab")]
async fn lab_command(
    chain: &mut AsicChain<'_, '_, '_>,
    shared: SharedUart<'_, '_>,
    model: &board::Asic,
    line: &str,
    out: &mut alloc::string::String,
) -> Result<(), LabError> {
    use crate::lab::number;
    let mut words = line.split_whitespace();
    let command = words.next().unwrap_or("");
    let args: heapless::Vec<&str, 6> = words.take(6).collect();
    let arg = |i: usize, usage: &'static str| -> Result<u32, LabError> {
        args.get(i)
            .and_then(|a| number(a))
            .ok_or(LabError::Usage(usage))
    };
    let interval = chain.asic_addr_interval;
    let chips = chain.asic_cnt;
    // a chip by its index, or every chip
    let destination = |a: Option<&&str>, usage: &'static str| -> Result<Destination, LabError> {
        match a {
            Some(&"*") => Ok(Destination::All),
            Some(a) => number(a)
                .filter(|&i| (i as usize) < chips)
                .map(|i| Destination::Chip((i as usize * interval) as u8))
                .ok_or(LabError::Usage(usage)),
            None => Err(LabError::Usage(usage)),
        }
    };
    let chip = |usage: &'static str| -> Result<usize, LabError> {
        arg(0, usage)
            .ok()
            .map(|i| i as usize)
            .filter(|&i| i < chips)
            .ok_or(LabError::Usage(usage))
    };
    match command {
        "w" => {
            const USAGE: &str = "w CHIP|* REG VALUE";
            let dest = destination(args.first(), USAGE)?;
            let reg = arg(1, USAGE)? as u8;
            let value = arg(2, USAGE)?;
            shared.send(&Command::write_reg(reg, value, dest)).await?;
            let _ = writeln!(out, "ok");
        }
        "r" => {
            const USAGE: &str = "r CHIP REG";
            let i = chip(USAGE)?;
            let reg = arg(1, USAGE)? as u8;
            match chain.read_register(i, reg).await? {
                Some(v) => {
                    let _ = writeln!(out, "{v:#010x}");
                }
                None => {
                    let _ = writeln!(out, "no answer");
                }
            }
        }
        "cw" => {
            const USAGE: &str = "cw CHIP|* CORE|* REG VALUE";
            let dest = destination(args.first(), USAGE)?;
            let reg = arg(2, USAGE)? & 0x1F;
            let value = arg(3, USAGE)? & 0xFF;
            let word = match args.get(1) {
                Some(&"*") => 0x8000_8000 | reg << 8 | value,
                Some(core) => {
                    let core = number(core).ok_or(LabError::Usage(USAGE))? & 0xFF;
                    core << 16 | 0x8000 | reg << 8 | value
                }
                None => return Err(LabError::Usage(USAGE)),
            };
            shared
                .send(&Command::write_reg(CoreRegisterControl::ADDR, word, dest))
                .await?;
            let _ = writeln!(out, "ok ({word:#010x})");
        }
        "cr" => {
            const USAGE: &str = "cr CHIP CORE|* REG [DATA]";
            let i = chip(USAGE)?;
            let reg = RawCoreReg(
                (arg(2, USAGE)? & 0x1F) as u8,
                args.get(3).and_then(|a| number(a)).unwrap_or(0) as u8,
            );
            let mut values = alloc::vec![None; model.core_count()];
            if !chain.enable_core_reads(true).await? {
                let _ = writeln!(out, "the core read gate did not open");
                return Ok(());
            }
            let read = match args.get(1) {
                Some(&"*") => read_core_values(chain, i, reg, &mut values)
                    .await
                    .map(|_| ()),
                Some(core) => {
                    let core = number(core).ok_or(LabError::Usage(USAGE))? as u16;
                    chain
                        .read_core_register(i, Some(core), reg, &mut values)
                        .await
                        .map(|_| ())
                }
                None => Err(LabError::Usage(USAGE))?,
            };
            chain.enable_core_reads(false).await?;
            read?;
            write_runs(out, &values, |out, v| {
                let _ = write!(out, "{v:#06x}");
            });
        }
        "clk" => {
            const USAGE: &str = "clk CHIP";
            let i = chip(USAGE)?;
            let address = (i * interval) as u8;
            let mut counts = alloc::vec![None; model.core_count()];
            if !chain.enable_core_reads(true).await? {
                let _ = writeln!(out, "the core read gate did not open");
                return Ok(());
            }
            write_cores(shared, address, RawCoreReg(3, 1)).await?;
            Timer::after(CORE_MEASURE_DELAY).await;
            let read = read_core_values(chain, i, RawCoreReg(4, 0), &mut counts).await;
            write_cores(shared, address, RawCoreReg(3, 0)).await?;
            chain.enable_core_reads(false).await?;
            read?;
            let clocks: alloc::vec::Vec<Option<u32>> = counts
                .iter()
                .map(|c| {
                    c.and_then(|c| model.core_hash_clock_freq(c))
                        .map(|f| (f.to_kHz() / 100) as u32)
                })
                .collect();
            write_runs(out, &clocks, |out, tenths| {
                let _ = write!(out, "{}.{}", tenths / 10, tenths % 10);
            });
        }
        "adc" => {
            const USAGE: &str = "adc CHIP CHANNEL";
            let i = chip(USAGE)?;
            let channel = arg(1, USAGE)? as u8;
            match chain.read_chip_supply_voltage(i, channel).await? {
                Some(mv) => {
                    let _ = writeln!(out, "{mv:.1} mV");
                }
                None => {
                    let _ = writeln!(out, "no reading");
                }
            }
        }
        "sleep" => {
            const USAGE: &str = "sleep MS";
            let ms = arg(0, USAGE)?.min(10_000);
            Timer::after_millis(u64::from(ms)).await;
            let _ = writeln!(out, "ok");
        }
        _ => {
            return Err(LabError::Usage(
                "w, r, cw, cr, clk, adc or sleep (see lab.rs)",
            ))
        }
    }
    Ok(())
}

/// How long PLL1 takes to lock.
const PLL_LOCK: Duration = Duration::from_millis(50);

/// PLL1's parameter for `mhz` MHz, the chips' reference clock and PLL0's form, or `None` when no
/// parameter gives it within 1 MHz or the chips have no clock per core.
#[cfg(any(feature = "asic-bm1368", feature = "asic-bm1370"))]
fn pll1_parameter(model: &board::Asic, mhz: f32) -> Option<u32> {
    let mut pll = model.plls[0];
    pll.set_frequency(model.input_clock_freq, 0, hertz(mhz), false);
    let reached = pll.frequency(model.input_clock_freq, 0).to_kHz() as f32 / 1000.0;
    ((reached - mhz).abs() < 1.0).then(|| pll.parameter_to_write())
}

#[cfg(not(any(feature = "asic-bm1368", feature = "asic-bm1370")))]
fn pll1_parameter(_model: &board::Asic, _mhz: f32) -> Option<u32> {
    None
}

/// Puts the cores of `plan` on PLL1, set to the plan's slower clock, each chip's `CLK_SEL` enable
/// cleared so that the chip leaves them there. False when a chip's PLL1 does not lock.
async fn tune_cores(
    chain: &mut AsicChain<'_, '_, '_>,
    shared: SharedUart<'_, '_>,
    model: &board::Asic,
    plan: &TunePlan,
) -> Result<bool, ChainError> {
    let Some(parameter) = pll1_parameter(model, plan.clock_mhz()) else {
        return Ok(false);
    };
    let (asics, interval) = (chain.asic_cnt, chain.asic_addr_interval);
    for (i, cores) in plan.chips.iter().enumerate().take(asics) {
        if cores.is_empty() {
            continue;
        }
        let chip = Destination::Chip((i * interval) as u8);
        shared
            .send(&Command::write_reg(PLL1Parameter::ADDR, parameter, chip))
            .await?;
        Timer::after(PLL_LOCK).await;
        let locked = chain
            .read_register(i, PLL1Parameter::ADDR)
            .await?
            .is_some_and(|v| v & (1 << 31) != 0);
        let Some(auto) = chain.read_register(i, AutoWorkCfg::ADDR).await? else {
            return Ok(false);
        };
        if !locked {
            wlog!(
                Warn,
                "cores",
                "chip {}: PLL1 did not lock at {} MHz",
                i,
                plan.clock_mhz()
            );
            return Ok(false);
        }
        let auto = AutoWorkCfg(auto).set_clk_sel_en(false).val();
        shared
            .send(&Command::write_reg(AutoWorkCfg::ADDR, auto, chip))
            .await?;
        for slowed in cores {
            let mut clock = ClockSelectCtrl(0);
            clock.set_clk_sel(1);
            chain
                .write_core_register(i, Some(slowed.core), clock)
                .await?;
        }
    }
    wlog!(
        Info,
        "cores",
        "{} core(s) on PLL1 at {} MHz",
        plan.chips.iter().map(alloc::vec::Vec::len).sum::<usize>(),
        plan.clock_mhz()
    );
    Ok(true)
}

/// Takes every core of the chips of `plan` back to PLL0, each chip's `CLK_SEL` enable set again.
async fn untune_cores(
    chain: &mut AsicChain<'_, '_, '_>,
    shared: SharedUart<'_, '_>,
    plan: &TunePlan,
) -> Result<(), ChainError> {
    let (asics, interval) = (chain.asic_cnt, chain.asic_addr_interval);
    for (i, cores) in plan.chips.iter().enumerate().take(asics) {
        if cores.is_empty() {
            continue;
        }
        chain
            .write_core_register(i, None, ClockSelectCtrl(0))
            .await?;
        if let Some(auto) = chain.read_register(i, AutoWorkCfg::ADDR).await? {
            let auto = AutoWorkCfg(auto).set_clk_sel_en(true).val();
            let chip = Destination::Chip((i * interval) as u8);
            shared
                .send(&Command::write_reg(AutoWorkCfg::ADDR, auto, chip))
                .await?;
        }
    }
    Ok(())
}

/// Writes `reg` to every core of the chip at address `chip`.
async fn write_cores(
    shared: SharedUart<'_, '_>,
    chip: u8,
    reg: impl CoreRegister,
) -> Result<(), ChainError> {
    shared
        .send(&Command::write_reg(
            CoreRegisterControl::ADDR,
            CoreRegisterControl::write_core_reg(0, reg),
            Destination::Chip(chip),
        ))
        .await
}

/// Sends `job` to the chips and returns the job id it went with. With hardware version rolling the
/// chips roll the bits the job allows, their mask (`chip_mask`) changed first when it differs;
/// without, a midstate goes to each small core of a core, each of its own version.
async fn send_work(
    chain: &mut AsicChain<'_, '_, '_>,
    shared: SharedUart<'_, '_>,
    model: &mut board::Asic,
    chip_mask: &mut u32,
    midstate_job: &mut u8,
    job: &MiningJob,
) -> Result<u8, ChainError> {
    if board::HW_VERSION_ROLLING {
        let mask = job.version_mask & VERSION_MASK_REQUEST;
        if mask != *chip_mask {
            wlog!(Info, "asic", "version mask {:#010x}", mask);
            set_hash_counting(shared, hash_counting(model, mask, chain)).await?;
            *chip_mask = mask;
        }
        chain
            .send_job(
                job.version,
                job.prev_blockhash_display(),
                job.merkle_root_display(),
                job.nbits,
                job.ntime,
            )
            .await
    } else {
        *midstate_job = (*midstate_job + 1) % JOB_IDS as u8;
        let frame = Command::job_midstate(
            *midstate_job,
            job.nbits,
            job.ntime,
            midstate::merkle_root_end(job),
            midstate::midstates(job, job.version_mask, MAX_MIDSTATES),
            MAX_MIDSTATES,
        );
        shared.send(&frame).await?;
        Ok(*midstate_job)
    }
}

/// The message for the ASIC status screen, cut to the status text's length.
fn status_text(args: core::fmt::Arguments) -> String<128> {
    let mut long = String::<256>::new();
    let _ = long.write_fmt(args);
    let mut text = String::new();
    for c in long.chars() {
        if text.push(c).is_err() {
            break;
        }
    }
    text
}

/// Whether the chips are mining: set once the bring-up is done, cleared whenever the chain is reset.
/// A chip's temperature diode reads only once its bring-up has configured it.
static CHIPS_RUNNING: AtomicBool = AtomicBool::new(false);

/// Whether the chips are mining, their bring-up done.
pub fn chips_running() -> bool {
    CHIPS_RUNNING.load(Ordering::Relaxed)
}

/// When the chips last got a job (ms since boot, wrapping).
static LAST_JOB_MS: AtomicU32 = AtomicU32::new(0);
/// The chips have work while they got a job this recently (ms): jobs come at least every 2 s.
const WORK_RECENT_MS: u32 = 5_000;

/// Whether the chips are mining with work: brought up, a pool session on, and a job sent
/// recently.
pub fn has_work() -> bool {
    let since =
        (Instant::now().as_millis() as u32).wrapping_sub(LAST_JOB_MS.load(Ordering::Relaxed));
    chips_running() && since < WORK_RECENT_MS && status::with(|s| s.pool_connected)
}

/// The chips' difficulty (ticket mask), chosen at each bring-up from the expected hashrate.
static ASIC_DIFFICULTY: AtomicU32 = AtomicU32::new(board::ASIC_DIFFICULTY);

/// The chips' difficulty: they only report nonces at least this difficult.
pub fn asic_difficulty_now() -> u32 {
    ASIC_DIFFICULTY.load(Ordering::Relaxed)
}

/// The register counting a chip's nonce errors.
const NONCE_ERROR_COUNTER: u8 = 0x4C;

/// A nonce response's fields.
struct NonceResponse {
    job_id: usize,
    nonce: u32,
    /// The version bits the chip rolled, with hardware version rolling.
    version_bits: Option<u32>,
    /// The midstate it hashed, without.
    midstate: Option<usize>,
    small_core: usize,
}

fn nonce_response(resp: &ResponseType) -> Option<NonceResponse> {
    match resp {
        ResponseType::JobVer(r) => Some(NonceResponse {
            job_id: r.job_id,
            nonce: r.nonce,
            version_bits: Some(r.version_bit),
            midstate: None,
            small_core: r.small_core_id,
        }),
        // a midstate job: the small core that found it hashed its own midstate
        ResponseType::Job(r) => Some(NonceResponse {
            job_id: r.job_id,
            nonce: r.nonce,
            version_bits: None,
            midstate: Some(r.small_core_id),
            small_core: r.small_core_id,
        }),
        ResponseType::Reg(_) => None,
    }
}

/// Rebuilds the header the chip hashed for `job` and measures it.
fn check_job_nonce(job: &MiningJob, n: &NonceResponse) -> CheckedNonce {
    let mask = job.version_mask;
    let version_bits = n.version_bits.or_else(|| {
        n.midstate
            .filter(|_| mask != 0)
            .map(|i| midstate::version_of(job.version, mask, i))
    });
    check_nonce(job, n.nonce, version_bits, mask)
}

/// Checks a nonce returned by a chip and queues it as a share if the pool wants it. Returns the
/// nonce difficulty when it is valid, an error when it is not, `None` for other responses. During
/// a core diagnosis (`counting`) every nonce is counted by its core, and those under the chips'
/// usual difficulty go no further.
fn handle_response(
    book: &JobBook<JOB_IDS>,
    resp: ResponseType,
    mut counting: Option<Counting>,
) -> Option<Result<f64, ()>> {
    let found_us = embassy_time::Instant::now().as_micros();
    let Some(n) = nonce_response(&resp) else {
        if let ResponseType::Reg(r) = resp {
            debug!("register response: {}", r);
        }
        return None;
    };
    let nonce = n.nonce;
    let Some(job) = book.get(n.job_id as u8) else {
        match counting.as_mut() {
            Some(c) => c.record(nonce, None),
            None => {
                warn!("nonce {:#010x} for unknown job id {}", nonce, n.job_id);
                #[cfg(feature = "lab")]
                wlog!(
                    Warn,
                    "asic",
                    "nonce {:08x} for unknown job id {}",
                    nonce,
                    n.job_id
                );
            }
        }
        return None;
    };
    let checked = check_job_nonce(job, &n);
    let pool_difficulty = job.share_difficulty(POOL_DIFFICULTY.lock(Cell::get));
    let below = checked.difficulty < asic_difficulty_now() as f64;
    if let Some(c) = counting.as_mut() {
        let valid = activity::meets_difficulty_1(&checked.hash);
        c.record(nonce, Some(valid));
        if below && valid {
            // the diagnosis's own, under the chips' usual difficulty
            return None;
        }
    }
    if below {
        // the chips only report nonces above their ticket mask
        warn!(
            "invalid nonce {:#010x} (difficulty {}): wrong job data or hardware error",
            nonce, checked.difficulty
        );
        #[cfg(feature = "lab")]
        wlog!(
            Warn,
            "asic",
            "invalid nonce {:08x} id {} ms {} d {}",
            nonce,
            n.job_id,
            n.midstate.map_or(-1, |m| m as i32),
            checked.difficulty
        );
        return Some(Err(()));
    }
    if crate::selftest::active() {
        // the self-test's job: no share, no record
        crate::selftest::record_nonce();
        return None;
    }
    stats::score(score_entry(
        job,
        nonce,
        checked.difficulty,
        checked.version_bits,
    ));
    info!(
        "nonce {:#010x}: difficulty {} (pool {})",
        nonce, checked.difficulty, pool_difficulty
    );
    #[cfg(feature = "lab")]
    wlog!(
        Info,
        "asic",
        "nonce {:08x} id {} ms {} job {} en2 {} vb {:08x} d {:.0} need {:.0}",
        nonce,
        n.job_id,
        n.midstate.map_or(-1, |m| m as i32),
        job.pool_job_id,
        crate::pool::lab_hex(&job.extranonce2),
        checked.version_bits.unwrap_or(0),
        checked.difficulty,
        pool_difficulty
    );
    if checked.difficulty >= pool_difficulty {
        let share = Share {
            job_id: job.pool_job_id.clone(),
            extranonce2: job.extranonce2.clone(),
            ntime: job.ntime,
            nonce,
            version: checked.version,
            version_bits: checked.version_bits,
            found_us,
        };
        if SHARES.try_send(share).is_err() {
            warn!("share queue full, dropping a share");
        }
    }
    Some(Ok(checked.difficulty))
}

fn score_entry(job: &MiningJob, nonce: u32, difficulty: f64, version_bits: Option<u32>) -> Entry {
    let mut extranonce2 = String::<64>::new();
    for b in &job.extranonce2 {
        let _ = write!(extranonce2, "{b:02x}");
    }
    Entry {
        difficulty,
        job_id: Entry::field(&job.pool_job_id),
        extranonce2: Entry::field(&extranonce2),
        ntime: job.ntime,
        nonce,
        version_bits: version_bits.unwrap_or(0),
    }
}
