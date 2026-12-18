//! The core diagnosis (`miner_core::core_diag`): asked for from its page or the API, made by the
//! ASIC task while the chips mine on the pool. The last one is kept in the NVS (namespace
//! `cores`, one blob), so that it survives a restart.

use alloc::{boxed::Box, string::String};
use core::{
    cell::Cell,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};

use bm13xx_asic::Asic;
use defmt::{error, info};
use embassy_sync::{
    blocking_mutex::{raw::CriticalSectionRawMutex, Mutex as BlockingMutex},
    mutex::Mutex,
};
use esp_nvs::{Key, Nvs};
use miner_core::{
    core_diag::{self as cd, CoreReading, Diagnosis, Phase, Progress, View},
    core_tune::{self as ct, Tuning},
    json::JsonWriter,
};

use crate::{asic, autotune, board, clock, debug, flash, power, selftest, status, system, wlog};

const NAMESPACE: Key = Key::from_str("cores");
const RESULT_KEY: Key = Key::from_str("result");

/// The window asked for, in s, until the ASIC task takes it; 0 when none is asked.
static ASKED: AtomicU32 = AtomicU32::new(0);
/// From a request until its result.
static BUSY: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
static PROGRESS: BlockingMutex<CriticalSectionRawMutex, Cell<Option<Progress>>> =
    BlockingMutex::new(Cell::new(None));
/// How the last diagnosis ended (`idle` before any), and why when it was interrupted.
static STATE: BlockingMutex<CriticalSectionRawMutex, Cell<(&'static str, Option<&'static str>)>> =
    BlockingMutex::new(Cell::new(("idle", None)));
static RESULT: Mutex<CriticalSectionRawMutex, Option<Box<Diagnosis>>> = Mutex::new(None);

/// Whether the board's chips tell which core found a nonce.
pub fn supported() -> bool {
    board::Asic::default().nonce_core(0).is_some()
}

/// Whether the board's chips let each core's hit count be read; without it a diagnosis counts
/// each core's valid nonces, and not its errors.
pub fn counts_cores() -> bool {
    board::Asic::default().core_read_gate().is_some()
}

/// The small cores of the board's chips' cores.
pub fn small_cores() -> cd::SmallCores {
    let chip = board::Asic::default();
    cd::SmallCores {
        per_core: chip.core_small_core_count(),
        short: chip.short_cores(),
    }
}

/// Why a diagnosis cannot start now, if it cannot.
pub fn refusal() -> Option<&'static str> {
    let (fault, paused, chips) =
        status::with(|s| (s.hardware_fault.is_some(), s.mining_paused, s.asic_count));
    if !supported() {
        Some("The chips of this board do not tell which core found a nonce")
    } else if running() {
        Some("A core diagnosis is already running")
    } else if selftest::active() {
        Some("The self-test is running")
    } else if autotune::running() {
        Some("An auto-tune test is running")
    } else if debug::running() {
        Some("A debug report is being made")
    } else if fault {
        Some("A hardware fault keeps the chips off")
    } else if paused || !power::mining() || chips == 0 || !asic::chips_running() {
        Some("The chips are not mining")
    } else if !asic::has_work() {
        Some("The chips have no work from the pool")
    } else {
        None
    }
}

/// Asks the ASIC task for a diagnosis, from a start request's JSON.
pub fn start(body: &str) -> Result<u32, &'static str> {
    start_seconds(cd::parse_start(body)?)
}

/// Asks the ASIC task for a diagnosis of `duration` s.
pub fn start_seconds(duration: u32) -> Result<u32, &'static str> {
    if let Some(reason) = refusal() {
        return Err(reason);
    }
    if BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("A core diagnosis is already running");
    }
    STOP.store(false, Ordering::Release);
    set_progress(Some(Progress {
        phase: Phase::Waiting,
        elapsed_s: 0,
        duration_s: duration,
        nonces: 0,
    }));
    ASKED.store(duration, Ordering::Release);
    wlog!(Info, "cores", "core diagnosis of {} s asked", duration);
    Ok(duration)
}

/// Ends the running diagnosis now, its readings so far making its result, or drops one still
/// waiting for the chips. False when none runs.
pub async fn stop() -> bool {
    if !running() {
        return false;
    }
    if ASKED.swap(0, Ordering::AcqRel) > 0 {
        STATE.lock(|s| s.set(("stopped", Some("Stopped before it started"))));
        done();
    } else {
        STOP.store(true, Ordering::Release);
    }
    true
}

