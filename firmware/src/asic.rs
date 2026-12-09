//! ASIC chain: brings the chips up with bm13xx-chain, feeds them jobs and checks their nonces.

use core::{
    cell::Cell,
    convert::Infallible,
    fmt::Write,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};

use bm13xx_asic::{
    register::{Register, TicketMask},
    Asic,
};
use bm13xx_chain::{Baud, Chain, HASHES_PER_COUNT, MAX_HASH_DOMAINS};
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
    hashrate::{DomainWatch, HashCounters, HashrateMeter},
    job::{JobBook, MiningJob},
    midstate::{self, MAX_MIDSTATES},
    regdump::{Dump, TxLog, PASSES, RX_MAX},
    scoreboard::Entry,
    share::{check_nonce, Share},
    timing::{asic_difficulty, job_interval_ms},
};

use crate::{
    board, debug,
    pool::{CLEAN_JOBS, JOBS, POOL_DIFFICULTY, SHARES, VERSION_MASK_REQUEST},
    power::{self, NEW_FREQUENCY, POWER_READY, RESTART_CHAIN},
    stats,
    status::{self, ChipHashrate},
    wlog,
};

/// How often to poll the chain for responses.
const POLL_PERIOD: Duration = Duration::from_millis(5);
const RETRY_DELAY: Duration = Duration::from_secs(5);
const RESET_DURATION: Duration = Duration::from_millis(100);
/// Baudrate of the chips after a reset.
const DEFAULT_BAUDRATE: u32 = 115_200;
/// A register dump: how long the UART is left alone after the chips leave reset, how long the
/// answer to a register read is waited for, and the quiet that ends it.
const UART_SETTLE: Duration = Duration::from_millis(20);
const ANSWER_TIMEOUT: Duration = Duration::from_millis(30);
const ANSWER_GAP: Duration = Duration::from_millis(5);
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
/// never).
static DOMAIN_RESTART_S: AtomicU32 = AtomicU32::new(0);

type UartError = <Uart<'static, Async> as embedded_io::ErrorType>::Error;
type ChainError = bm13xx_chain::Error<UartError, Infallible, Infallible>;

/// The serial link to the chips, with the baudrate control bm13xx-chain needs.
pub struct AsicUart {
    uart: Uart<'static, Async>,
    config: uart::Config,
    /// The frames written, while a register dump records them.
    frames: Option<TxLog>,
}

