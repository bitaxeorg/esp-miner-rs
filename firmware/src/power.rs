//! Core power, mining control, ASIC temperature and fan.
//!
//! The chips are powered while mining. Mining stops when paused from the web interface, and on
//! overheat: then the core power is cut and the fan runs at full speed, and once cooled down the
//! chips restart 100 mV and 100 MHz lower. A core supply that went off by itself is cut too, until
//! mining is resumed.

use core::cell::Cell;

use embassy_embedded_hal::shared_bus::asynch::i2c::I2cDevice;
use embassy_futures::select::{select3, Either3};
use embassy_sync::{
    blocking_mutex::{
        raw::{CriticalSectionRawMutex, NoopRawMutex},
        Mutex,
    },
    signal::Signal,
};
use embassy_time::{Duration, Instant, Timer};
use esp_hal::{i2c::master::I2c, Async};
use miner_core::thermal::{self, FanPid};

use crate::{
    asic, board,
    cooling::{self, Cooling, Temps},
    selftest, settings, status,
    vcore::{Reading, Vcore},
    wlog,
};

/// A device on the shared I²C bus.
pub type BusDevice = I2cDevice<'static, NoopRawMutex, I2c<'static, Async>>;

/// Signaled each time the core voltage comes up, so the chips can be brought up.
pub static POWER_READY: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Signaled when the chips must be brought up again.
pub static RESTART_CHAIN: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// A new hash frequency (MHz), which the chips take while mining.
pub static NEW_FREQUENCY: Signal<CriticalSectionRawMutex, f32> = Signal::new();

/// Pause and resume, from the web interface.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Pause,
    Resume,
}

pub static COMMAND: Signal<CriticalSectionRawMutex, Command> = Signal::new();

/// Whether the chips are powered and may mine.
static MINING: Mutex<CriticalSectionRawMutex, Cell<bool>> = Mutex::new(Cell::new(false));

pub fn mining() -> bool {
    MINING.lock(Cell::get)
}

/// A core voltage (mV) and frequency (MHz) the chips take instead of the settings', never
/// saved: the auto-tune's point while a test runs.
static OVERRIDE: Mutex<CriticalSectionRawMutex, Cell<Option<(u16, f32)>>> =
    Mutex::new(Cell::new(None));

/// The core voltage the regulator was last set to (mV), 0 while off.
static APPLIED_MV: Mutex<CriticalSectionRawMutex, Cell<u16>> = Mutex::new(Cell::new(0));

/// Runs the chips at `point` (core voltage in mV, frequency in MHz) instead of the settings, or
/// at the settings again with `None`. The power task applies a change within a period, the core
/// voltage before the frequency.
pub fn set_override(point: Option<(u16, f32)>) {
    OVERRIDE.lock(|o| o.set(point));
}

/// The core voltage (mV) and frequency (MHz) the chips are to run at: the override's, else the
/// settings'.
pub fn target() -> (u16, f32) {
    OVERRIDE
        .lock(Cell::get)
        .unwrap_or_else(|| settings::with(|s| (s.core_voltage, s.frequency)))
}

/// The core voltage the regulator was last set to (mV), 0 while off.
pub fn applied_voltage_mv() -> u16 {
    APPLIED_MV.lock(Cell::get)
}

/// The core voltage (mV) the regulator is to give for a target of `target_mv`: at least
/// [`board::BRING_UP_MV`] while the chips are not running, so that they are brought up there.
fn wanted_mv(target_mv: u16) -> u16 {
    match board::BRING_UP_MV {
        Some(least) if !asic::chips_running() => target_mv.max(least),
        _ => target_mv,
    }
}

/// Longest wait for the regulator to reach the core voltage the chips are brought up at.
const BRING_UP_WAIT: Duration = Duration::from_secs(5);

/// Waits, while mining, until the regulator gives the core voltage the chips are to be brought
/// up at, on a board that brings them up at [`board::BRING_UP_MV`] at least. The power task moves
/// it there within a period of the chips leaving their run.
pub async fn bring_up_voltage() {
    let Some(least) = board::BRING_UP_MV else {
        return;
    };
    let deadline = Instant::now() + BRING_UP_WAIT;
    while mining() {
        let wanted = target().0.max(least);
        if applied_voltage_mv() == wanted {
            Timer::after(VCORE_SETTLE).await;
            return;
        }
        if Instant::now() >= deadline {
            wlog!(
                Warn,
                "power",
                "core voltage not at {} mV to bring the chips up",
                wanted
            );
            return;
        }
        Timer::after(Duration::from_millis(50)).await;
    }
}

