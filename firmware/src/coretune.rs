//! Weak cores on a slower clock (`miner_core::core_tune`): a plan made from the last core
//! diagnosis, put on the chips by the ASIC task whenever they run at its clock, tried by a second
//! diagnosis, and kept in the NVS (namespace `cores`, key `tuning`) with where it stands.

use core::sync::atomic::{AtomicBool, Ordering};

use defmt::{error, info};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex};
use esp_nvs::{Key, Nvs};
use miner_core::{
    core_diag::{Diagnosis, End},
    core_tune::{self as ct, Figures, Plan, Reason, Role, State, Tuning},
};

use crate::{board, cores, flash, status, wlog};

const NAMESPACE: Key = Key::from_str("cores");
const TUNING_KEY: Key = Key::from_str("tuning");

static TUNING: Mutex<CriticalSectionRawMutex, Option<Tuning>> = Mutex::new(None);
/// The tuning changed: the ASIC task puts it on the chips or takes it off.
static CHANGED: AtomicBool = AtomicBool::new(false);
/// Whether the plan is on the chips now.
static APPLIED: AtomicBool = AtomicBool::new(false);

/// Whether the board's chips give each core its own clock, with PLL1 free for it (the chips' UART
/// takes PLL1 above 3.125 Mbaud).
pub fn supported() -> bool {
    cfg!(any(feature = "asic-bm1368", feature = "asic-bm1370"))
        && board::ASIC_BAUDRATE <= 3_125_000
        && cores::supported()
}

/// Makes the plan of the last diagnosis, has the ASIC task put it on the chips, and starts the
/// diagnosis that tries it. Returns the trial's window, in s.
pub async fn start() -> Result<u32, &'static str> {
    if !supported() {
        return Err("The chips of this board have no clock per core");
    }
    if let Some(reason) = cores::refusal() {
        return Err(reason);
    }
    let plan = cores::with_result(|d| d.map(ct::plan))
        .await
        .ok_or("No core diagnosis yet")??;
    if !plan.holds_at(status::with(|s| s.frequency_mhz)) {
        return Err("The frequency changed since the last diagnosis: run a new one first");
    }
    let seconds = plan.trial_s();
    let (weak, balance, clock) = (
        plan.count(Role::Weak),
        plan.count(Role::Balance),
        plan.clock_mhz(),
    );
    set(Some(Tuning::new(plan))).await;
    // the ASIC task reads the change before it takes the diagnosis
    CHANGED.store(true, Ordering::Release);
    if let Err(e) = cores::start_seconds(seconds) {
        set(None).await;
        CHANGED.store(true, Ordering::Release);
        return Err(e);
    }
    wlog!(
        Info,
        "cores",
        "{} core(s) in error and {} to balance them to {} MHz, tried by a diagnosis of {} s",
        weak,
        balance,
        clock,
        seconds
    );
    Ok(seconds)
}

/// Takes the slowed cores back to the chips' clock and forgets the plan. False when there was none.
pub async fn remove() -> bool {
    let had = TUNING.lock().await.is_some();
    if had {
        set(None).await;
        CHANGED.store(true, Ordering::Release);
        wlog!(Info, "cores", "slowed cores back on the chips' clock");
    }
    had
}

/// Whether the tuning changed since the ASIC task last looked.
pub fn take_changed() -> bool {
    CHANGED.swap(false, Ordering::AcqRel)
}

/// The plan to put on the chips running at `frequency_mhz`, if any.
pub async fn plan_for(frequency_mhz: f32) -> Option<Plan> {
    TUNING
        .lock()
        .await
        .as_ref()
        .filter(|t| t.active() && t.plan.holds_at(frequency_mhz))
        .map(|t| t.plan.clone())
}

/// The ASIC task tells whether the plan is on the chips.
pub fn set_applied(applied: bool) {
    APPLIED.store(applied, Ordering::Release);
}

pub fn applied() -> bool {
    APPLIED.load(Ordering::Acquire)
}

/// A copy of the tuning, for the API.
pub async fn current() -> Option<Tuning> {
    TUNING.lock().await.clone()
}

