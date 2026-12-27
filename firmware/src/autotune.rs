//! The auto-tune: the chips tried over a grid of core voltages and frequencies while they mine
//! on the pool, each point measured (`miner_core::autotune`).
//!
//! A point is a runtime override of the settings' core voltage and frequency
//! (`power::set_override`), applied safely: the frequency lowered first, then, once the chips
//! and the regulator are below their limits, the core voltage moved, then the frequency raised.
//! The settings are never written: they come back at the end of a test, and after a restart. The
//! results of the last test are kept in the NVS (namespace `autotune`, one blob), so that they
//! survive a restart; a test cut by a restart reads back as interrupted.

use alloc::{boxed::Box, string::String, vec::Vec};
use core::{
    cell::Cell,
    sync::atomic::{AtomicBool, Ordering},
};

use defmt::{error, info};
use embassy_futures::select::{select, Either};
use embassy_sync::{
    blocking_mutex::{raw::CriticalSectionRawMutex, Mutex as BlockingMutex},
    mutex::Mutex,
    signal::Signal,
};
use embassy_time::{Duration, Instant, Timer};
use esp_nvs::{Key, Nvs};
use miner_core::{
    autotune::{
        self as at, Board, CellState, Config, End, ExtendRequest, Limits, Phase, PointMeter,
        Progress, Reason, RetestRequest, Run, Sample, StartError, Verdict,
    },
    json::JsonWriter,
    thermal,
};

use crate::{asic, board, flash, power, selftest, settings, status, system, wlog};

const NAMESPACE: Key = Key::from_str("autotune");
const RESULTS: Key = Key::from_str("results");

/// The test looks at the chips this often.
const TICK: Duration = Duration::from_secs(1);
/// Time for the regulator to reach a core voltage, and for the chips to ramp to a frequency (s).
const VOLTAGE_TIMEOUT_S: u32 = 30;
const FREQUENCY_TIMEOUT_S: u32 = 240;
/// The longest wait for the chips and the regulator to cool before a point goes up (s).
const COOL_TIMEOUT_S: u32 = 300;
/// The highest chip temperature limit a test may set stays this far below the overheat cut, so
/// that the test's limit always comes first; the default one this far.
const TEMP_LIMIT_MARGIN_C: f32 = 3.0;
const DEFAULT_TEMP_MARGIN_C: f32 = 5.0;
/// The same for the regulator: the highest limit, and the default.
const VR_LIMIT_MARGIN_C: f32 = 5.0;
const DEFAULT_VR_MARGIN_C: f32 = 15.0;
/// The least input voltage, as a fraction of the nominal one.
const MIN_INPUT_FRACTION: f32 = 0.9;
/// The highest regulator current, as a fraction of its overcurrent warning.
#[cfg(any(feature = "vcore-tps546", feature = "vcore-tps53647"))]
const MAX_CURRENT_FRACTION: f32 = 0.9;

enum Control {
    Start(Config),
    Retest(RetestRequest),
    Extend(ExtendRequest),
    Stop,
}

static CONTROL: Signal<CriticalSectionRawMutex, Control> = Signal::new();
/// A test runs, or is about to.
static BUSY: AtomicBool = AtomicBool::new(false);
/// A test's points are being run, before its restore.
static TESTING: AtomicBool = AtomicBool::new(false);
/// The last test, in PSRAM when the module has it.
static RUN: Mutex<CriticalSectionRawMutex, Option<Box<Run>>> = Mutex::new(None);
/// Where the running point stands.
static PROGRESS: BlockingMutex<CriticalSectionRawMutex, Cell<Option<Progress>>> =
    BlockingMutex::new(Cell::new(None));