/// Temperatures and fan are handled this often, the regulator read every
/// [`READINGS_EVERY`] periods.
const PERIOD: Duration = Duration::from_secs(1);
const READINGS_EVERY: u32 = 5;
/// Time for the regulator to settle after it is enabled.
const VCORE_SETTLE: Duration = Duration::from_millis(100);
/// Regulator temperature above which the core power is cut, and below which it may restart.
pub const VR_OVERHEAT_C: f32 = 105.0;
const VR_COOLED_C: f32 = 95.0;
/// Chip temperature below which the chips may restart after an overheat, and the least time
/// they stay off.
const COOLED_C: f32 = 45.0;
const COOLING_MIN: Duration = Duration::from_secs(30);
/// Steps down after an overheat, and the voltage's floor; the frequency's is the lowest the
/// settings offer. Neither raises a setting already below its floor.
const OVERHEAT_VOLTAGE_STEP_MV: u16 = 100;
const OVERHEAT_FREQUENCY_STEP_MHZ: f32 = 100.0;
const MIN_VOLTAGE_MV: u16 = 1000;
/// Fan duty while paused.
const PAUSED_FAN_PERCENT: f32 = 30.0;
/// Periods without a chip temperature, the chips mining, after which the core power is cut.
const TEMP_UNREADABLE_PERIODS: u32 = 10;
/// Periods in a row the chips are above [`thermal::OVERHEAT_C`], mining, after which the core
/// power is cut. A chip's temperature counts only once its bring-up is done: a BM1370's diode
/// reaches the sensor only then, and the sensor reads anything while the chip is reset and
/// brought up.
const OVERHEAT_PERIODS: u32 = 3;

enum State {
    Mining,
    Paused,
    /// Off after an overheat, since then.
    Cooling(Instant),
}

/// Powers the chips at the core voltage of the settings, and lets them mine.
async fn power_on(vcore: &mut Vcore, millivolts: u16) -> bool {
    if !vcore.on(f32::from(millivolts) / 1000.0).await {
        wlog!(Error, "power", "core power stays off");
        return false;
    }
    Timer::after(VCORE_SETTLE).await;
    wlog!(Info, "power", "core power on at {} mV", millivolts);
    APPLIED_MV.lock(|v| v.set(millivolts));
    MINING.lock(|m| m.set(true));
    POWER_READY.signal(());
    true
}

/// Stops mining and cuts the core power.
async fn power_off(vcore: &mut Vcore) {
    MINING.lock(|m| m.set(false));
    APPLIED_MV.lock(|v| v.set(0));
    vcore.off().await;
}