/// A diagnosis ended: the one trying the plan keeps it or undoes it.
pub async fn diagnosis_finished(d: &Diagnosis) {
    let mut guard = TUNING.lock().await;
    let Some(t) = guard.as_mut().filter(|t| t.state == State::Trial) else {
        return;
    };
    let tried = d.end == Some(End::Completed) && t.plan.holds_at(d.frequency_mhz) && applied();
    let kept = t.end_trial(tried.then(|| Figures::of(d)));
    let (before, after) = (t.plan.baseline, t.trial.unwrap_or_default());
    if kept {
        wlog!(
            Info,
            "cores",
            "slowed cores kept: errors {} % of the hits, {} % before; {} nonces a second, {} before",
            percent(after.error_rate()),
            percent(before.error_rate()),
            rate(after.nonce_rate()),
            rate(before.nonce_rate())
        );
    } else {
        log_reason("slowed cores undone", t.state.reason());
        CHANGED.store(true, Ordering::Release);
    }
    save(guard.as_ref()).await;
}

/// The diagnosis trying the plan could not be made: the plan is undone.
pub async fn trial_interrupted() {
    let mut guard = TUNING.lock().await;
    if let Some(t) = guard.as_mut().filter(|t| t.state == State::Trial) {
        t.end_trial(None);
        log_reason("slowed cores undone", t.state.reason());
        CHANGED.store(true, Ordering::Release);
        save(guard.as_ref()).await;
    }
}

/// A hash domain of chip `chip` stopped: a plan on the chips is dropped. True when it was, so
/// that the chain is brought up again without it.
pub async fn domain_stopped(chip: usize, domain: usize) -> bool {
    if !applied() {
        return false;
    }
    drop_for(Reason::DomainStopped {
        chip: chip as u8,
        domain: domain as u8,
    })
    .await
}

/// A chip's PLL1 did not lock: the plan is dropped.
pub async fn pll_failed() {
    drop_for(Reason::PllNotLocked).await;
}

async fn drop_for(reason: Reason) -> bool {
    let mut guard = TUNING.lock().await;
    let Some(t) = guard.as_mut().filter(|t| t.active()) else {
        return false;
    };
    t.drop_for(reason);
    log_reason("slowed cores dropped", Some(reason));
    save(guard.as_ref()).await;
    true
}

fn log_reason(what: &str, reason: Option<Reason>) {
    let mut text = heapless::String::<64>::new();
    if let Some(reason) = reason {
        reason.write(&mut text);
    }
    wlog!(Warn, "cores", "{}: {}", what, text.as_str());
}

/// A share as a percentage with two decimals.
fn percent(share: Option<f64>) -> f32 {
    share.map_or(0.0, |s| (s * 10_000.0) as i32 as f32 / 100.0)
}

/// A rate with one decimal.
fn rate(per_second: Option<f64>) -> f32 {
    per_second.map_or(0.0, |r| (r * 10.0) as i32 as f32 / 10.0)
}

async fn set(tuning: Option<Tuning>) {
    let mut guard = TUNING.lock().await;
    *guard = tuning;
    save(guard.as_ref()).await;
}

/// Reads the tuning from the NVS; a trial that a restart cut short is undone.
pub async fn load() {
    if !supported() {
        return;
    }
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
        nvs.get::<alloc::vec::Vec<u8>>(&NAMESPACE, &TUNING_KEY)
    };
    let Ok(bytes) = bytes else {
        return;
    };
    let Some(mut tuning) = Tuning::decode(&bytes) else {
        error!("slowed cores: the stored plan is unreadable");
        return;
    };
    let cut = tuning.state == State::Trial;
    if cut {
        tuning.end_trial(None);
    }
    info!(
        "slowed cores: {} at {} MHz read back",
        tuning.state.as_str(),
        tuning.plan.frequency_mhz
    );
    *TUNING.lock().await = Some(tuning);
    if cut {
        save(TUNING.lock().await.as_ref()).await;
    }
}

/// Writes `tuning` to the NVS, or deletes it.
async fn save(tuning: Option<&Tuning>) {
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
    .and_then(|mut nvs| match tuning {
        Some(t) => nvs.set(&NAMESPACE, &TUNING_KEY, t.encode().as_slice()),
        None => match nvs.delete(&NAMESPACE, &TUNING_KEY) {
            Err(esp_nvs::error::Error::KeyNotFound | esp_nvs::error::Error::NamespaceNotFound) => {
                Ok(())
            }
            other => other,
        },
    });
    if let Err(e) = saved {
        error!("slowed cores: not saved: {}", e);
    }
}