/// What this board allows a test, and its default test: the core voltages and frequencies the
/// settings offer (wider bounds where [`board::AUTOTUNE_BOUNDS`] gives them), the chip temperature below the overheat cut, the regulator temperature below
/// its cut where it is measured, the board's power, and on a PMBus regulator its current below its
/// overcurrent warning; the input voltage within a tenth of its nominal value.
pub fn board() -> Board {
    #[cfg(feature = "vcore-tps546")]
    let max_current_a = Some(board::tps546().0.iout_oc_warn * MAX_CURRENT_FRACTION);
    #[cfg(feature = "vcore-tps53647")]
    let max_current_a = Some(board::TPS53647.iout_oc * MAX_CURRENT_FRACTION);
    #[cfg(feature = "vcore-dac")]
    let max_current_a = None;
    let limits = Limits {
        max_temp_c: thermal::OVERHEAT_C - DEFAULT_TEMP_MARGIN_C,
        max_vr_temp_c: power::VR_OVERHEAT_C - DEFAULT_VR_MARGIN_C,
        max_power_w: f32::from(board::MAX_POWER_W),
        max_current_a,
        min_input_v: Some(f32::from(board::nominal_voltage_v()) * MIN_INPUT_FRACTION),
        min_hashrate_pct: at::DEFAULT_MIN_HASHRATE_PCT,
    };
    let mut b = Board::new(
        board::VOLTAGE_OPTIONS,
        board::FREQUENCY_OPTIONS,
        limits,
        thermal::OVERHEAT_C - TEMP_LIMIT_MARGIN_C,
        power::VR_OVERHEAT_C - VR_LIMIT_MARGIN_C,
        cfg!(not(feature = "vcore-dac")),
    );
    // a test may go beyond the options where the board allows it; its default stays within them
    if let Some(((vlo, vhi), (flo, fhi))) = board::AUTOTUNE_BOUNDS {
        b.voltage_mv = (b.voltage_mv.0.min(vlo), b.voltage_mv.1.max(vhi));
        b.frequency_mhz = (b.frequency_mhz.0.min(flo), b.frequency_mhz.1.max(fhi));
    }
    b
}

fn refused(message: &str) -> StartError {
    let mut s = StartError::new();
    let _ = s.push_str(message);
    s
}

/// Starts a test from a start request's JSON (`miner_core::autotune::parse_start`); refused while
/// the chips cannot be tested or a test runs.
pub fn start(body: &str) -> Result<(), StartError> {
    let config = at::parse_start(body, &board())?;
    ready(&config.limits)?;
    launch(Control::Start(config))
}

/// Measures points of the last test again, the others keeping their results, from a request's
/// JSON (`miner_core::autotune::parse_retest`); refused as [`start`] is, and without a test.
pub async fn retest(body: &str) -> Result<(), StartError> {
    let (request, limits) = {
        let run = RUN.lock().await;
        let Some(run) = run.as_deref() else {
            return Err(refused("No test yet: start one first"));
        };
        (at::parse_retest(body, run, &board())?, run.config.limits)
    };
    ready(&limits)?;
    launch(Control::Retest(request))
}

/// Makes the last test larger, its points keeping their results, and tests those added and left,
/// from a request's JSON (`miner_core::autotune::parse_extend`); refused as [`retest`] is.
pub async fn extend(body: &str) -> Result<(), StartError> {
    let (request, limits) = {
        let run = RUN.lock().await;
        let Some(run) = run.as_deref() else {
            return Err(refused("No test yet: start one first"));
        };
        (at::parse_extend(body, run, &board())?, run.config.limits)
    };
    ready(&limits)?;
    launch(Control::Extend(request))
}

/// Whether the chips can be tested now, under `limits`: why not otherwise.
fn ready(limits: &Limits) -> Result<(), StartError> {
    if selftest::active() {
        return Err(refused("The self-test is running"));
    }
    let (fault, paused, chips) =
        status::with(|s| (s.hardware_fault.is_some(), s.mining_paused, s.asic_count));
    if fault {
        return Err(refused("A hardware fault keeps the chips off"));
    }
    let (overheat_mode, auto_fan, temp_target) =
        settings::with(|s| (s.overheat_mode, s.auto_fan_speed, s.temp_target));
    if overheat_mode {
        return Err(refused(
            "Overheat mode is on: clear it in the settings first",
        ));
    }
    // the fan holds the chips at its target: a lower limit would fail every point
    let least = f32::from(temp_target) + at::COOL_MARGIN_C;
    if auto_fan && limits.max_temp_c < least {
        let mut message = StartError::new();
        let _ = core::fmt::Write::write_fmt(
            &mut message,
            format_args!(
                "maxTemp must be at least {least} °C: the fan holds the chips at {temp_target} °C"
            ),
        );
        return Err(message);
    }
    if paused || !power::mining() {
        return Err(refused("The chips are not mining: resume mining first"));
    }
    if chips == 0 {
        return Err(refused("No ASIC found yet"));
    }
    if crate::debug::running() {
        return Err(refused("A debug report is being made"));
    }
    if crate::cores::running() {
        return Err(refused("A core diagnosis is running"));
    }
    Ok(())
}