pub fn running() -> bool {
    BUSY.load(Ordering::Acquire)
}

/// The window asked for, which the ASIC task takes once the chips can be diagnosed.
pub fn take_request() -> Option<u32> {
    let asked = ASKED.swap(0, Ordering::AcqRel);
    (asked > 0).then_some(asked)
}

/// Whether the user stopped the running diagnosis.
pub fn stop_asked() -> bool {
    STOP.load(Ordering::Acquire)
}

pub fn set_progress(progress: Option<Progress>) {
    PROGRESS.lock(|p| p.set(progress));
}

/// The ASIC task's diagnosis, ended: kept as the last one, in the NVS too.
pub async fn finish(mut diagnosis: Box<Diagnosis>) {
    diagnosis.at_unix = clock::unix_time();
    save(&diagnosis.encode()).await;
    let end = diagnosis.end.map_or("completed", |e| e.as_str());
    wlog!(
        Info,
        "cores",
        "core diagnosis {}: {} nonces in {} s",
        end,
        diagnosis.nonces(),
        diagnosis.duration_ms / 1000
    );
    crate::coretune::diagnosis_finished(&diagnosis).await;
    *RESULT.lock().await = Some(diagnosis);
    STATE.lock(|s| s.set((end, None)));
    done();
}

/// `f` of the last diagnosis, if any.
pub async fn with_result<R>(f: impl FnOnce(Option<&Diagnosis>) -> R) -> R {
    f(RESULT.lock().await.as_deref())
}

/// The asked or running diagnosis could not be made, for `reason`; the last one made stays.
pub async fn interrupt(reason: &'static str) {
    if !running() {
        return;
    }
    wlog!(Warn, "cores", "core diagnosis interrupted: {}", reason);
    ASKED.store(0, Ordering::Release);
    STATE.lock(|s| s.set(("interrupted", Some(reason))));
    done();
    crate::coretune::trial_interrupted().await;
}

/// Reads the last diagnosis from the NVS.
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
        nvs.get::<alloc::vec::Vec<u8>>(&NAMESPACE, &RESULT_KEY)
    };
    let Ok(bytes) = bytes else {
        return;
    };
    let Some(mut diagnosis) = Diagnosis::decode(&bytes, |n| {
        system::boxed_slice_external(n, CoreReading::default())
    }) else {
        error!("core diagnosis: the stored one is unreadable");
        return;
    };
    diagnosis.set_small_cores(small_cores());
    info!(
        "core diagnosis: the last one ({} chip(s)) read back",
        diagnosis.chips()
    );
    let end = diagnosis.end.map_or("completed", |e| e.as_str());
    *RESULT.lock().await = Some(system::boxed_external(|| diagnosis));
    STATE.lock(|s| s.set((end, None)));
}

/// Saves a diagnosis's stored form to the NVS.
async fn save(bytes: &[u8]) {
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
    .and_then(|mut nvs| nvs.set(&NAMESPACE, &RESULT_KEY, bytes));
    if let Err(e) = saved {
        error!("core diagnosis: not saved: {}", e);
    }
}

fn done() {
    set_progress(None);
    STOP.store(false, Ordering::Release);
    BUSY.store(false, Ordering::Release);
}

/// The diagnosis as the API shows it (`miner_core::core_diag::write_json`), with the slowed cores
/// (`miner_core::core_tune::write_json`).
pub async fn json() -> String {
    let tuning = crate::coretune::current().await;
    let tune_supported = crate::coretune::supported();
    let progress = PROGRESS.lock(Cell::get);
    let (ended, reason) = STATE.lock(Cell::get);
    let result = RESULT.lock().await;
    let state = if progress.is_some() { "running" } else { ended };
    // what the last diagnosis would slow, while no plan holds
    let proposal = (tune_supported && !tuning.as_ref().is_some_and(Tuning::active)).then(|| {
        result
            .as_deref()
            .map_or(Err("No core diagnosis yet"), ct::plan)
    });
    let mut out = String::with_capacity(result.as_ref().map_or(1024, |d| d.json_capacity()) + 2048);
    let mut j = JsonWriter::new(&mut out);
    cd::write_json_with(
        &mut j,
        &View {
            supported: supported(),
            state,
            reason,
            progress,
            result: result.as_deref(),
        },
        |j| {
            ct::write_json(
                j,
                &ct::View {
                    supported: tune_supported,
                    tuning: tuning.as_ref(),
                    proposal,
                    applied: crate::coretune::applied(),
                },
            )
        },
    );
    let _ = j.finish();
    out
}
