//! The self-test: runs at boot on a factory image (the `selftest` setting, and no best
//! difficulty yet), or when the BOOT button is held at boot. Instead of a pool session, the chips
//! mine a fixed job, and the board's parts are checked: PSRAM, regulator, input voltage, chips,
//! temperature and fan, hashrate (total and per hash domain), core voltage, power and fan speed.
//!
//! Once passed it restarts, clearing the flag of a factory test. Once failed it waits: a long
//! press of BOOT clears the flag and restarts.

use core::{
    cell::Cell,
    fmt::Write,
    sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering},
};

use embassy_futures::select::select;
use embassy_sync::{
    blocking_mutex::{raw::CriticalSectionRawMutex, Mutex},
    signal::Signal,
};
use embassy_time::{Duration, Instant, Timer};
use heapless::{String, Vec};
use miner_core::{
    self_test::{self, DomainAverage, DomainStatus},
    thermal::FanPid,
};

use crate::{board, pool, power, settings, status, wlog};

/// Why the self-test runs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// A factory image: until it passes, or the flag is cleared by hand.
    Factory,
    /// The BOOT button was held at boot.
    Manual,
}

/// 0 when the self-test doesn't run, else 1 + [`Mode`].
static MODE: AtomicU8 = AtomicU8::new(0);

/// Decides whether the self-test runs, from the settings and the BOOT button at boot.
pub fn init(boot_pressed: bool) -> Option<Mode> {
    let factory = settings::with(|s| s.self_test && s.best_diff == 0);
    let mode = if factory {
        Some(Mode::Factory)
    } else if boot_pressed {
        Some(Mode::Manual)
    } else {
        None
    };
    MODE.store(
        match mode {
            None => 0,
            Some(Mode::Factory) => 1,
            Some(Mode::Manual) => 2,
        },
        Ordering::Relaxed,
    );
    mode
}

/// Whether the self-test runs (or has finished): no pool session then.
pub fn active() -> bool {
    MODE.load(Ordering::Relaxed) != 0
}

/// The fan duty the self-test sets (%), `None` to leave the fan to the power task.
static FAN: Mutex<CriticalSectionRawMutex, Cell<Option<f32>>> = Mutex::new(Cell::new(None));

pub fn fan_percent() -> Option<f32> {
    FAN.lock(Cell::get)
}

fn set_fan(percent: Option<f32>) {
    FAN.lock(|f| f.set(percent));
}

/// Valid nonces of the chips while the hashrate is measured.
static NONCES: AtomicU32 = AtomicU32::new(0);
static MEASURING: AtomicBool = AtomicBool::new(false);

/// Counts a valid nonce of the self-test job.
pub fn record_nonce() {
    if MEASURING.load(Ordering::Relaxed) {
        NONCES.fetch_add(1, Ordering::Relaxed);
    }
}

/// A long press of the BOOT button.
pub static LONG_PRESS: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// A check the power task runs for the self-test, as it owns the regulator.
#[derive(Clone, Copy)]
pub enum Check {
    /// The DAC of the core voltage answers.
    Dac,
    /// Each phase of the regulator carries current.
    Phases,
}

pub static CHECK: Signal<CriticalSectionRawMutex, Check> = Signal::new();
pub static CHECKED: Signal<CriticalSectionRawMutex, bool> = Signal::new();

/// The longest the chips may take to come up.
const CHAIN_TIMEOUT: Duration = Duration::from_secs(60);
/// The pool difficulty during the self-test: no nonce is a share.
const NO_SHARE_DIFFICULTY: f64 = 4_294_967_295.0;
const PASSED_RESTART_S: u32 = 10;

fn show(message: &str) {
    wlog!(Info, "self_test", "{}", message);
    status::update(|s| {
        let view = s.self_test.get_or_insert_with(Default::default);
        status::set_str(&mut view.message, message);
    });
}

fn show_fmt(args: core::fmt::Arguments) {
    let mut message = String::<48>::new();
    let _ = message.write_fmt(args);
    show(&message);
}