/// Hands a test to its task, unless one runs.
fn launch(control: Control) -> Result<(), StartError> {
    if BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(refused("An auto-tune test is already running"));
    }
    CONTROL.signal(control);
    Ok(())
}

/// Stops the running test, whose settings then come back. False when none runs.
pub fn stop() -> bool {
    if !BUSY.load(Ordering::Acquire) {
        return false;
    }
    CONTROL.signal(Control::Stop);
    true
}

/// Whether a test runs.
pub fn running() -> bool {
    BUSY.load(Ordering::Acquire)
}

/// Whether a test's points are being run: chips whose hashrate is measured from their nonces
/// are brought up to report them more often meanwhile.
pub fn testing() -> bool {
    TESTING.load(Ordering::Acquire)
}

/// The auto-tune as the API shows it (`miner_core::autotune::write_json`).
pub async fn json() -> String {
    let board = board();
    let settings = settings::with(|s| (s.core_voltage, s.frequency));
    let progress = PROGRESS.lock(Cell::get);
    let run = RUN.lock().await;
    let cells = run.as_ref().map_or(0, |r| r.grid().len());
    // up to 30 KiB: not from the internal RAM
    let mut out = system::string_external(at::json_capacity(cells));
    let mut j = JsonWriter::new(&mut out);
    at::write_json(&mut j, run.as_deref(), progress.as_ref(), &board, settings);
    let _ = j.finish();
    out
}

/// Reads the last test from the NVS: one cut by a restart is interrupted.
pub async fn load() {
    let Some(region) = flash::nvs_partition() else {
        return;
    };
    let bytes = {
        let mut guard = flash::lock().await;
        let Some(storage) = guard.as_mut() else {
            return;
        };
        let Ok(mut nvs) = Nvs::new(
            region.offset as usize,
            region.size as usize,
            flash::NvsFlash(storage),
        ) else {
            return;
        };
        nvs.get::<Vec<u8>>(&NAMESPACE, &RESULTS)
    };
    let Ok(bytes) = bytes else {
        return;
    };
    // boxed before the lock's await, so that the future holds no test
    let Some(run) = restore_run(&bytes) else {
        error!("auto-tune: the stored test is unreadable");
        return;
    };
    info!(
        "auto-tune: the last test ({} points) read back",
        run.grid().len()
    );
    *RUN.lock().await = Some(run);
}

/// The test of `bytes`, in PSRAM, interrupted if it was running.
fn restore_run(bytes: &[u8]) -> Option<Box<Run>> {
    let run = Run::decode(bytes, system::boxed_slice_external)?;
    Some(system::boxed_external(|| run.restored()))
}

/// Saves the test to the NVS.
async fn save() {
    let Some(bytes) = RUN.lock().await.as_ref().map(|run| run.encode()) else {
        return;
    };
    let Some(region) = flash::nvs_partition() else {
        return;
    };
    let mut guard = flash::lock().await;
    let Some(storage) = guard.as_mut() else {
        return;
    };
    let saved = Nvs::new(
        region.offset as usize,
        region.size as usize,
        flash::NvsFlash(storage),
    )
    .and_then(|mut nvs| nvs.set(&NAMESPACE, &RESULTS, bytes.as_slice()));
    if let Err(e) = saved {
        error!("auto-tune: results not saved: {}", e);
    }
}