/// Turns the core power on, then watches temperatures, drives the fan and follows the pause,
/// resume and settings changes.
#[embassy_executor::task]
pub async fn power_task(mut vcore: Vcore, mut cooling: Cooling) {
    // full speed until the first temperature reading
    cooling.init().await;
    let mut pid = FanPid::new();
    let overheat_mode = settings::with(|s| s.overheat_mode);
    let (target_mv, mut frequency) = target();
    let mut voltage_mv = wanted_mv(target_mv);
    let mut state = if overheat_mode {
        wlog!(Warn, "power", "overheat mode set: cooling down first");
        State::Cooling(Instant::now())
    } else if power_on(&mut vcore, voltage_mv).await {
        State::Mining
    } else {
        State::Paused
    };
    let mut reading = Reading::default();
    let mut periods: u32 = 0;
    let mut unreadable: u32 = 0;
    let mut overheated: u32 = 0;
    let mut last = Instant::now();
    loop {
        let event = select3(Timer::after(PERIOD), COMMAND.wait(), selftest::CHECK.wait()).await;
        if let Either3::Third(check) = event {
            let passed = match check {
                selftest::Check::Dac => vcore.test().await,
                selftest::Check::Phases => {
                    vcore
                        .phases_carry(
                            board::VCORE_PHASES,
                            miner_core::self_test::MIN_PHASE_CURRENT_A,
                        )
                        .await
                }
            };
            selftest::CHECKED.signal(passed);
        }
        if let Either3::Second(command) = event {
            match (command, &state) {
                (Command::Pause, State::Mining) => {
                    power_off(&mut vcore).await;
                    state = State::Paused;
                    wlog!(Info, "power", "mining paused");
                }
                (Command::Resume, State::Paused) => {
                    voltage_mv = wanted_mv(target().0);
                    if power_on(&mut vcore, voltage_mv).await {
                        state = State::Mining;
                        wlog!(Info, "power", "mining resumed");
                    }
                }
                _ => {}
            }
        }
        let dt = last.elapsed();
        last = Instant::now();

        // the chips' diodes read a temperature only while the chips run
        let chips_read = asic::chips_running() || !cooling::reads_chip_diodes();
        let temps = if chips_read {
            cooling.asic_temp().await
        } else {
            Temps::NONE
        };
        let temp = temps.hottest;
        // every period during the self-test, which checks the readings
        if periods.is_multiple_of(READINGS_EVERY) || selftest::active() {
            reading = vcore.log(temp).await;
        }
        periods = periods.wrapping_add(1);
        // acted on once: the next start has a reading of its own
        let supply_cut = reading.cut.take();
        let fan_rpm = cooling.fan_rpm().await;
        let fan2_rpm = cooling.fan2_rpm().await;
        let vr_temp = reading.vr_temp_c;

        // the auto-tune's point while a test runs, else the settings
        let (s_voltage, s_frequency) = target();
        let (s_overheat_mode, auto_fan, manual, min_fan, temp_target) = settings::with(|s| {
            (
                s.overheat_mode,
                s.auto_fan_speed,
                s.manual_fan_speed,
                s.min_fan_speed,
                s.temp_target,
            )
        });

        match state {
            State::Mining => {
                overheated = if asic::chips_running() && temp > thermal::OVERHEAT_C {
                    overheated + 1
                } else {
                    0
                };
                let hot =
                    overheated >= OVERHEAT_PERIODS || vr_temp.is_some_and(|t| t > VR_OVERHEAT_C);
                unreadable = if temp.is_nan() && asic::chips_running() {
                    unreadable + 1
                } else {
                    0
                };
                if hot {
                    overheated = 0;
                    // no test point survives an overheat: the cooled restart takes the settings
                    set_override(None);
                    power_off(&mut vcore).await;
                    wlog!(
                        Error,
                        "power",
                        "overheat (chips {} °C, regulator {} °C): core power cut",
                        temp,
                        vr_temp.unwrap_or(f32::NAN)
                    );
                    let _ = settings::update(|s| {
                        s.auto_fan_speed = false;
                        s.manual_fan_speed = 100;
                        s.overheat_mode = true;
                    })
                    .await;
                    state = State::Cooling(Instant::now());
                } else if let Some(cause) = supply_cut {
                    // the chips lost their settings, and a new start could trip again
                    power_off(&mut vcore).await;
                    wlog!(
                        Error,
                        "power",
                        "{}: core power cut, mining paused until resumed",
                        cause
                    );
                    let mut message = heapless::String::<64>::new();
                    let _ = message.push_str(cause);
                    status::update(|s| s.hardware_fault = Some(message));
                    state = State::Paused;
                } else if unreadable >= TEMP_UNREADABLE_PERIODS {
                    power_off(&mut vcore).await;
                    wlog!(
                        Error,
                        "power",
                        "no chip temperature for {} s while mining: core power cut",
                        unreadable
                    );
                    let mut message = heapless::String::<64>::new();
                    let _ = message.push_str("ASIC Temperature Unreadable");
                    status::update(|s| s.hardware_fault = Some(message));
                    unreadable = 0;
                    state = State::Paused;
                } else if wanted_mv(s_voltage) != voltage_mv {
                    // a new core voltage, or the chips brought up or running again: the
                    // regulator moves there, or else the chips are powered again at it
                    voltage_mv = wanted_mv(s_voltage);
                    if vcore.set_voltage(f32::from(voltage_mv) / 1000.0).await {
                        APPLIED_MV.lock(|v| v.set(voltage_mv));
                        if voltage_mv == s_voltage {
                            wlog!(Info, "power", "core voltage now {} mV", voltage_mv);
                        } else {
                            wlog!(
                                Info,
                                "power",
                                "core voltage {} mV to bring the chips up",
                                voltage_mv
                            );
                        }
                    } else {
                        power_off(&mut vcore).await;
                        if !power_on(&mut vcore, voltage_mv).await {
                            state = State::Paused;
                        }
                    }
                } else if s_frequency != frequency {
                    frequency = s_frequency;
                    wlog!(Info, "power", "frequency now {} MHz", frequency);
                    NEW_FREQUENCY.signal(frequency);
                }
            }
            State::Paused => {
                voltage_mv = s_voltage;
                frequency = s_frequency;
            }
            State::Cooling(since) => {
                let cooled = since.elapsed() >= COOLING_MIN
                    && (temp.is_nan() || temp <= COOLED_C)
                    && vr_temp.is_none_or(|t| t <= VR_COOLED_C);
                if !s_overheat_mode {
                    // cleared from the web interface: restart at the settings as they are
                    voltage_mv = wanted_mv(s_voltage);
                    frequency = s_frequency;
                    if power_on(&mut vcore, voltage_mv).await {
                        state = State::Mining;
                    }
                } else if cooled {
                    voltage_mv = s_voltage
                        .saturating_sub(OVERHEAT_VOLTAGE_STEP_MV)
                        .max(MIN_VOLTAGE_MV)
                        .min(s_voltage);
                    let min_frequency = board::FREQUENCY_OPTIONS
                        .iter()
                        .copied()
                        .min()
                        .map_or(0.0, f32::from);
                    frequency = (s_frequency - OVERHEAT_FREQUENCY_STEP_MHZ)
                        .max(min_frequency)
                        .min(s_frequency);
                    let (v, f) = (voltage_mv, frequency);
                    let _ = settings::update(|s| {
                        s.core_voltage = v;
                        s.frequency = f;
                        s.overheat_mode = false;
                    })
                    .await;
                    wlog!(
                        Warn,
                        "power",
                        "cooled down: restarting at {} mV, {} MHz",
                        voltage_mv,
                        frequency
                    );
                    voltage_mv = wanted_mv(voltage_mv);
                    if power_on(&mut vcore, voltage_mv).await {
                        state = State::Mining;
                    }
                }
            }
        }

        if !matches!(state, State::Mining) {
            // mining starts again with the fan as at boot
            pid = FanPid::new();
        }
        let fan = match state {
            State::Mining if selftest::fan_percent().is_some() => {
                selftest::fan_percent().unwrap_or(100.0)
            }
            State::Cooling(_) => 100.0,
            State::Paused => PAUSED_FAN_PERCENT,
            // the chips being brought up: no temperature yet
            State::Mining if auto_fan && !chips_read => pid.hold(),
            State::Mining if auto_fan => pid.update(
                temp,
                f32::from(temp_target),
                f32::from(min_fan),
                dt.as_millis() as f32 / 1000.0,
            ),
            State::Mining => f32::from(manual.min(100)),
        };
        if !cooling.set_fan(fan as u8).await {
            let mode = match state {
                State::Cooling(_) => "Overheat",
                State::Paused => "Paused",
                State::Mining if auto_fan => "Auto",
                State::Mining => "Manual",
            };
            let mut message = heapless::String::<64>::new();
            let _ = core::fmt::Write::write_fmt(
                &mut message,
                format_args!("Fan Control Failed ({mode})"),
            );
            status::update(|s| s.hardware_fault = Some(message));
        }

        status::update(|s| {
            s.asic_temp_c = temp;
            s.chip_temps_c = temps.chips;
            s.vr_temp_c = vr_temp;
            s.fan_rpm = fan_rpm;
            s.fan2_rpm = fan2_rpm;
            s.fan_percent = fan;
            s.power_w = reading.power_w;
            s.vin_v = reading.vin_v;
            s.vcore_v = reading.vcore_v;
            s.current_a = reading.current_a;
            // the regulator is off by intent outside mining
            s.power_fault = if mining() { reading.fault } else { None };
            s.overheat = matches!(state, State::Cooling(_));
            s.mining_paused = matches!(state, State::Paused);
        });
    }
}