/// Runs the self-test, then waits for a restart.
#[embassy_executor::task]
pub async fn self_test_task(mode: Mode) {
    // in PSRAM: the task's own future, in the internal RAM, stays a few bytes, which the stack
    // keeps
    alloc::boxed::Box::into_pin(crate::system::boxed_external(|| self_test(mode))).await
}

async fn self_test(mode: Mode) {
    wlog!(
        Info,
        "self_test",
        "running {} self-test",
        if mode == Mode::Factory {
            "factory"
        } else {
            "manual"
        }
    );
    status::update(|s| s.self_test = Some(Default::default()));
    pool::POOL_DIFFICULTY.lock(|d| d.set(NO_SHARE_DIFFICULTY));
    let passed = match select(run(), feed_jobs()).await {
        embassy_futures::select::Either::First(passed) => passed,
        embassy_futures::select::Either::Second(never) => match never {},
    };
    finish(mode, passed).await;
}

/// Keeps the chips supplied with the self-test job, a new extranonce each time.
async fn feed_jobs() -> core::convert::Infallible {
    let mut counter = 0u64;
    loop {
        pool::JOBS.send(self_test::job(counter)).await;
        counter = counter.wrapping_add(1);
    }
}

/// Asks the power task for a check.
async fn check(check: Check) -> bool {
    CHECKED.reset();
    CHECK.signal(check);
    CHECKED.wait().await
}

/// The temperature the self-test watches: the hottest chip, `None` when unreadable.
fn control_temp() -> Option<f32> {
    let temp = status::with(|s| s.asic_temp_c);
    (temp.is_finite() && temp > 0.0).then_some(temp)
}