/// The readings of this second.
fn sample() -> Sample {
    let now_ms = Instant::now().as_millis();
    let has_work = power::mining() && asic::has_work();
    status::with(|s| {
        let (hashes, hashes_at_ms) = if board::HASH_COUNTERS {
            (s.counted_hashes, s.chip_hashrates_at_ms)
        } else {
            (s.total_hashes, now_ms)
        };
        let mut slowest = f32::NAN;
        let mut fastest = f32::NAN;
        for chip in &s.chip_hashrates {
            if slowest.is_nan() || chip.total < slowest {
                slowest = chip.total;
            }
            if fastest.is_nan() || chip.total > fastest {
                fastest = chip.total;
            }
        }
        Sample {
            now_ms,
            has_work,
            hashes,
            hashes_at_ms,
            valid_nonces: s.nonces_valid,
            invalid_nonces: s.nonces_invalid,
            temp_c: s.asic_temp_c,
            vr_temp_c: s.vr_temp_c,
            fan_percent: Some(s.fan_percent),
            power_w: s.power_w,
            input_v: s.vin_v,
            vcore_v: s.vcore_v,
            current_a: s.current_a,
            regulator_fault: s.power_fault.is_some(),
            domain_stops: s.domain_stops,
            chain_restarts: s.chain_restarts,
            chips: s.asic_count,
            slowest_chip_ghs: slowest,
            fastest_chip_ghs: fastest,
        }
    })
}

/// Why the test must end now, if it must: the overheat protection, a hardware fault, mining
/// paused, or the core voltage or frequency settings changed since `settings`.
fn must_end(settings: (u16, f32)) -> Option<End> {
    let (overheat, fault, paused) =
        status::with(|s| (s.overheat, s.hardware_fault.is_some(), s.mining_paused));
    let (now, overheat_mode) = settings::with(|s| ((s.core_voltage, s.frequency), s.overheat_mode));
    if overheat || overheat_mode {
        Some(End::Overheat)
    } else if fault {
        Some(End::HardwareFault)
    } else if paused {
        Some(End::Paused)
    } else if now != settings {
        Some(End::SettingsChanged)
    } else {
        None
    }
}

/// Whether the chips run at `point`: the regulator at its core voltage, the chain at its
/// frequency.
fn reached(point: (u16, f32)) -> bool {
    let frequency = status::with(|s| s.frequency_mhz);
    power::target() == point
        && power::applied_voltage_mv() == point.0
        && asic::chips_running()
        && (frequency - point.1).abs() < 0.5
}

/// The steps from the chips' point to `to`: the frequency lowered, the core voltage moved, then
/// the frequency raised.
fn steps(to: (u16, f32)) -> [(u16, f32); 3] {
    let (voltage, frequency) = power::target();
    let low = to.1.min(frequency);
    [(voltage, low), (to.0, low), to]
}

fn publish(point: (u16, u16), phase: Phase, waiting: bool, elapsed_s: u32, duration_s: u32) {
    PROGRESS.lock(|p| {
        p.set(Some(Progress {
            voltage_mv: point.0,
            frequency_mhz: point.1,
            phase,
            waiting,
            elapsed_s,
            duration_s,
        }))
    });
}

/// Where a point stands on its way to being measured.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// The frequency lowered, if the point's is lower.
    Lower,
    /// The chips and the regulator cooling below their limits.
    Cool,
    /// The core voltage moved.
    Voltage,
    /// The chain brought up again at the point's core voltage, after a point that failed in a
    /// way that may leave the chips in a bad state; at every point, and at its frequency too,
    /// on chips that do not ramp live ([`board::LIVE_FREQUENCY`]).
    BringUp,
    /// The frequency raised, if the point's is higher.
    Raise,
    /// At the point: settling, then measured.
    Measure,
}