impl AsicUart {
    /// `config` must be the configuration `uart` was created with.
    pub fn new(uart: Uart<'static, Async>, config: uart::Config) -> Self {
        Self {
            uart,
            config,
            frames: None,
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
        embedded_io_async::Read::read(&mut self.uart, buf).await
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
/// frequency, each sent once the delay of the one before is over, the chain mining meanwhile. At
/// the new frequency the hash counting number follows it (the chain writes it only at its
/// bring-up) and the chips' difficulty the new hashrate.
struct Ramp {
    /// The frequency asked for, in MHz.
    target: f32,
    next: Instant,
}

/// A model of the chips at `frequency` MHz, for the frames the chain doesn't send while mining:
/// the PLL steps of a frequency change, the hash counting number after it, a new version mask.
/// Brought to the chain's state through every step from the reset frequency.
fn chip_model(frequency: f32) -> board::Asic {
    let mut model = board::Asic::default();
    while model.set_hash_freq_next(hertz(frequency)).is_some() {}
    model
}

/// The versions the chips hash a job of `mask` with: those of the mask's bits they roll, or its
/// midstates.
fn rolled_versions(mask: u32) -> f32 {
    if board::HW_VERSION_ROLLING {
        (1u64 << (mask & VERSION_MASK_REQUEST).count_ones()) as f32
    } else {
        midstate::count(mask, MAX_MIDSTATES) as f32
    }
}

/// How long the chips take to hash a job of `mask` at `expected_ghs`.
fn job_interval(expected_ghs: f32, mask: u32) -> Duration {
    Duration::from_millis(u64::from(job_interval_ms(
        expected_ghs,
        rolled_versions(mask),
    )))
}

/// The chips' difficulty for `asic_count` chips at `frequency` MHz.
fn difficulty_for(frequency: f32, asic_count: usize) -> u32 {
    let expected_ghs =
        f64::from(frequency) * board::SMALL_CORE_COUNT as f64 * asic_count as f64 / 1000.0;
    let difficulty = asic_difficulty(expected_ghs);
    if crate::selftest::active() {
        // nonces often enough to measure the hashrate in the test's 30 seconds
        miner_core::self_test::difficulty(difficulty)
    } else {
        difficulty
    }
}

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
                run_dump(&mut uart, &mut reset).await;
                continue;
            }
            let result = run_chain(&mut uart, &mut reset).await;
            CHIPS_RUNNING.store(false, Ordering::Relaxed);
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
        reset.set_low();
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

/// The register dump the Logs page asks for: the chips hard reset and every register address read
/// twice, then the chain brought up as for mining with the frames it is sent recorded, and every
/// address read twice again. Mining starts over after it.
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
    if ok {
        let frequency = power::target().1;
        if let Some(frames) = dump.take_tx() {
            uart.record(frames);
        }
        let init = {
            let shared = Mutex::<NoopRawMutex, _>::new(&mut *uart);
            match Chain::enumerate(
                board::Asic::default(),
                SharedUart(&shared),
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
                        .map(|()| chain.asic_cnt)
                }
                Err(e) => Err(e),
            }
        };
        if let Some(frames) = uart.stop_recording() {
            dump.put_tx(frames);
        }
        match init {
            Ok(chips) => {
                dump.set_init("ok", chips as u8);
                for pass in 0..PASSES {
                    ok = ok && scan(uart, &mut dump, "init", pass, frequency).await;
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
        wlog!(Info, "asic", "register dump done");
        debug::dumped(Ok(dump));
    } else {
        wlog!(Warn, "asic", "register dump failed: {}", dump.error);
        debug::dumped(Err("the register dump failed"));
    }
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
    use embedded_io_async::{Read, Write};
    // what came before
    while let Ok(true) = embedded_io::ReadReady::read_ready(uart) {
        if !matches!(uart.read(rx).await, Ok(n) if n > 0) {
            break;
        }
    }
    let command = miner_core::regdump::read_command(reg);
    if uart.write_all(&command).await.is_err() || uart.flush().await.is_err() {
        return 0;
    }
    let mut received = 0;
    let deadline = Instant::now() + ANSWER_TIMEOUT;
    let expected = expected.min(RX_MAX);
    while received < expected {
        match with_deadline(deadline, uart.read(&mut rx[received..expected])).await {
            Ok(Ok(n)) if n > 0 => received += n,
            _ => break,
        }
    }
    if received == 0 {
        return 0;
    }
    while received < RX_MAX {
        match with_timeout(ANSWER_GAP, uart.read(&mut rx[received..])).await {
            Ok(Ok(n)) if n > 0 => received += n,
            _ => break,
        }
    }
    received
}

async fn run_chain(uart: &mut AsicUart, reset: &mut Output<'static>) -> Result<(), ChainError> {
    let mut frequency = power::target().1;
    // Start from reset chips at their default baudrate, also after a chain error.
    // `enumerate` releases the reset.
    CHIPS_RUNNING.store(false, Ordering::Relaxed);
    reset.set_low();
    uart.set_baudrate(DEFAULT_BAUDRATE);
    Timer::after(RESET_DURATION).await;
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
        job_interval(expected, VERSION_MASK_REQUEST).as_millis()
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
    let mut counted_1m = HashrateMeter::<6>::new(now, BUCKET_10S_MS);
    let mut counted_10m = HashrateMeter::<60>::new(now, BUCKET_10S_MS);
    let mut counted_1h = HashrateMeter::<60>::new(now, BUCKET_1MIN_MS);
    // a hash domain that stops while the others of its chip go on
    let mut domain_watch =
        DomainWatch::<{ board::ASIC_COUNT as usize * MAX_HASH_DOMAINS }>::default();
    let mut next_counters = Instant::now();
    let mut next_status = Instant::now();
    loop {
        if !power::mining() || RESTART_CHAIN.signaled() {
            return Ok(());
        }
        if let Some(target) = NEW_FREQUENCY.try_take() {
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
                    ramp = Some(Ramp {
                        target,
                        next: Instant::now(),
                    });
                }
                None => {}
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
                    // the hash counting number for the new frequency, and the mask again
                    while let Some(step) = model.set_version_rolling_next(
                        chip_mask,
                        chain.asic_cnt,
                        chain.asic_addr_interval,
                    ) {
                        shared.send(&step.cmd).await?;
                        Timer::after_millis(u64::from(step.delay_ms)).await;
                    }
                }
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
                expected =
                    reached * board::SMALL_CORE_COUNT as f32 * chain.asic_cnt as f32 / 1000.0;
                wlog!(
                    Info,
                    "asic",
                    "mining at {} MHz, {} GH/s expected, a new job every {} ms",
                    frequency,
                    expected,
                    job_interval(expected, chip_mask).as_millis()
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
            }
        }
        while let Some(resp) = chain.poll_response().await? {
            let now = Instant::now().as_millis();
            match handle_response(&book, resp) {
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
        if board::HASH_COUNTERS && Instant::now() >= next_counters {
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
                let _ = chips.push(chip);
            }
            let mut stopped = None;
            if ramp.is_some() {
                domain_watch.clear();
            } else {
                for (i, chip) in chips.iter().enumerate() {
                    if let Some(d) = domain_watch.reading(i, MAX_HASH_DOMAINS, &chip.domains) {
                        stopped.get_or_insert((i, d, chip.domains.clone()));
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
            counted_1m.record_n(now, counts);
            counted_10m.record_n(now, counts);
            counted_1h.record_n(now, counts);
            next_counters = Instant::now() + COUNTER_PERIOD;
            if let Some((chip, domain, rates)) = stopped {
                let now_s = (Instant::now().as_secs() as u32).max(1);
                let last = DOMAIN_RESTART_S.load(Ordering::Relaxed);
                if last == 0 || now_s - last >= DOMAIN_RESTART_INTERVAL.as_secs() as u32 {
                    DOMAIN_RESTART_S.store(now_s, Ordering::Relaxed);
                    wlog!(
                        Warn,
                        "asic",
                        "chip {} hash domain {} stopped (domains at {:?} GH/s): restarting the chain",
                        chip,
                        domain,
                        rates.as_slice()
                    );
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
                    counted_1m.ghs(now, 1),
                    counted_10m.ghs(now, 1),
                    counted_1h.ghs(now, 1),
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
            next_status = Instant::now() + STATUS_PERIOD;
        }
        if CLEAN_JOBS.signaled() {
            CLEAN_JOBS.reset();
            book.clear();
            next_job = Instant::now();
        }
        if Instant::now() >= next_job {
            if let Ok(job) = JOBS.try_receive() {
                let id = if board::HW_VERSION_ROLLING {
                    // the chips roll the bits the job allows
                    let mask = job.version_mask & VERSION_MASK_REQUEST;
                    if mask != chip_mask {
                        wlog!(Info, "asic", "version mask {:#010x}", mask);
                        while let Some(step) = model.set_version_rolling_next(
                            mask,
                            chain.asic_cnt,
                            chain.asic_addr_interval,
                        ) {
                            shared.send(&step.cmd).await?;
                            Timer::after_millis(u64::from(step.delay_ms)).await;
                        }
                        chip_mask = mask;
                    }
                    chain
                        .send_job(
                            job.version,
                            job.prev_blockhash_display(),
                            job.merkle_root_display(),
                            job.nbits,
                            job.ntime,
                        )
                        .await?
                } else {
                    // a midstate for each small core of a core, each of its own version
                    midstate_job = (midstate_job + 1) % JOB_IDS as u8;
                    let frame = Command::job_midstate(
                        midstate_job,
                        job.nbits,
                        job.ntime,
                        midstate::merkle_root_end(&job),
                        midstate::midstates(&job, job.version_mask, MAX_MIDSTATES),
                        MAX_MIDSTATES,
                    );
                    shared.send(&frame).await?;
                    midstate_job
                };
                // a job that rolls fewer versions lasts less
                next_job = Instant::now() + job_interval(expected, job.version_mask);
                LAST_JOB_MS.store(Instant::now().as_millis() as u32, Ordering::Relaxed);
                book.insert(id, job);
            }
        }
        Timer::after(POLL_PERIOD).await;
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

/// Checks a nonce returned by a chip and queues it as a share if the pool wants it. Returns the
/// nonce difficulty when it is valid, an error when it is not, `None` for other responses.
fn handle_response(book: &JobBook<JOB_IDS>, resp: ResponseType) -> Option<Result<f64, ()>> {
    let found_us = embassy_time::Instant::now().as_micros();
    let (job_id, nonce, version_bits, midstate_index) = match resp {
        ResponseType::JobVer(r) => (r.job_id, r.nonce, Some(r.version_bit), None),
        // a midstate job: the small core that found it hashed its own midstate
        ResponseType::Job(r) => (r.job_id, r.nonce, None, Some(r.small_core_id)),
        ResponseType::Reg(r) => {
            debug!("register response: {}", r);
            return None;
        }
    };
    let Some(job) = book.get(job_id as u8) else {
        warn!("nonce {:#010x} for unknown job id {}", nonce, job_id);
        return None;
    };
    let mask = job.version_mask;
    let version_bits = version_bits.or_else(|| {
        midstate_index
            .filter(|_| mask != 0)
            .map(|i| midstate::version_of(job.version, mask, i))
    });
    let checked = check_nonce(job, nonce, version_bits, mask);
    let pool_difficulty = job.share_difficulty(POOL_DIFFICULTY.lock(Cell::get));
    if checked.difficulty < asic_difficulty_now() as f64 {
        // the chips only report nonces above their ticket mask
        warn!(
            "invalid nonce {:#010x} (difficulty {}): wrong job data or hardware error",
            nonce, checked.difficulty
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
    let mut extranonce2 = String::new();
    for b in &job.extranonce2 {
        let _ = write!(extranonce2, "{b:02x}");
    }
    Entry {
        difficulty,
        job_id: String::try_from(job.pool_job_id.as_str()).unwrap_or_default(),
        extranonce2,
        ntime: job.ntime,
        nonce,
        version_bits: version_bits.unwrap_or(0),
    }
}