/// The checks; false at the first failure, whose message is shown.
async fn run() -> bool {
    // the chips come up (the power task turns them on at boot)
    let start = Instant::now();
    loop {
        let (asic_status, expected) =
            status::with(|s| (s.asic_status.clone(), s.expected_hashrate_ghs));
        if expected > 0.0 {
            break;
        }
        if let Some(message) = asic_status {
            show(&message);
            return false;
        }
        if start.elapsed() > CHAIN_TIMEOUT {
            show("ASIC:FAIL");
            return false;
        }
        Timer::after_millis(100).await;
    }

    if crate::system::psram_size() == 0 {
        show("PSRAM:FAIL");
        return false;
    }
    if cfg!(feature = "vcore-dac") && !check(Check::Dac).await {
        show("DS4432U:FAIL");
        return false;
    }
    // a reading of the regulator after the chips came up
    Timer::after_millis(1500).await;
    if cfg!(feature = "vcore-dac") {
        let vin = status::with(|s| s.vin_v).unwrap_or(0.0);
        let nominal = f32::from(board::nominal_voltage_v());
        wlog!(
            Info,
            "self_test",
            "input voltage {} V (nominal {} V)",
            vin,
            nominal
        );
        if !self_test::within(vin, nominal, self_test::INPUT_VOLTAGE_TOLERANCE) {
            show("VOLTAGE:FAIL");
            return false;
        }
    }
    if status::with(|s| s.power_fault).is_some() {
        show("VCORE:PWR FAULT");
        return false;
    }
    Timer::after_secs(1).await;

    let (target, warmup, max_temp, fan_rpm) = settings::with(|s| {
        (
            f32::from(s.self_test_temp),
            f32::from(s.self_test_warmup),
            f32::from(s.self_test_max_temp),
            s.self_test_fan_rpm,
        )
    });
    // the fan at full speed, then slow until the chips are warm
    set_fan(Some(self_test::MAX_FAN_PERCENT));
    Timer::after_secs(2).await;
    if status::with(|s| s.hardware_fault.is_some()) {
        show("FAN:FAIL");
        return false;
    }
    let Some(mut temp) = control_temp() else {
        show("TEMP:FAIL");
        return false;
    };
    wlog!(Info, "self_test", "ASIC temperature {} °C", temp);
    set_fan(Some(self_test::MIN_FAN_PERCENT));
    while temp < warmup {
        Timer::after_millis(500).await;
        let Some(t) = control_temp() else {
            show("TEMP:FAIL");
            return false;
        };
        temp = t;
        show_fmt(format_args!("ASIC Temp: {temp:.1}°C"));
    }

    // the hashrate, from the nonces, while the fan holds the target temperature
    let frequency = settings::with(|s| s.frequency);
    let expected = self_test::expected_ghs(
        frequency,
        board::SMALL_CORE_COUNT,
        board::ASIC_COUNT,
        board::HASHRATE_TEST_TARGET,
    );
    let domain_expected = expected / f32::from(board::HASH_DOMAINS) / f32::from(board::ASIC_COUNT);
    let mut domains =
        [[DomainAverage::default(); bm13xx_chain::MAX_HASH_DOMAINS]; board::ASIC_COUNT as usize];
    let mut last_measurement = status::with(|s| s.chip_hashrates_at_ms);
    let mut pid = FanPid::new();
    NONCES.store(0, Ordering::Relaxed);
    MEASURING.store(true, Ordering::Relaxed);
    let start = Instant::now();
    let mut last = start;
    let nonce_ghs = |elapsed: Duration| {
        let hashes = f64::from(NONCES.load(Ordering::Relaxed))
            * f64::from(crate::asic::asic_difficulty_now())
            * 4_294_967_296.0;
        (hashes / (elapsed.as_micros().max(1) as f64 / 1e6) / 1e9) as f32
    };
    wlog!(
        Info,
        "self_test",
        "measuring the hashrate for {} s, target {} °C",
        self_test::HASHRATE_TEST_S,
        target
    );
    while start.elapsed() < Duration::from_secs(self_test::HASHRATE_TEST_S) {
        let Some(temp) = control_temp() else {
            show("TEMP:FAIL");
            return false;
        };
        let dt = last.elapsed().as_millis() as f32 / 1000.0;
        last = Instant::now();
        set_fan(Some(pid.update(
            temp,
            target,
            self_test::MIN_FAN_PERCENT,
            dt,
        )));
        if temp > max_temp {
            show_fmt(format_args!("TEMP:FAIL: {temp:.1}°C"));
            return false;
        }
        let remaining = self_test::HASHRATE_TEST_S.saturating_sub(start.elapsed().as_secs());
        show_fmt(format_args!(
            "{:.0} Gh/s {temp:.1}°C {remaining}s",
            nonce_ghs(start.elapsed())
        ));
        sample_domains(&mut domains, &mut last_measurement, domain_expected);
        Timer::after_secs(1).await;
    }
    MEASURING.store(false, Ordering::Relaxed);
    let hashrate = nonce_ghs(start.elapsed());
    sample_domains(&mut domains, &mut last_measurement, domain_expected);
    wlog!(
        Info,
        "self_test",
        "hashrate {} GH/s, expected {} GH/s ({} nonces)",
        hashrate,
        expected,
        NONCES.load(Ordering::Relaxed)
    );

    let mut failed = Vec::<bool, { board::ASIC_COUNT as usize }>::new();
    for (chip, chip_domains) in domains.iter().enumerate() {
        let mut chip_failed = false;
        for (domain, average) in chip_domains
            .iter()
            .take(usize::from(board::HASH_DOMAINS))
            .enumerate()
        {
            let verdict = average.verdict(domain_expected);
            wlog!(
                Info,
                "self_test",
                "ASIC {} domain {}: {} GH/s ({} samples, {} set aside): {}",
                chip,
                domain,
                average.average(),
                average.samples(),
                average.rejected(),
                match verdict {
                    DomainStatus::Ok => "ok",
                    DomainStatus::Fail => "FAIL",
                    DomainStatus::Unreliable => "unreliable counter",
                }
            );
            chip_failed |= verdict == DomainStatus::Fail;
        }
        let _ = failed.push(chip_failed);
    }
    if board::HASH_COUNTERS && failed.iter().any(|f| *f) {
        show(&self_test::domain_failure(&failed));
        return false;
    }
    if hashrate < expected {
        show("HASHRATE:FAIL");
        return false;
    }

    let vcore_mv = status::with(|s| s.vcore_v).unwrap_or(0.0) * 1000.0;
    let default_mv = board::VCORE * 1000.0;
    wlog!(
        Info,
        "self_test",
        "core voltage {} mV (default {} mV)",
        vcore_mv,
        default_mv
    );
    if !self_test::within(vcore_mv, default_mv, self_test::CORE_VOLTAGE_TOLERANCE) {
        show("VCORE:FAIL");
        return false;
    }

    if board::VCORE_PHASES > 1 && !check(Check::Phases).await {
        show("BUCK:FAIL");
        return false;
    }
    let power = status::with(|s| s.power_w).unwrap_or(0.0);
    let maximum = f32::from(board::power_target_w() + board::POWER_MARGIN_W);
    wlog!(
        Info,
        "self_test",
        "power {} W (target {} W, maximum {} W)",
        power,
        board::power_target_w(),
        maximum
    );
    if power > maximum {
        show("POWER:FAIL");
        return false;
    }

    let rpm = status::with(|s| s.fan_rpm).unwrap_or(0);
    let target_rpm = board::SELF_TEST_FAN_RPM.unwrap_or(fan_rpm);
    wlog!(Info, "self_test", "fan {} RPM (least {})", rpm, target_rpm);
    if u32::from(rpm) <= u32::from(target_rpm) {
        show("FAN:WARN");
        return false;
    }
    true
}