/// Runs point (`voltage` mV, `frequency` MHz) of `config` on a chain of `chips` chips: its cell,
/// or why the test must end. With `bring_up`, the chain is brought up again once the core voltage
/// is reached, before the frequency rises; on chips that do not ramp live, always, at the point's
/// frequency.
async fn point(
    config: &Config,
    voltage: u16,
    frequency: u16,
    chips: u8,
    settings: (u16, f32),
    bring_up: bool,
) -> Result<at::Cell, End> {
    let expected_ghs =
        f32::from(frequency) * f32::from(board::SMALL_CORE_COUNT) * f32::from(chips) / 1000.0;
    let mut meter = PointMeter::new(config, chips, expected_ghs, &sample());
    // the chain's restarts when the bring-up was asked for; `None` once it is done, or not asked
    let mut bringing_up: Option<u32> = None;
    let mut brought_up = !bring_up && board::LIVE_FREQUENCY;
    let steps = steps((voltage, f32::from(frequency)));
    // where the chain is brought up
    let bring_up_at = if board::LIVE_FREQUENCY {
        steps[1]
    } else {
        steps[2]
    };
    let mut stage = Stage::Lower;
    let mut waited_s = 0u32;
    power::set_override(Some(steps[0]));
    loop {
        if let Either::Second(Control::Stop) = select(Timer::after(TICK), CONTROL.wait()).await {
            return Err(End::Stopped);
        }
        if let Some(end) = must_end(settings) {
            return Err(end);
        }
        let s = sample();
        let mining = power::mining() && asic::chips_running();
        match stage {
            Stage::Lower | Stage::Voltage | Stage::Raise => {
                let at = match stage {
                    Stage::Lower => steps[0],
                    Stage::Voltage => steps[1],
                    _ => steps[2],
                };
                if reached(at) {
                    waited_s = 0;
                    stage = match stage {
                        Stage::Lower => Stage::Cool,
                        Stage::Voltage if !brought_up => {
                            wlog!(
                                Info,
                                "autotune",
                                "bringing the chain up again at {} mV, {} MHz",
                                bring_up_at.0,
                                bring_up_at.1
                            );
                            bringing_up = Some(s.chain_restarts);
                            power::set_override(Some(bring_up_at));
                            power::RESTART_CHAIN.signal(());
                            Stage::BringUp
                        }
                        Stage::Voltage => {
                            power::set_override(Some(steps[2]));
                            Stage::Raise
                        }
                        _ => {
                            meter.applied();
                            Stage::Measure
                        }
                    };
                } else if mining {
                    waited_s += 1;
                    let timeout = if stage == Stage::Voltage {
                        VOLTAGE_TIMEOUT_S
                    } else {
                        FREQUENCY_TIMEOUT_S
                    };
                    if waited_s > timeout {
                        return Ok(meter.cell(CellState::Failed, Reason::NotApplied));
                    }
                }
            }
            Stage::Cool => {
                if meter.cool(&s) {
                    meter.arm();
                    waited_s = 0;
                    power::set_override(Some(steps[1]));
                    stage = Stage::Voltage;
                } else {
                    waited_s += 1;
                    if waited_s > COOL_TIMEOUT_S {
                        return Ok(meter.cell(CellState::Failed, Reason::Temperature));
                    }
                }
            }
            Stage::BringUp => {
                // done once the chain counted its restart and runs again where it was brought up
                if bringing_up.is_some_and(|before| s.chain_restarts != before)
                    && reached(bring_up_at)
                {
                    meter.rebase(&s);
                    brought_up = true;
                    bringing_up = None;
                    waited_s = 0;
                    power::set_override(Some(steps[2]));
                    stage = if board::LIVE_FREQUENCY {
                        Stage::Raise
                    } else {
                        meter.applied();
                        Stage::Measure
                    };
                } else {
                    waited_s += 1;
                    if waited_s > FREQUENCY_TIMEOUT_S {
                        return Ok(meter.cell(CellState::Failed, Reason::NotApplied));
                    }
                }
            }
            Stage::Measure => {}
        }
        // until the chain is brought up again, what it counts belongs to the point before
        if !brought_up {
            meter.rebase(&s);
        }
        if let Verdict::Finished(cell) = meter.tick(&s) {
            return Ok(cell);
        }
        if meter.phase() == Phase::Measuring {
            if let Some(run) = RUN.lock().await.as_mut() {
                run.live(meter.live());
            }
        }
        let (phase, elapsed, duration) = match stage {
            Stage::Measure => {
                let (elapsed, duration) = meter.progress();
                (meter.phase(), elapsed, duration)
            }
            Stage::Cool => (Phase::Cooling, waited_s, COOL_TIMEOUT_S),
            _ => (Phase::Applying, waited_s, 0),
        };
        publish((voltage, frequency), phase, !s.has_work, elapsed, duration);
    }
}

/// Runs the test's points in order, saving the results after each: how it ended.
async fn test(settings: (u16, f32)) -> End {
    let chips = status::with(|s| s.asic_count);
    // the last point failed in a way that may leave the chips in a bad state
    let mut bring_up = false;
    loop {
        let next = {
            let mut run = RUN.lock().await;
            let Some(run) = run.as_mut() else {
                return End::Stopped;
            };
            run.next_point().map(|(v, f)| {
                run.begin(v, f);
                (
                    v,
                    f,
                    run.config.voltages[v],
                    run.config.frequencies[f],
                    run.running_config(),
                )
            })
        };
        let Some((v, f, voltage, frequency, config)) = next else {
            return End::Completed;
        };
        wlog!(
            Info,
            "autotune",
            "testing {} mV, {} MHz",
            voltage,
            frequency
        );
        match point(&config, voltage, frequency, chips, settings, bring_up).await {
            Ok(cell) => {
                bring_up = cell.state == CellState::Failed && cell.reason.needs_bring_up();
                let again = match RUN.lock().await.as_mut() {
                    Some(run) => run.retry(v, f, cell.reason),
                    None => false,
                };
                if again {
                    wlog!(
                        Warn,
                        "autotune",
                        "{} mV, {} MHz failed (chain): testing it again",
                        voltage,
                        frequency
                    );
                    continue;
                }
                if cell.state == CellState::Done {
                    wlog!(
                        Info,
                        "autotune",
                        "{} mV, {} MHz: {:.0} GH/s, {:.2} W, {:.2} J/TH, {:.1} °C max, {} errors of {} nonces",
                        voltage,
                        frequency,
                        cell.hashrate_ghs,
                        cell.power_w,
                        cell.efficiency_j_th(),
                        cell.temp_max_c,
                        cell.errors,
                        cell.nonces
                    );
                } else {
                    wlog!(
                        Warn,
                        "autotune",
                        "{} mV, {} MHz failed ({})",
                        voltage,
                        frequency,
                        cell.reason.as_str()
                    );
                }
                if let Some(run) = RUN.lock().await.as_mut() {
                    let skipped = |run: &Run| {
                        run.grid()
                            .iter()
                            .filter(|c| c.state == CellState::Skipped)
                            .count()
                    };
                    let before = skipped(run);
                    run.finish(v, f, cell);
                    if skipped(run) > before {
                        if cell.state == CellState::Done {
                            wlog!(
                                Info,
                                "autotune",
                                "{} MHz less efficient and slower at {} mV than below: not tested higher",
                                frequency,
                                voltage
                            );
                        } else {
                            wlog!(Info, "autotune", "the rest of {} mV skipped", voltage);
                        }
                    }
                }
                save().await;
            }
            Err(end) => return end,
        }
    }
}

/// Brings the settings' core voltage and frequency back, by the same safe steps as a point when
/// the chips mine, the chain brought up again at the settings' core voltage before the frequency
/// rises (cores a point left stopped hash again only after a bring-up), then drops the override.
async fn restore(end: End) {
    let target = settings::with(|s| (s.core_voltage, s.frequency));
    if power::mining() && !matches!(end, End::Overheat | End::HardwareFault | End::Paused) {
        let point = (target.0, target.1 as u16);
        let [low, voltage, raised] = steps(target);
        // a chain that does not ramp live is brought up at the settings' frequency
        let brought_up_at = if board::LIVE_FREQUENCY {
            restore_step(point, low, None).await;
            restore_step(point, voltage, None).await;
            voltage
        } else {
            raised
        };
        wlog!(
            Info,
            "autotune",
            "bringing the chain up again at {} mV, {} MHz",
            brought_up_at.0,
            brought_up_at.1
        );
        let restarts = status::with(|s| s.chain_restarts);
        power::set_override(Some(brought_up_at));
        power::RESTART_CHAIN.signal(());
        restore_step(point, brought_up_at, Some(restarts)).await;
        if board::LIVE_FREQUENCY {
            restore_step(point, raised, None).await;
        }
    }
    power::set_override(None);
}