/// Samples each hash domain's hashrate once per new measurement of the ASIC task.
fn sample_domains(
    domains: &mut [[DomainAverage; bm13xx_chain::MAX_HASH_DOMAINS]],
    last_measurement: &mut u64,
    expected: f32,
) {
    let (at, chips) = status::with(|s| (s.chip_hashrates_at_ms, s.chip_hashrates.clone()));
    if at == 0 || at == *last_measurement {
        return;
    }
    *last_measurement = at;
    for (chip, averages) in chips.iter().zip(domains.iter_mut()) {
        for (ghs, average) in chip.domains.iter().zip(averages.iter_mut()) {
            average.sample(*ghs, expected);
        }
    }
}

/// Stops the chips, then restarts after a pass, or waits for a long press of BOOT after a
/// failure.
async fn finish(mode: Mode, passed: bool) -> ! {
    MEASURING.store(false, Ordering::Relaxed);
    set_fan(None);
    power::COMMAND.signal(power::Command::Pause);
    if passed {
        if mode == Mode::Factory {
            let _ = settings::update(|s| s.self_test = false).await;
            wlog!(Info, "self_test", "self-test flag cleared");
        }
        status::update(|s| {
            if let Some(view) = &mut s.self_test {
                view.result = "SELF-TEST PASS!";
            }
        });
        wlog!(
            Info,
            "self_test",
            "SELF-TEST PASS! Restarting in 10 seconds."
        );
        for i in (1..=PASSED_RESTART_S).rev() {
            status::update(|s| {
                if let Some(view) = &mut s.self_test {
                    view.finished.clear();
                    let _ = write!(view.finished, "Restarting in {i}...");
                }
            });
            Timer::after_secs(1).await;
        }
        esp_hal::system::software_reset();
    }
    let next = match mode {
        Mode::Factory => {
            "Hold BOOT button for 2 seconds to cancel self-test, or press RESET to run self-test again."
        }
        Mode::Manual => "Press RESET button to restart.",
    };
    status::update(|s| {
        if let Some(view) = &mut s.self_test {
            view.result = "SELF-TEST FAIL!";
            status::set_str(&mut view.finished, next);
        }
    });
    wlog!(Warn, "self_test", "SELF-TEST FAIL! {}", next);
    LONG_PRESS.wait().await;
    let _ = settings::update(|s| s.self_test = false).await;
    wlog!(Info, "self_test", "self-test flag cleared");
    Timer::after_millis(100).await;
    esp_hal::system::software_reset();
}