/// Moves the chips to `step` of the restore of `point` and waits, while they mine without
/// overheating and for [`FREQUENCY_TIMEOUT_S`] at most, until they run at it, with `restarts` once
/// the chain counted a restart since.
async fn restore_step(point: (u16, u16), step: (u16, f32), restarts: Option<u32>) {
    power::set_override(Some(step));
    let mut waited_s = 0;
    while waited_s < FREQUENCY_TIMEOUT_S {
        let restarted = restarts.is_none_or(|r| status::with(|s| s.chain_restarts) != r);
        if (restarted && reached(step)) || !power::mining() || status::with(|s| s.overheat) {
            break;
        }
        publish(point, Phase::Restoring, false, waited_s, 0);
        Timer::after(TICK).await;
        waited_s += 1;
    }
}

/// Runs the tests the web interface starts.
#[embassy_executor::task]
pub async fn autotune_task() {
    loop {
        let control = CONTROL.wait().await;
        let settings = settings::with(|s| (s.core_voltage, s.frequency));
        match control {
            // a stop that came before its start was taken: nothing runs
            Control::Stop => {
                BUSY.store(false, Ordering::Release);
                continue;
            }
            Control::Start(config) => {
                wlog!(
                    Info,
                    "autotune",
                    "test started: {} voltages from {} mV x {} frequencies from {} MHz, {} s + {} s a point",
                    config.voltages.len(),
                    config.voltages.first().copied().unwrap_or(0),
                    config.frequencies.len(),
                    config.frequencies.first().copied().unwrap_or(0),
                    config.settle_s,
                    config.measure_s
                );
                let run = system::boxed_external(|| {
                    Run::new(config, settings.0, settings.1, system::boxed_slice_external)
                });
                *RUN.lock().await = Some(run);
            }
            Control::Retest(request) => {
                wlog!(
                    Info,
                    "autotune",
                    "testing {} points of the last test again, each measured {} s",
                    request.points(),
                    request.measure_s()
                );
                if let Some(run) = RUN.lock().await.as_mut() {
                    run.retest(&request);
                }
            }
            Control::Extend(request) => {
                let (voltages, frequencies) = request.axes();
                wlog!(
                    Info,
                    "autotune",
                    "the last test extended to {}-{} mV x {}-{} MHz: at most {} points, each measured {} s",
                    voltages.first().copied().unwrap_or(0),
                    voltages.last().copied().unwrap_or(0),
                    frequencies.first().copied().unwrap_or(0),
                    frequencies.last().copied().unwrap_or(0),
                    request.points(),
                    request.measure_s()
                );
                if let Some(run) = RUN.lock().await.as_mut() {
                    run.extend(&request, system::boxed_slice_external);
                }
            }
        }
        save().await;
        // the test's state machine in PSRAM, so that the task's own future stays small
        TESTING.store(true, Ordering::Release);
        let end = Box::into_pin(system::boxed_external(|| test(settings))).await;
        TESTING.store(false, Ordering::Release);
        if let Some(run) = RUN.lock().await.as_mut() {
            run.stop(end);
        }
        Box::into_pin(system::boxed_external(|| restore(end))).await;
        PROGRESS.lock(|p| p.set(None));
        save().await;
        BUSY.store(false, Ordering::Release);
        wlog!(
            Info,
            "autotune",
            "test ended ({}): back to {} mV, {} MHz",
            end.as_str(),
            settings::with(|s| s.core_voltage),
            settings::with(|s| s.frequency)
        );
    }
}
