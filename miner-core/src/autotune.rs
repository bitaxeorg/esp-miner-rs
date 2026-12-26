//! Auto-tune: a test of the chips over a grid of core voltages and frequencies.
//!
//! For each core voltage from the lowest to the highest, the frequencies are tried from the
//! lowest upward. A point is applied, left to settle, then measured: hashrate from the chips'
//! hash counters, the board's input power, temperatures, the core voltage read back, the nonces
//! and those in error. The first point of a voltage that fails (errors, a limit, a chip or hash
//! domain failing) ends that voltage's row: the frequencies above it are not tested.
//!
//! This module holds the grid, its order, the measurement of a point and its abort rules, the
//! results and their JSON and storage encodings; the firmware applies the points and feeds the
//! readings.

use alloc::{boxed::Box, vec::Vec as AllocVec};
use core::fmt::Write;

use heapless::{String, Vec};

use crate::{
    json::JsonWriter,
    json_read::{elements, members, number},
};

/// The most core voltages, and the most frequencies, a test takes.
pub const MAX_STEPS: usize = 16;
/// The most values per axis of a default test.
pub const DEFAULT_MAX_STEPS: usize = 8;

/// Time a point settles before it is measured, and time it is measured (s).
pub const DEFAULT_SETTLE_S: u32 = 60;
pub const DEFAULT_MEASURE_S: u32 = 600;
/// The durations a start request may ask for (s).
pub const SETTLE_RANGE_S: (u32, u32) = (5, 600);
pub const MEASURE_RANGE_S: (u32, u32) = (10, 3600);
/// Time an estimate counts for applying a point (s).
pub const APPLY_ESTIMATE_S: u32 = 30;

/// A point is abandoned once it has at least this many nonces in error...
pub const ERRORS_MIN: u64 = 20;
/// ...and they are at least this fraction of its nonces.
pub const ERRORS_FRACTION: f64 = 0.01;
/// One-second samples in a row beyond a limit that fail a point.
pub const LIMIT_SAMPLES: u8 = 3;
/// Degrees below the temperature limits a point waits for before it raises the voltage or the
/// frequency, after the previous point.
pub const COOL_MARGIN_C: f32 = 3.0;

/// The longest gap between two samples counted as measured time (ms): a longer one counts this
/// much.
const MAX_SAMPLE_GAP_MS: u64 = 5_000;

/// Values of an axis: from `min` to `max` by `step`, `max` last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub min: u16,
    pub max: u16,
    pub step: u16,
}

impl Range {
    /// The values: `min`, `min + step`, ... below `max`, then `max`. `None` when the range is
    /// empty, the step zero, or the values more than [`MAX_STEPS`].
    pub fn values(&self) -> Option<Vec<u16, MAX_STEPS>> {
        if self.min > self.max || self.step == 0 {
            return None;
        }
        let mut values = Vec::new();
        let mut v = u32::from(self.min);
        while v < u32::from(self.max) {
            values.push(v as u16).ok()?;
            v += u32::from(self.step);
        }
        values.push(self.max).ok()?;
        Some(values)
    }

    /// How many values the range gives, at most [`MAX_STEPS`] + 1.
    fn count(&self) -> usize {
        if self.min > self.max || self.step == 0 {
            return 0;
        }
        let span = u32::from(self.max - self.min);
        (span.div_ceil(u32::from(self.step)) as usize + 1).min(MAX_STEPS + 1)
    }

    /// The range over `options`, with the smallest of `steps` that gives at most `max_values`
    /// values (the largest step when none does).
    pub fn over(options: &[u16], steps: &[u16], max_values: usize) -> Self {
        let min = options.iter().copied().min().unwrap_or(0);
        let max = options.iter().copied().max().unwrap_or(0);
        let mut range = Self { min, max, step: 1 };
        for &step in steps {
            range.step = step;
            if range.count() <= max_values {
                break;
            }
        }
        range
    }
}

/// The least hashrate of a point by default, in % of what its frequency should give: below it,
/// cores stopped hashing at a core voltage too low for them.
pub const DEFAULT_MIN_HASHRATE_PCT: f32 = 70.0;

/// The steps a default test chooses from: core voltage (mV) and frequency (MHz).
pub const VOLTAGE_STEPS: [u16; 5] = [10, 20, 25, 50, 100];
pub const FREQUENCY_STEPS: [u16; 5] = [5, 10, 25, 50, 100];

/// What fails a point, besides its errors and its chips.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// Hottest chip (°C).
    pub max_temp_c: f32,
    /// Regulator temperature (°C), where the board measures it.
    pub max_vr_temp_c: f32,
    /// Board input power (W).
    pub max_power_w: f32,
    /// Regulator output current (A), where the board measures it.
    pub max_current_a: Option<f32>,
    /// Least input voltage (V): below it the supply sags under the load.
    pub min_input_v: Option<f32>,
    /// Least hashrate of a point measured, in % of what its frequency should give; NaN: none.
    pub min_hashrate_pct: f32,
}

/// What a board allows a test, and what a test takes by default.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Board {
    /// The core voltages (mV) and frequencies (MHz) a test may take.
    pub voltage_mv: (u16, u16),
    pub frequency_mhz: (u16, u16),
    /// The highest limits a test may set.
    pub max_temp_c: f32,
    pub max_vr_temp_c: f32,
    pub max_power_w: f32,
    /// Whether the board measures the regulator temperature.
    pub has_vr_temp: bool,
    /// The default test.
    pub voltage: Range,
    pub frequency: Range,
    pub limits: Limits,
}

impl Board {
    /// A board whose settings offer `voltage_options` (mV) and `frequency_options` (MHz): a test
    /// stays within them, and by default covers them with at most [`DEFAULT_MAX_STEPS`] values
    /// per axis. `limits` are the default limits, whose temperatures and power are also the
    /// highest a test may set unless `max_*` say more.
    pub fn new(
        voltage_options: &[u16],
        frequency_options: &[u16],
        limits: Limits,
        max_temp_c: f32,
        max_vr_temp_c: f32,
        has_vr_temp: bool,
    ) -> Self {
        let voltage = Range::over(voltage_options, &VOLTAGE_STEPS, DEFAULT_MAX_STEPS);
        let frequency = Range::over(frequency_options, &FREQUENCY_STEPS, DEFAULT_MAX_STEPS);
        Self {
            voltage_mv: (voltage.min, voltage.max),
            frequency_mhz: (frequency.min, frequency.max),
            max_temp_c: max_temp_c.max(limits.max_temp_c),
            max_vr_temp_c: max_vr_temp_c.max(limits.max_vr_temp_c),
            max_power_w: limits.max_power_w,
            has_vr_temp,
            voltage,
            frequency,
            limits,
        }
    }

    /// Whether a test may take `limits`.
    fn allows(&self, limits: &Limits) -> bool {
        limits.max_temp_c <= self.max_temp_c
            && limits.max_power_w <= self.max_power_w
            && (!self.has_vr_temp || limits.max_vr_temp_c <= self.max_vr_temp_c)
    }

    /// The default test.
    pub fn default_config(&self) -> Config {
        Config {
            voltages: self.voltage.values().unwrap_or_default(),
            frequencies: self.frequency.values().unwrap_or_default(),
            settle_s: DEFAULT_SETTLE_S,
            measure_s: DEFAULT_MEASURE_S,
            limits: self.limits,
        }
    }
}

/// A test: its axes, durations and limits.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Core voltages (mV) and frequencies (MHz), each ascending.
    pub voltages: Vec<u16, MAX_STEPS>,
    pub frequencies: Vec<u16, MAX_STEPS>,
    pub settle_s: u32,
    pub measure_s: u32,
    pub limits: Limits,
}

/// Why a start request is refused.
pub type StartError = String<96>;

fn error(args: core::fmt::Arguments) -> StartError {
    let mut s = String::new();
    let _ = s.write_fmt(args);
    s
}

/// A test from a start request, a JSON object whose members (all optional, the board's defaults
/// otherwise) are `voltageMin`, `voltageMax`, `voltageStep` (mV), `frequencyMin`,
/// `frequencyMax`, `frequencyStep` (MHz), `maxTemp`, `maxVrTemp` (°C), `maxPower` (W),
/// `minHashrate` (% of the hashrate a frequency should give), `settle` and `measure` (s). Values outside what the board allows are refused, not clamped.
pub fn parse_start(body: &str, board: &Board) -> Result<Config, StartError> {
    let mut voltage = board.voltage;
    let mut frequency = board.frequency;
    let mut limits = board.limits;
    let mut settle_s = DEFAULT_SETTLE_S;
    let mut measure_s = DEFAULT_MEASURE_S;
    let trimmed = body.trim();
    if !trimmed.is_empty() {
        for member in members(trimmed) {
            let (key, value) = member.map_err(|_| error(format_args!("Invalid JSON")))?;
            let name = &key[1..key.len() - 1];
            const KNOWN: [&str; 12] = [
                "voltageMin",
                "voltageMax",
                "voltageStep",
                "frequencyMin",
                "frequencyMax",
                "frequencyStep",
                "maxTemp",
                "maxVrTemp",
                "maxPower",
                "minHashrate",
                "settle",
                "measure",
            ];
            if !KNOWN.contains(&name) {
                continue;
            }
            let Some(n) = number(value) else {
                return Err(error(format_args!("{name} must be a number")));
            };
            let whole = |lo: u32, hi: u32| -> Result<u32, StartError> {
                if n < f64::from(lo) || n > f64::from(hi) || n != f64::from(n as u32) {
                    return Err(error(format_args!("{name} must be from {lo} to {hi}")));
                }
                Ok(n as u32)
            };
            let real = |lo: f32, hi: f32| -> Result<f32, StartError> {
                if !(f64::from(lo)..=f64::from(hi)).contains(&n) {
                    return Err(error(format_args!("{name} must be from {lo} to {hi}")));
                }
                Ok(n as f32)
            };
            let (vlo, vhi) = board.voltage_mv;
            let (flo, fhi) = board.frequency_mhz;
            match name {
                "voltageMin" => voltage.min = whole(vlo.into(), vhi.into())? as u16,
                "voltageMax" => voltage.max = whole(vlo.into(), vhi.into())? as u16,
                "voltageStep" => voltage.step = whole(1, 1000)? as u16,
                "frequencyMin" => frequency.min = whole(flo.into(), fhi.into())? as u16,
                "frequencyMax" => frequency.max = whole(flo.into(), fhi.into())? as u16,
                "frequencyStep" => frequency.step = whole(1, 1000)? as u16,
                "maxTemp" => limits.max_temp_c = real(30.0, board.max_temp_c)?,
                "maxVrTemp" => limits.max_vr_temp_c = real(30.0, board.max_vr_temp_c)?,
                "maxPower" => limits.max_power_w = real(1.0, board.max_power_w)?,
                "minHashrate" => limits.min_hashrate_pct = real(0.0, 100.0)?,
                "settle" => settle_s = whole(SETTLE_RANGE_S.0, SETTLE_RANGE_S.1)?,
                "measure" => measure_s = whole(MEASURE_RANGE_S.0, MEASURE_RANGE_S.1)?,
                _ => {}
            }
        }
    }
    let axis = |range: Range, what: &str, many: &str| -> Result<Vec<u16, MAX_STEPS>, StartError> {
        if range.min > range.max {
            return Err(error(format_args!(
                "The lowest {what} is above the highest"
            )));
        }
        range.values().ok_or_else(|| {
            error(format_args!(
                "More than {MAX_STEPS} {many}: choose a larger step"
            ))
        })
    };
    Ok(Config {
        voltages: axis(voltage, "core voltage", "core voltages")?,
        frequencies: axis(frequency, "frequency", "frequencies")?,
        settle_s,
        measure_s,
        limits,
    })
}

/// What a point of the grid is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum CellState {
    /// Not tested yet.
    #[default]
    Pending = 0,
    Running = 1,
    /// Measured to the end.
    Done = 2,
    /// Abandoned, for its reason.
    Failed = 3,
    /// Not tested: a lower frequency of its core voltage failed, or its frequency got less
    /// efficient and slower between two lower core voltages.
    Skipped = 4,
    /// Cut short by the end of the test (stopped, or a restart).
    Interrupted = 5,
}

impl CellState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Interrupted => "interrupted",
        }
    }

    fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::Pending,
            1 => Self::Running,
            2 => Self::Done,
            3 => Self::Failed,
            4 => Self::Skipped,
            5 => Self::Interrupted,
            _ => return None,
        })
    }
}

/// Why a point failed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Reason {
    #[default]
    None = 0,
    /// Too many nonces in error.
    Errors = 1,
    /// The hottest chip above its limit.
    Temperature = 2,
    /// The regulator above its limit.
    VrTemperature = 3,
    /// The input power above its limit.
    Power = 4,
    /// The regulator current above its limit.
    Current = 5,
    /// The input voltage sagging below its limit.
    InputVoltage = 6,
    /// The regulator reported a fault.
    RegulatorFault = 7,
    /// A hash domain stopped.
    HashDomain = 8,
    /// A chip stopped, or went missing.
    Chip = 9,
    /// The chain failed and was brought up again.
    Chain = 10,
    /// The chips hashed nothing.
    NoHashrate = 11,
    /// The core voltage or the frequency was not reached in time.
    NotApplied = 12,
    /// Measured under [`Limits::min_hashrate_pct`] of the hashrate expected at its frequency.
    LowHashrate = 13,
}

impl Reason {
    /// Whether a point that failed so may leave the chips in a state only a new bring-up clears
    /// (a hash domain that stopped stays stopped when the core voltage rises): the next point
    /// starts from a chain brought up again at its own core voltage.
    pub fn needs_bring_up(self) -> bool {
        matches!(
            self,
            Self::HashDomain
                | Self::Chip
                | Self::Chain
                | Self::NoHashrate
                | Self::RegulatorFault
                | Self::NotApplied
                | Self::LowHashrate
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Errors => "errors",
            Self::Temperature => "temperature",
            Self::VrTemperature => "vrTemperature",
            Self::Power => "power",
            Self::Current => "current",
            Self::InputVoltage => "inputVoltage",
            Self::RegulatorFault => "regulatorFault",
            Self::HashDomain => "hashDomain",
            Self::Chip => "chip",
            Self::Chain => "chain",
            Self::NoHashrate => "noHashrate",
            Self::NotApplied => "notApplied",
            Self::LowHashrate => "lowHashrate",
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Errors,
            2 => Self::Temperature,
            3 => Self::VrTemperature,
            4 => Self::Power,
            5 => Self::Current,
            6 => Self::InputVoltage,
            7 => Self::RegulatorFault,
            8 => Self::HashDomain,
            9 => Self::Chip,
            10 => Self::Chain,
            11 => Self::NoHashrate,
            12 => Self::NotApplied,
            13 => Self::LowHashrate,
            _ => Self::None,
        }
    }
}

/// A point's results. Measurements are NaN when unknown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub state: CellState,
    pub reason: Reason,
    /// Time measured (s), the chips having work.
    pub measured_s: u16,
    /// Average hashrate (GH/s) and board input power (W).
    pub hashrate_ghs: f32,
    pub power_w: f32,
    /// Hottest chip: average and maximum (°C).
    pub temp_avg_c: f32,
    pub temp_max_c: f32,
    /// Regulator: average and maximum (°C).
    pub vr_temp_avg_c: f32,
    pub vr_temp_max_c: f32,
    /// Core voltage read back (mV).
    pub vcore_mv: f32,
    /// Nonces the chips returned, and those in error, while measured.
    pub nonces: u32,
    pub errors: u32,
    /// Fan: highest duty (%).
    pub fan_max_pct: f32,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            state: CellState::Pending,
            reason: Reason::None,
            measured_s: 0,
            hashrate_ghs: f32::NAN,
            power_w: f32::NAN,
            temp_avg_c: f32::NAN,
            temp_max_c: f32::NAN,
            vr_temp_avg_c: f32::NAN,
            vr_temp_max_c: f32::NAN,
            vcore_mv: f32::NAN,
            nonces: 0,
            errors: 0,
            fan_max_pct: f32::NAN,
        }
    }
}

impl Cell {
    /// Joules per terahash: watts per TH/s. NaN without power or hashrate.
    pub fn efficiency_j_th(&self) -> f32 {
        if self.hashrate_ghs > 0.0 && self.power_w > 0.0 {
            self.power_w / (self.hashrate_ghs / 1000.0)
        } else {
            f32::NAN
        }
    }
}

/// How a test ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum End {
    Completed = 1,
    /// Stopped from the web interface.
    Stopped = 2,
    /// The device restarted during the test.
    Interrupted = 3,
    /// The overheat protection cut the core power.
    Overheat = 4,
    /// A hardware fault stopped the chips.
    HardwareFault = 5,
    /// The core voltage or frequency settings were changed.
    SettingsChanged = 6,
    /// Mining was paused, or the core power did not come up.
    Paused = 7,
}

impl End {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Stopped => "stopped",
            Self::Interrupted => "interrupted",
            Self::Overheat => "overheat",
            Self::HardwareFault => "hardwareFault",
            Self::SettingsChanged => "settingsChanged",
            Self::Paused => "paused",
        }
    }

    fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => Self::Completed,
            2 => Self::Stopped,
            3 => Self::Interrupted,
            4 => Self::Overheat,
            5 => Self::HardwareFault,
            6 => Self::SettingsChanged,
            7 => Self::Paused,
            _ => return None,
        })
    }
}

/// A whole number of seconds, the member `name` of a request.
fn duration(name: &str, value: &str, (lo, hi): (u32, u32)) -> Result<u32, StartError> {
    match number(value) {
        Some(n) if n >= f64::from(lo) && n <= f64::from(hi) && n == f64::from(n as u32) => {
            Ok(n as u32)
        }
        _ => Err(error(format_args!("{name} must be from {lo} to {hi}"))),
    }
}

/// Points of a finished test to measure again, and for how long.
#[derive(Clone, Debug, PartialEq)]
pub struct RetestRequest {
    /// Their cells, each once.
    cells: AllocVec<u8>,
    settle_s: u32,
    measure_s: u32,
}

impl RetestRequest {
    pub fn points(&self) -> usize {
        self.cells.len()
    }

    pub fn measure_s(&self) -> u32 {
        self.measure_s
    }
}

/// The points of `run` to measure again, from a request's JSON: an object whose `points` are
/// arrays of a core voltage (mV) and a frequency (MHz) of the test, and whose optional `settle`
/// and `measure` (s) take the place of the test's. The test's limits stay.
pub fn parse_retest(body: &str, run: &Run, board: &Board) -> Result<RetestRequest, StartError> {
    run.can_go_on(board)?;
    let mut request = RetestRequest {
        cells: AllocVec::new(),
        settle_s: run.config.settle_s,
        measure_s: run.config.measure_s,
    };
    let invalid = || error(format_args!("Invalid JSON"));
    for member in members(body.trim()) {
        let (key, value) = member.map_err(|_| invalid())?;
        let name = &key[1..key.len() - 1];
        match name {
            "settle" => request.settle_s = duration(name, value, SETTLE_RANGE_S)?,
            "measure" => request.measure_s = duration(name, value, MEASURE_RANGE_S)?,
            "points" => {
                for point in elements(value).ok_or_else(invalid)? {
                    let i = run.cell_of_point(point.map_err(|_| invalid())?, board)?;
                    if !request.cells.contains(&i) {
                        request.cells.push(i);
                    }
                }
            }
            _ => {}
        }
    }
    if request.cells.is_empty() {
        return Err(error(format_args!("No point to test again")));
    }
    Ok(request)
}

/// A finished test's axes made longer, and how long its points left to test settle and are
/// measured.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtendRequest {
    voltages: Vec<u16, MAX_STEPS>,
    frequencies: Vec<u16, MAX_STEPS>,
    settle_s: u32,
    measure_s: u32,
    points: usize,
}

impl ExtendRequest {
    /// The points to test, at most: fewer when core voltages or frequencies end early.
    pub fn points(&self) -> usize {
        self.points
    }

    pub fn measure_s(&self) -> u32 {
        self.measure_s
    }

    /// The core voltages (mV) and frequencies (MHz) of the test once extended.
    pub fn axes(&self) -> (&[u16], &[u16]) {
        (&self.voltages, &self.frequencies)
    }
}

/// The step of an axis: the largest between two of its values, the first and the last being
/// possibly closer; `default` for a single value.
fn step_of(axis: &[u16], default: u16) -> u16 {
    let steps = axis.windows(2).map(|w| w[1] - w[0]);
    steps.max().unwrap_or(default).max(1)
}

/// `axis` with more values on either side, by `step`, down to `min` and up to `max`, which are its
/// ends. `None` when they are more than [`MAX_STEPS`].
fn extended_axis(axis: &[u16], (min, max): (u16, u16), step: u16) -> Option<Vec<u16, MAX_STEPS>> {
    let mut values = Vec::from_slice(axis).ok()?;
    while let Some(&lowest) = values.first().filter(|&&v| v > min) {
        values
            .insert(0, lowest.saturating_sub(step).max(min))
            .ok()?;
    }
    while let Some(&highest) = values.last().filter(|&&v| v < max) {
        values.push(highest.saturating_add(step).min(max)).ok()?;
    }
    Some(values)
}

/// A finished test made larger, from a request's JSON: an object whose optional `voltageMin`,
/// `voltageMax` (mV), `frequencyMin` and `frequencyMax` (MHz) are the new ends of the axes, which
/// keep their steps, and whose optional `settle` and `measure` (s) take the place of the test's.
/// The test's limits stay. The points added are tested, and those the test had left; with the same
/// ends, a test that was stopped or cut goes on.
pub fn parse_extend(body: &str, run: &Run, board: &Board) -> Result<ExtendRequest, StartError> {
    run.can_go_on(board)?;
    let config = &run.config;
    let ends = |axis: &[u16]| {
        let first = axis.first().copied().unwrap_or(0);
        (first, axis.last().copied().unwrap_or(first))
    };
    let (mut voltage, mut frequency) = (ends(&config.voltages), ends(&config.frequencies));
    let within = |ends: (u16, u16), (lo, hi): (u16, u16)| lo <= ends.0 && ends.1 <= hi;
    if !within(voltage, board.voltage_mv) || !within(frequency, board.frequency_mhz) {
        return Err(error(format_args!(
            "The test goes beyond what the board allows: start a new test"
        )));
    }
    let mut settle_s = config.settle_s;
    let mut measure_s = config.measure_s;
    let trimmed = body.trim();
    if !trimmed.is_empty() {
        for member in members(trimmed) {
            let (key, value) = member.map_err(|_| error(format_args!("Invalid JSON")))?;
            let name = &key[1..key.len() - 1];
            // an axis only gets longer
            let end = |lo: u16, hi: u16| match number(value) {
                Some(n) if n >= lo.into() && n <= hi.into() && n == f64::from(n as u16) => {
                    Ok(n as u16)
                }
                _ => Err(error(format_args!("{name} must be from {lo} to {hi}"))),
            };
            match name {
                "voltageMin" => voltage.0 = end(board.voltage_mv.0, ends(&config.voltages).0)?,
                "voltageMax" => voltage.1 = end(ends(&config.voltages).1, board.voltage_mv.1)?,
                "frequencyMin" => {
                    frequency.0 = end(board.frequency_mhz.0, ends(&config.frequencies).0)?;
                }
                "frequencyMax" => {
                    frequency.1 = end(ends(&config.frequencies).1, board.frequency_mhz.1)?;
                }
                "settle" => settle_s = duration(name, value, SETTLE_RANGE_S)?,
                "measure" => measure_s = duration(name, value, MEASURE_RANGE_S)?,
                _ => {}
            }
        }
    }
    let axis = |axis: &[u16], ends: (u16, u16), step: u16, many: &str| {
        extended_axis(axis, ends, step_of(axis, step)).ok_or_else(|| {
            error(format_args!(
                "More than {MAX_STEPS} {many}: extend the test less far"
            ))
        })
    };
    let mut request = ExtendRequest {
        voltages: axis(
            &config.voltages,
            voltage,
            board.voltage.step,
            "core voltages",
        )?,
        frequencies: axis(
            &config.frequencies,
            frequency,
            board.frequency.step,
            "frequencies",
        )?,
        settle_s,
        measure_s,
        points: 0,
    };
    request.points = request
        .voltages
        .iter()
        .flat_map(|&mv| request.frequencies.iter().map(move |&mhz| (mv, mhz)))
        .filter(|&(mv, mhz)| run.extended_cell(mv, mhz).state == CellState::Pending)
        .count();
    if request.points == 0 {
        return Err(error(format_args!(
            "No point to add: extend the core voltages or the frequencies"
        )));
    }
    Ok(request)
}

/// Points of a finished test being measured again: the other points keep their results.
#[derive(Clone, Debug, PartialEq)]
struct Retest {
    /// How the test had ended.
    end: End,
    settle_s: u32,
    measure_s: u32,
    /// How many points are measured again.
    points: usize,
    /// Those that are not yet (their cells), with the results they had.
    before: AllocVec<(usize, Cell)>,
}

/// Makes a grid's cells on the heap: so many, all the same. Up to 11 KiB, which the caller puts
/// in the memory it chooses.
pub type MakeCells = fn(usize, Cell) -> Box<[Cell]>;

/// A test and its results.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub config: Config,
    /// Row by row: core voltage `v`, frequency `f` at `v * frequencies + f`.
    pub cells: Box<[Cell]>,
    /// `None` while the test runs.
    pub end: Option<End>,
    /// The core voltage (mV) and frequency (MHz) of the settings when the test started.
    pub before_mv: u16,
    pub before_mhz: f32,
    /// The last point tested a second time (its cell).
    retried: Option<usize>,
    /// While points of the finished test are measured again.
    retest: Option<Retest>,
}

impl Run {
    pub fn new(config: Config, before_mv: u16, before_mhz: f32, make: MakeCells) -> Self {
        let cells = config.voltages.len() * config.frequencies.len();
        Self {
            config,
            cells: make(cells, Cell::default()),
            end: None,
            before_mv,
            before_mhz,
            retried: None,
            retest: None,
        }
    }

    pub fn running(&self) -> bool {
        self.end.is_none()
    }

    /// The cell of core voltage `v` and frequency `f`.
    pub fn index(&self, v: usize, f: usize) -> usize {
        v * self.config.frequencies.len() + f
    }

    /// The cells of the grid, row by row.
    pub fn grid(&self) -> &[Cell] {
        &self.cells
    }

    /// Whether cell `i` is still to be tested: a pending one, among those measured again when
    /// some are.
    fn to_test(&self, i: usize) -> bool {
        self.cells[i].state == CellState::Pending
            && self
                .retest
                .as_ref()
                .is_none_or(|r| r.before.iter().any(|&(j, _)| j == i))
    }

    /// The next point to test, as (core voltage index, frequency index): the first one left, row
    /// by row, each row from its lowest frequency.
    pub fn next_point(&self) -> Option<(usize, usize)> {
        let width = self.config.frequencies.len();
        let i = (0..self.cells.len()).find(|&i| self.to_test(i))?;
        Some((i / width, i % width))
    }

    /// Whether points of this test can be tested on `board`: why not otherwise. A stored test may
    /// come from a firmware that allowed more.
    fn can_go_on(&self, board: &Board) -> Result<(), StartError> {
        if self.running() {
            return Err(error(format_args!("An auto-tune test is already running")));
        }
        if !board.allows(&self.config.limits) {
            return Err(error(format_args!(
                "The test's limits are above the board's: start a new test"
            )));
        }
        Ok(())
    }

    /// Shows `cell`'s readings in the running point's place while it is measured.
    pub fn live(&mut self, cell: Cell) {
        if let Some(c) = self
            .cells
            .iter_mut()
            .find(|c| c.state == CellState::Running)
        {
            *c = Cell {
                state: CellState::Running,
                ..cell
            };
        }
    }

    /// Marks point (`v`, `f`) as running.
    pub fn begin(&mut self, v: usize, f: usize) {
        let i = self.index(v, f);
        self.cells[i].state = CellState::Running;
    }

    /// The cell of `point`, the JSON array of a core voltage (mV) and a frequency (MHz) of the
    /// test that `board` allows.
    fn cell_of_point(&self, point: &str, board: &Board) -> Result<u8, StartError> {
        let mut values = elements(point)
            .into_iter()
            .flatten()
            .map(|v| v.ok().and_then(number));
        let (Some(Some(mv)), Some(Some(mhz)), None) = (values.next(), values.next(), values.next())
        else {
            return Err(error(format_args!(
                "A point is a core voltage (mV) and a frequency (MHz)"
            )));
        };
        let place = |axis: &[u16], value: f64| axis.iter().position(|&a| f64::from(a) == value);
        let (Some(v), Some(f)) = (
            place(&self.config.voltages, mv),
            place(&self.config.frequencies, mhz),
        ) else {
            return Err(error(format_args!("{mv} mV, {mhz} MHz is not in the test")));
        };
        let within = |value: u16, (lo, hi): (u16, u16)| (lo..=hi).contains(&value);
        if !within(self.config.voltages[v], board.voltage_mv)
            || !within(self.config.frequencies[f], board.frequency_mhz)
        {
            return Err(error(format_args!(
                "{mv} mV, {mhz} MHz is beyond what the board allows"
            )));
        }
        Ok(self.index(v, f) as u8)
    }

    /// Runs the finished test again for the points of `request` alone: the others keep their
    /// results, and so do these until measured again.
    pub fn retest(&mut self, request: &RetestRequest) {
        let Some(end) = self.end.take() else {
            return;
        };
        let before = request
            .cells
            .iter()
            .map(|&i| (i.into(), core::mem::take(&mut self.cells[usize::from(i)])))
            .collect();
        self.retried = None;
        self.retest = Some(Retest {
            end,
            settle_s: request.settle_s,
            measure_s: request.measure_s,
            points: request.points(),
            before,
        });
    }

    /// The state of point (`v`, `f`).
    fn state(&self, v: usize, f: usize) -> CellState {
        self.cells[self.index(v, f)].state
    }

    /// Whether `cell`, at point (`v`, `f`), is both less efficient (more J/TH) and slower (fewer
    /// GH/s) than the nearest core voltage below that passed at its frequency.
    fn worse_than_below(&self, v: usize, f: usize, cell: &Cell) -> bool {
        let below = (0..v).rev().find(|&b| self.state(b, f) == CellState::Done);
        below.is_some_and(|b| {
            let below = &self.cells[self.index(b, f)];
            cell.efficiency_j_th() > below.efficiency_j_th()
                && cell.hashrate_ghs < below.hashrate_ghs
        })
    }

    /// Whether point (`v`, `f`), skipped, was so by a failure at a lower frequency, not by lower
    /// core voltages. The results can no longer tell once points are measured again, so the
    /// points tested around it do: none at a higher frequency, and a failure below, or no core
    /// voltage below that passed at its frequency.
    fn skipped_by_failure(&self, v: usize, f: usize) -> bool {
        let tested = |s: &CellState| matches!(s, CellState::Done | CellState::Failed);
        let row = |range: core::ops::Range<usize>| range.map(|g| self.state(v, g));
        !row(f + 1..self.config.frequencies.len()).any(|s| tested(&s))
            && (row(0..f).rev().find(tested) == Some(CellState::Failed)
                || !(0..v).any(|b| self.state(b, f) == CellState::Done))
    }

    /// Whether core voltage `v` ended: a frequency failed, and those above it are not to be
    /// tested.
    fn voltage_ended(&self, v: usize) -> bool {
        for f in (0..self.config.frequencies.len()).rev() {
            match self.state(v, f) {
                CellState::Failed => return true,
                CellState::Skipped if self.skipped_by_failure(v, f) => return true,
                CellState::Skipped => {}
                _ => return false,
            }
        }
        false
    }

    /// Whether frequency `f` ended: it got less efficient and slower at a core voltage, and those
    /// above are not to be tested.
    fn frequency_ended(&self, f: usize) -> bool {
        for v in (0..self.config.voltages.len()).rev() {
            match self.state(v, f) {
                CellState::Done => {
                    return self.worse_than_below(v, f, &self.cells[self.index(v, f)])
                }
                CellState::Skipped if !self.skipped_by_failure(v, f) => return true,
                CellState::Skipped => {}
                _ => return false,
            }
        }
        false
    }

    /// The cell of core voltage `mv` and frequency `mhz` in the test extended to them: a point
    /// tested keeps its result; one left, or cut short, is to be tested, as is a new one unless
    /// its core voltage or its frequency ended.
    fn extended_cell(&self, mv: u16, mhz: u16) -> Cell {
        let (voltages, frequencies) = (&self.config.voltages, &self.config.frequencies);
        let v = voltages.iter().position(|&a| a == mv);
        let f = frequencies.iter().position(|&a| a == mhz);
        let above = |axis: &[u16], value: u16| axis.last().is_some_and(|&last| value > last);
        let ended = match (v, f) {
            (Some(v), Some(f)) => {
                let cell = self.cells[self.index(v, f)];
                return match cell.state {
                    CellState::Done | CellState::Failed | CellState::Skipped => cell,
                    _ => Cell::default(),
                };
            }
            (Some(v), None) => above(frequencies, mhz) && self.voltage_ended(v),
            (None, Some(f)) => above(voltages, mv) && self.frequency_ended(f),
            (None, None) => false,
        };
        Cell {
            state: if ended {
                CellState::Skipped
            } else {
                CellState::Pending
            },
            ..Cell::default()
        }
    }

    /// Runs the finished test again over the larger grid of `request`: the points tested keep
    /// their results, those left and those added are tested by the rules of a new test.
    pub fn extend(&mut self, request: &ExtendRequest, make: MakeCells) {
        if self.running() {
            return;
        }
        let points = request
            .voltages
            .iter()
            .flat_map(|&mv| request.frequencies.iter().map(move |&mhz| (mv, mhz)));
        let mut cells = make(
            request.voltages.len() * request.frequencies.len(),
            Cell::default(),
        );
        for (cell, (mv, mhz)) in cells.iter_mut().zip(points) {
            *cell = self.extended_cell(mv, mhz);
        }
        self.cells = cells;
        self.config.voltages = request.voltages.clone();
        self.config.frequencies = request.frequencies.clone();
        self.config.settle_s = request.settle_s;
        self.config.measure_s = request.measure_s;
        self.retried = None;
        self.end = None;
    }

    /// The test as its points are run now: with the durations asked for when some of them are
    /// measured again.
    pub fn running_config(&self) -> Config {
        let mut config = self.config.clone();
        if let Some(retest) = &self.retest {
            config.settle_s = retest.settle_s;
            config.measure_s = retest.measure_s;
        }
        config
    }

    /// Whether point (`v`, `f`), which failed for `reason`, is to be tested again: once, after a
    /// chain error, which a disturbance on the chips' line can cause at any core voltage. It is
    /// then the next point.
    pub fn retry(&mut self, v: usize, f: usize, reason: Reason) -> bool {
        let i = self.index(v, f);
        if reason != Reason::Chain || self.retried == Some(i) {
            return false;
        }
        self.retried = Some(i);
        self.cells[i] = Cell::default();
        true
    }

    /// Records the result of point (`v`, `f`). A failed point ends its row: the higher frequencies
    /// of its core voltage are skipped. A point both less efficient (more J/TH) and slower (fewer
    /// GH/s) than the nearest core voltage below that passed at its frequency ends its column: the
    /// higher core voltages of that frequency are skipped. While either improves, they are still
    /// tested: a best point may lie above. A point measured again ends neither: each point asked
    /// for is tested.
    pub fn finish(&mut self, v: usize, f: usize, cell: Cell) {
        let i = self.index(v, f);
        self.cells[i] = cell;
        if let Some(retest) = self.retest.as_mut() {
            retest.before.retain(|&(j, _)| j != i);
            return;
        }
        let width = self.config.frequencies.len();
        let skip = |cells: &mut [Cell], j: usize| {
            if cells[j].state == CellState::Pending {
                cells[j].state = CellState::Skipped;
            }
        };
        match cell.state {
            CellState::Failed => {
                for above in f + 1..width {
                    skip(&mut self.cells, v * width + above);
                }
            }
            CellState::Done if self.worse_than_below(v, f, &cell) => {
                for above in v + 1..self.config.voltages.len() {
                    skip(&mut self.cells, above * width + f);
                }
            }
            _ => {}
        }
    }

    /// Ends the test: a running point is interrupted. Points that were to be measured again and
    /// are not get their results back, and the test ends as it had, unless something other than
    /// the user ended it.
    pub fn stop(&mut self, end: End) {
        if let Some(retest) = self.retest.take() {
            for (i, cell) in retest.before {
                self.cells[i] = cell;
            }
            self.end = Some(match end {
                End::Completed | End::Stopped => retest.end,
                _ => end,
            });
            return;
        }
        for cell in self.cells.iter_mut() {
            if cell.state == CellState::Running {
                cell.state = CellState::Interrupted;
            }
        }
        self.end = Some(end);
    }

    /// The test as read back after a restart: one that was running is interrupted.
    pub fn restored(mut self) -> Self {
        if self.end.is_none() {
            self.stop(End::Interrupted);
        }
        self
    }

    /// An upper bound of the time left (s), `current_left_s` being what the running point still
    /// needs.
    pub fn remaining_s(&self, current_left_s: u32) -> u32 {
        if !self.running() {
            return 0;
        }
        let pending = (0..self.cells.len()).filter(|&i| self.to_test(i)).count() as u32;
        let config = self.running_config();
        let per_point = config.settle_s + config.measure_s + APPLY_ESTIMATE_S;
        pending * per_point + current_left_s
    }

    /// The best point measured to the end: the lowest J/TH, as (core voltage index, frequency
    /// index).
    pub fn best(&self) -> Option<(usize, usize)> {
        let width = self.config.frequencies.len();
        let mut best: Option<(usize, f32)> = None;
        for (i, cell) in self.grid().iter().enumerate() {
            let e = cell.efficiency_j_th();
            if cell.state == CellState::Done && !e.is_nan() && best.is_none_or(|(_, b)| e < b) {
                best = Some((i, e));
            }
        }
        best.map(|(i, _)| (i / width, i % width))
    }
}

// ---- measuring a point

/// The phase of a point, or of the end of a test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The core voltage and frequency moving to the point's.
    Applying,
    /// Waiting for the chips and regulator to cool below their limits before going up.
    Cooling,
    Settling,
    Measuring,
    /// The settings coming back at the end of the test.
    Restoring,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Applying => "applying",
            Self::Cooling => "cooling",
            Self::Settling => "settling",
            Self::Measuring => "measuring",
            Self::Restoring => "restoring",
        }
    }
}

/// Where the running point stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub voltage_mv: u16,
    pub frequency_mhz: u16,
    pub phase: Phase,
    /// The chips have no work: the point waits.
    pub waiting: bool,
    /// Time spent in the phase and its length (s), the length 0 when not known.
    pub elapsed_s: u32,
    pub duration_s: u32,
}

impl Progress {
    /// An upper bound of the time the point still needs (s).
    pub fn left_s(&self, config: &Config) -> u32 {
        let left = self.duration_s.saturating_sub(self.elapsed_s);
        match self.phase {
            Phase::Applying | Phase::Cooling => {
                APPLY_ESTIMATE_S + config.settle_s + config.measure_s
            }
            Phase::Settling => left + config.measure_s,
            Phase::Measuring => left,
            Phase::Restoring => 0,
        }
    }
}

/// The readings a point is measured from, taken once a second. Measurements are NaN or `None`
/// when unknown; counts are totals since the start of the firmware.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub now_ms: u64,
    /// The chips are mining with work from the pool.
    pub has_work: bool,
    /// Hashes the chips did, and when they were counted (ms).
    pub hashes: f64,
    pub hashes_at_ms: u64,
    pub valid_nonces: u64,
    pub invalid_nonces: u64,
    /// Hottest chip (°C).
    pub temp_c: f32,
    pub vr_temp_c: Option<f32>,
    /// Fan duty (%).
    pub fan_percent: Option<f32>,
    pub power_w: Option<f32>,
    pub input_v: Option<f32>,
    pub vcore_v: Option<f32>,
    pub current_a: Option<f32>,
    pub regulator_fault: bool,
    /// Hash domains reported stopped, and chain restarts.
    pub domain_stops: u32,
    pub chain_restarts: u32,
    /// Chips on the chain, and the hashrate of the slowest and fastest chip (GH/s) at the last
    /// counter reading.
    pub chips: u8,
    pub slowest_chip_ghs: f32,
    pub fastest_chip_ghs: f32,
}

/// What a sample makes of a point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    Continue,
    /// Measured to the end, or failed: the point's cell.
    Finished(Cell),
}

/// A chip is stopped below this fraction of the fastest chip...
const CHIP_LOW_FRACTION: f32 = 0.25;
/// ...for this many counter readings in a row, the fastest at least this fast (GH/s).
const CHIP_STOPPED_READINGS: u8 = 12;
const CHIP_MIN_FASTEST_GHS: f32 = 1.0;

/// Counts samples in a row beyond a limit.
#[derive(Clone, Copy, Default, Debug)]
struct Streak(u8);

impl Streak {
    /// Takes a sample, `beyond` its limit; true once [`LIMIT_SAMPLES`] in a row were.
    fn take(&mut self, beyond: bool) -> bool {
        self.0 = if beyond { self.0.saturating_add(1) } else { 0 };
        self.0 >= LIMIT_SAMPLES
    }
}

/// Running sum and maximum of a measurement.
#[derive(Clone, Copy, Debug)]
struct Stat {
    sum: f64,
    count: u32,
    max: f32,
}

impl Default for Stat {
    fn default() -> Self {
        Self {
            sum: 0.0,
            count: 0,
            max: f32::NAN,
        }
    }
}

impl Stat {
    fn add(&mut self, v: Option<f32>) {
        if let Some(v) = v.filter(|v| !v.is_nan()) {
            self.sum += f64::from(v);
            self.count += 1;
            if self.max.is_nan() || v > self.max {
                self.max = v;
            }
        }
    }

    fn mean(&self) -> f32 {
        if self.count == 0 {
            f32::NAN
        } else {
            (self.sum / f64::from(self.count)) as f32
        }
    }
}

/// The readings of a point: hottest chip, regulator, input power and core voltage.
#[derive(Clone, Copy, Debug, Default)]
struct Readings {
    temp: Stat,
    vr_temp: Stat,
    power: Stat,
    vcore: Stat,
    fan: Stat,
}

impl Readings {
    fn add(&mut self, s: &Sample) {
        self.temp.add(Some(s.temp_c));
        self.vr_temp.add(s.vr_temp_c);
        self.power.add(s.power_w);
        self.vcore.add(s.vcore_v);
        self.fan.add(s.fan_percent);
    }
}

/// The measurement of a point and its abort rules: fed a [`Sample`] every second, it applies the
/// limits once armed, settles for the test's settle time with work, then measures for its measure
/// time with work, and fails the point at the first rule broken.
#[derive(Clone, Debug)]
pub struct PointMeter {
    settle_ms: u64,
    measure_ms: u64,
    limits: Limits,
    phase: Phase,
    /// The limits apply (after the cool-down).
    armed: bool,
    chips: u8,
    expected_ghs: f32,
    domain_stops: u32,
    chain_restarts: u32,
    last_ms: u64,
    last_work: bool,
    settled_ms: u64,
    measured_ms: u64,
    // the hash counters: the last reading, and whether the chips had work since
    hash_base: Option<(f64, u64)>,
    work_since_reading: bool,
    hashes: f64,
    hash_ms: u64,
    nonce_base: Option<(u64, u64)>,
    nonces: u64,
    errors: u64,
    temp_streak: Streak,
    vr_streak: Streak,
    power_streak: Streak,
    current_streak: Streak,
    input_streak: Streak,
    slow_chip_readings: u8,
    last_chip_reading_ms: u64,
    /// While measured, and since armed: a failed point shows the readings that failed it.
    measured: Readings,
    since_armed: Readings,
}

impl PointMeter {
    /// A point of `config` starting at `first`, its chain of `chips` chips expected to hash
    /// `expected_ghs` at its frequency (NaN: unknown, no point fails for its hashrate).
    pub fn new(config: &Config, chips: u8, expected_ghs: f32, first: &Sample) -> Self {
        Self {
            settle_ms: u64::from(config.settle_s) * 1000,
            measure_ms: u64::from(config.measure_s) * 1000,
            limits: config.limits,
            phase: Phase::Applying,
            armed: false,
            chips,
            expected_ghs,
            domain_stops: first.domain_stops,
            chain_restarts: first.chain_restarts,
            last_ms: first.now_ms,
            last_work: first.has_work,
            settled_ms: 0,
            measured_ms: 0,
            hash_base: None,
            work_since_reading: false,
            hashes: 0.0,
            hash_ms: 0,
            nonce_base: None,
            nonces: 0,
            errors: 0,
            temp_streak: Streak::default(),
            vr_streak: Streak::default(),
            power_streak: Streak::default(),
            current_streak: Streak::default(),
            input_streak: Streak::default(),
            slow_chip_readings: 0,
            last_chip_reading_ms: first.hashes_at_ms,
            measured: Readings::default(),
            since_armed: Readings::default(),
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Takes the chain's counters of `s` as the point's own: a bring-up the test asked for, and
    /// what the chain counted before it, do not fail the point.
    pub fn rebase(&mut self, s: &Sample) {
        self.domain_stops = s.domain_stops;
        self.chain_restarts = s.chain_restarts;
    }

    /// The limits apply from now on.
    pub fn arm(&mut self) {
        self.armed = true;
    }

    /// Whether `s` is cool enough to go up: the chips and the regulator [`COOL_MARGIN_C`] below
    /// their limits (an unknown temperature counts as cool).
    pub fn cool(&self, s: &Sample) -> bool {
        let chips = s.temp_c.is_nan() || s.temp_c <= self.limits.max_temp_c - COOL_MARGIN_C;
        let vr = s
            .vr_temp_c
            .is_none_or(|t| t <= self.limits.max_vr_temp_c - COOL_MARGIN_C);
        chips && vr
    }

    /// The point's core voltage and frequency are reached: it settles, the limits applying.
    pub fn applied(&mut self) {
        self.armed = true;
        self.phase = Phase::Settling;
    }

    /// Time spent in the current phase and its length (s).
    pub fn progress(&self) -> (u32, u32) {
        match self.phase {
            Phase::Settling => (
                (self.settled_ms / 1000) as u32,
                (self.settle_ms / 1000) as u32,
            ),
            Phase::Measuring => (
                (self.measured_ms / 1000) as u32,
                (self.measure_ms / 1000) as u32,
            ),
            _ => (0, 0),
        }
    }

    /// The cell of the point as measured so far, in `state`: the readings while measured, or for
    /// a point not measured to the end those since the limits applied, its power the highest.
    pub fn cell(&self, state: CellState, reason: Reason) -> Cell {
        if state == CellState::Done {
            self.cell_of(state, reason, &self.measured, true)
        } else {
            self.cell_of(state, reason, &self.since_armed, false)
        }
    }

    /// The running point as measured so far, to show while it runs: nothing before it is
    /// measured, then the readings while measured, its power their average.
    pub fn live(&self) -> Cell {
        self.cell_of(CellState::Running, Reason::None, &self.measured, true)
    }

    fn cell_of(&self, state: CellState, reason: Reason, r: &Readings, mean_power: bool) -> Cell {
        let hashrate = if self.hash_ms > 0 {
            (self.hashes / (self.hash_ms as f64 / 1000.0) / 1e9) as f32
        } else {
            f32::NAN
        };
        let vcore = r.vcore.mean();
        Cell {
            state,
            reason,
            measured_s: (self.measured_ms / 1000).min(u64::from(u16::MAX)) as u16,
            hashrate_ghs: hashrate,
            power_w: if mean_power {
                r.power.mean()
            } else {
                r.power.max
            },
            temp_avg_c: r.temp.mean(),
            temp_max_c: r.temp.max,
            vr_temp_avg_c: r.vr_temp.mean(),
            vr_temp_max_c: r.vr_temp.max,
            vcore_mv: vcore * 1000.0,
            nonces: self.nonces.min(u64::from(u32::MAX)) as u32,
            errors: self.errors.min(u64::from(u32::MAX)) as u32,
            fan_max_pct: r.fan.max,
        }
    }

    fn fail(&self, reason: Reason) -> Verdict {
        Verdict::Finished(self.cell(CellState::Failed, reason))
    }

    /// Takes the sample of this second.
    pub fn tick(&mut self, s: &Sample) -> Verdict {
        let dt = s.now_ms.saturating_sub(self.last_ms).min(MAX_SAMPLE_GAP_MS);
        let worked = s.has_work && self.last_work;
        self.last_ms = s.now_ms;
        self.last_work = s.has_work;
        if !s.has_work {
            self.work_since_reading = false;
        }

        // what fails a point at any time
        if s.regulator_fault {
            return self.fail(Reason::RegulatorFault);
        }
        if s.domain_stops != self.domain_stops {
            return self.fail(Reason::HashDomain);
        }
        if s.chain_restarts != self.chain_restarts {
            return self.fail(Reason::Chain);
        }
        if s.chips != 0 && s.chips < self.chips {
            return self.fail(Reason::Chip);
        }
        if self.armed {
            if s.has_work {
                self.since_armed.add(s);
            }
            let l = self.limits;
            if self.temp_streak.take(s.temp_c > l.max_temp_c) {
                return self.fail(Reason::Temperature);
            }
            if self
                .vr_streak
                .take(s.vr_temp_c.is_some_and(|t| t > l.max_vr_temp_c))
            {
                return self.fail(Reason::VrTemperature);
            }
            if self
                .power_streak
                .take(s.power_w.is_some_and(|p| p > l.max_power_w))
            {
                return self.fail(Reason::Power);
            }
            let current = match (s.current_a, l.max_current_a) {
                (Some(a), Some(max)) => a > max,
                _ => false,
            };
            if self.current_streak.take(current) {
                return self.fail(Reason::Current);
            }
            let sagging = match (s.input_v, l.min_input_v) {
                (Some(v), Some(min)) => v > 0.0 && v < min,
                _ => false,
            };
            if self.input_streak.take(sagging) {
                return self.fail(Reason::InputVoltage);
            }
        }
        // a chip much slower than the others, reading after reading
        if self.chips > 1 && s.hashes_at_ms != self.last_chip_reading_ms {
            self.last_chip_reading_ms = s.hashes_at_ms;
            let low = s.fastest_chip_ghs >= CHIP_MIN_FASTEST_GHS
                && s.slowest_chip_ghs < s.fastest_chip_ghs * CHIP_LOW_FRACTION;
            self.slow_chip_readings = if low && self.phase != Phase::Applying {
                self.slow_chip_readings + 1
            } else {
                0
            };
            if self.slow_chip_readings >= CHIP_STOPPED_READINGS {
                return self.fail(Reason::Chip);
            }
        }

        match self.phase {
            Phase::Settling => {
                if worked {
                    self.settled_ms += dt;
                }
                if self.settled_ms >= self.settle_ms {
                    self.phase = Phase::Measuring;
                    self.hash_base = None;
                    self.nonce_base = Some((s.valid_nonces, s.invalid_nonces));
                }
                Verdict::Continue
            }
            Phase::Measuring => self.measure(s, dt, worked),
            _ => Verdict::Continue,
        }
    }

    fn measure(&mut self, s: &Sample, dt: u64, worked: bool) -> Verdict {
        if worked {
            self.measured_ms += dt;
        }
        if s.has_work {
            self.measured.add(s);
        }
        // hashes between two counter readings the chips had work all along
        match self.hash_base {
            Some((hashes, at)) if s.hashes_at_ms != at => {
                if self.work_since_reading && s.has_work && s.hashes >= hashes {
                    self.hashes += s.hashes - hashes;
                    self.hash_ms += s.hashes_at_ms.saturating_sub(at);
                }
                self.hash_base = Some((s.hashes, s.hashes_at_ms));
                self.work_since_reading = s.has_work;
            }
            Some(_) => {}
            None => {
                self.hash_base = Some((s.hashes, s.hashes_at_ms));
                self.work_since_reading = s.has_work;
            }
        }
        if let Some((valid, invalid)) = self.nonce_base {
            self.errors = s.invalid_nonces.saturating_sub(invalid);
            self.nonces = s.valid_nonces.saturating_sub(valid) + self.errors;
        }
        if self.errors >= ERRORS_MIN && self.errors as f64 >= self.nonces as f64 * ERRORS_FRACTION {
            return self.fail(Reason::Errors);
        }
        if self.measured_ms >= self.measure_ms {
            if self.hashes <= 0.0 {
                return self.fail(Reason::NoHashrate);
            }
            let cell = self.cell(CellState::Done, Reason::None);
            if cell.hashrate_ghs < self.expected_ghs * self.limits.min_hashrate_pct / 100.0 {
                return self.fail(Reason::LowHashrate);
            }
            return Verdict::Finished(cell);
        }
        Verdict::Continue
    }
}

// ---- JSON

/// The columns of a cell in the JSON, in order.
pub const CELL_FIELDS: [&str; 14] = [
    "state",
    "reason",
    "hashrate",
    "power",
    "efficiency",
    "tempAvg",
    "tempMax",
    "vrTempAvg",
    "vrTempMax",
    "coreVoltage",
    "nonces",
    "errors",
    "seconds",
    "fanMax",
];

/// Bytes the JSON of a test takes, at most: for a buffer sized once.
pub fn json_capacity(cells: usize) -> usize {
    2000 + cells * 112
}

/// Writes `fields` as members, each value with its decimals, `null` when not finite.
fn write_fields<W: Write>(j: &mut JsonWriter<W>, fields: &[(&str, f32, usize)]) {
    for &(key, value, decimals) in fields {
        j.key(key).fixed(value.into(), decimals);
    }
}

fn write_limits<W: Write>(j: &mut JsonWriter<W>, l: &Limits) {
    j.begin_object();
    write_fields(
        j,
        &[
            ("maxTemp", l.max_temp_c, 1),
            ("maxVrTemp", l.max_vr_temp_c, 1),
            ("maxPower", l.max_power_w, 1),
            ("maxCurrent", l.max_current_a.unwrap_or(f32::NAN), 1),
            ("minInputVoltage", l.min_input_v.unwrap_or(f32::NAN), 2),
            ("minHashrate", l.min_hashrate_pct, 1),
        ],
    );
    j.end_object();
}

fn write_cell<W: Write>(j: &mut JsonWriter<W>, c: &Cell, state: CellState) {
    j.begin_array().str(state.as_str());
    if c.reason == Reason::None {
        j.null();
    } else {
        j.str(c.reason.as_str());
    }
    for (value, decimals) in [
        (c.hashrate_ghs, 1),
        (c.power_w, 2),
        // a failed point's power is its highest, not an average
        (
            if matches!(c.state, CellState::Done | CellState::Running) {
                c.efficiency_j_th()
            } else {
                f32::NAN
            },
            2,
        ),
        (c.temp_avg_c, 1),
        (c.temp_max_c, 1),
        (c.vr_temp_avg_c, 1),
        (c.vr_temp_max_c, 1),
        (c.vcore_mv, 0),
    ] {
        j.fixed(value.into(), decimals);
    }
    for count in [c.nonces, c.errors, u32::from(c.measured_s)] {
        j.num(count);
    }
    j.fixed(c.fan_max_pct.into(), 0);
    j.end_array();
}

/// The state of the auto-tune as the API shows it: the last test (`run`, `None` when there was
/// none) with every cell, `progress` while a point runs or the settings come back at the end, what
/// the board allows, and the core voltage (mV) and frequency (MHz) of the settings.
pub fn write_json<W: Write>(
    j: &mut JsonWriter<W>,
    run: Option<&Run>,
    progress: Option<&Progress>,
    board: &Board,
    settings: (u16, f32),
) {
    let state = match run.map(|r| r.end) {
        None => "idle",
        Some(None) => "running",
        Some(Some(end)) => end.as_str(),
    };
    j.begin_object()
        .field_str("state", state)
        .field_bool(
            "running",
            run.is_some_and(Run::running) || progress.is_some(),
        )
        .key("settings")
        .begin_object()
        .field_num("coreVoltage", settings.0);
    write_fields(j, &[("frequency", settings.1, 0)]);
    j.end_object();
    if let Some(run) = run {
        let c = &run.config;
        for (key, axis) in [("voltages", &c.voltages), ("frequencies", &c.frequencies)] {
            j.key(key).begin_array();
            for v in axis {
                j.num(v);
            }
            j.end_array();
        }
        j.field_num("settle", c.settle_s)
            .field_num("measure", c.measure_s)
            .key("limits");
        write_limits(j, &c.limits);
        j.key("before")
            .begin_object()
            .field_num("coreVoltage", run.before_mv);
        write_fields(j, &[("frequency", run.before_mhz, 0)]);
        j.end_object().key("retest");
        match &run.retest {
            Some(r) => {
                j.begin_object()
                    .field_num("points", r.points)
                    .field_num("left", r.before.len())
                    .field_num("settle", r.settle_s)
                    .field_num("measure", r.measure_s)
                    .end_object();
            }
            None => {
                j.null();
            }
        }
        j.key("current");
        match progress {
            Some(p) => {
                j.begin_object()
                    .field_num("coreVoltage", p.voltage_mv)
                    .field_num("frequency", p.frequency_mhz)
                    .field_str("phase", p.phase.as_str())
                    .field_bool("waiting", p.waiting)
                    .field_num("elapsed", p.elapsed_s)
                    .field_num("duration", p.duration_s)
                    .end_object();
            }
            None => {
                j.null();
            }
        }
        let left = progress.map_or(0, |p| p.left_s(&run.running_config()));
        j.field_num("remaining", run.remaining_s(left)).key("best");
        match run.best() {
            Some((v, f)) => j.begin_array().num(v).num(f).end_array(),
            None => j.null(),
        };
        j.key("fields").begin_array();
        for name in CELL_FIELDS {
            j.str(name);
        }
        j.end_array().key("cells").begin_array();
        for (i, cell) in run.grid().iter().enumerate() {
            // points the test had left are not tested with those measured again
            let left_out = run.retest.is_some() && !run.to_test(i);
            let state = match cell.state {
                CellState::Pending if left_out => CellState::Skipped,
                state => state,
            };
            write_cell(j, cell, state);
        }
        // the core voltages whose higher frequencies, and the frequencies whose higher core
        // voltages, an extension leaves untested
        j.end_array().key("ended").begin_object();
        j.key("voltages").begin_array();
        for v in (0..c.voltages.len()).filter(|&v| run.voltage_ended(v)) {
            j.num(v);
        }
        j.end_array().key("frequencies").begin_array();
        for f in (0..c.frequencies.len()).filter(|&f| run.frequency_ended(f)) {
            j.num(f);
        }
        j.end_array().end_object();
    }
    j.key("defaults").begin_object();
    for (key, value) in [
        ("voltageMin", board.voltage.min),
        ("voltageMax", board.voltage.max),
        ("voltageStep", board.voltage.step),
        ("frequencyMin", board.frequency.min),
        ("frequencyMax", board.frequency.max),
        ("frequencyStep", board.frequency.step),
    ] {
        j.field_num(key, value);
    }
    write_fields(
        j,
        &[
            ("maxTemp", board.limits.max_temp_c, 0),
            ("maxVrTemp", board.limits.max_vr_temp_c, 0),
            ("maxPower", board.limits.max_power_w, 0),
            ("minHashrate", board.limits.min_hashrate_pct, 0),
        ],
    );
    j.field_num("settle", DEFAULT_SETTLE_S)
        .field_num("measure", DEFAULT_MEASURE_S)
        .end_object()
        .key("bounds")
        .begin_object();
    for (key, value) in [
        ("voltageMin", board.voltage_mv.0),
        ("voltageMax", board.voltage_mv.1),
        ("frequencyMin", board.frequency_mhz.0),
        ("frequencyMax", board.frequency_mhz.1),
    ] {
        j.field_num(key, value);
    }
    write_fields(
        j,
        &[
            ("maxTemp", board.max_temp_c, 0),
            ("maxVrTemp", board.max_vr_temp_c, 0),
            ("maxPower", board.max_power_w, 0),
            ("minHashrate", 100.0, 0),
        ],
    );
    j.field_bool("vrTemp", board.has_vr_temp);
    for (key, value) in [
        ("settleMin", SETTLE_RANGE_S.0),
        ("settleMax", SETTLE_RANGE_S.1),
        ("measureMin", MEASURE_RANGE_S.0),
        ("measureMax", MEASURE_RANGE_S.1),
        ("maxSteps", MAX_STEPS as u32),
    ] {
        j.field_num(key, value);
    }
    j.end_object().end_object();
}

// ---- storage

/// The first bytes of a stored test, and its format's version: 2 adds the fan to each cell, 3
/// the least hashrate to the limits, 4 keeps the state alone of a point not tested; a test stored
/// by version 1 is still read, its fan unknown, and one by version 1 or 2 without a least hashrate.
const MAGIC: [u8; 2] = *b"AT";
const VERSION: u8 = 4;
/// A stored measurement that is unknown.
const NONE_U16: u16 = u16::MAX;

fn put16(out: &mut AllocVec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put32(out: &mut AllocVec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// `v × scale` in a `u16`, [`NONE_U16`] when unknown or out of range.
fn scaled(v: f32, scale: f32) -> u16 {
    let x = v * scale;
    if x.is_nan() || !(0.0..(NONE_U16 as f32 - 0.5)).contains(&x) {
        NONE_U16
    } else {
        (x + 0.5) as u16
    }
}

fn unscaled(v: u16, scale: f32) -> f32 {
    if v == NONE_U16 {
        f32::NAN
    } else {
        f32::from(v) / scale
    }
}

fn scaled_opt(v: Option<f32>, scale: f32) -> u16 {
    v.map_or(NONE_U16, |v| scaled(v, scale))
}

fn unscaled_opt(v: u16, scale: f32) -> Option<f32> {
    (v != NONE_U16).then(|| f32::from(v) / scale)
}

/// Bytes a stored cell takes, and one not tested.
pub const STORED_CELL: usize = 30;
pub const STORED_UNTESTED: usize = 1;

/// Whether a cell in `state` has nothing else to store.
fn untested(state: CellState) -> bool {
    matches!(state, CellState::Pending | CellState::Skipped)
}

impl Run {
    /// The test in a compact binary form, to keep across restarts.
    pub fn encode(&self) -> AllocVec<u8> {
        let c = &self.config;
        let cells = self.grid();
        // while points are measured again, the test as it would stand if that stopped here
        let end = self.retest.as_ref().map_or(self.end, |r| Some(r.end));
        let had = |i: usize| {
            let before = &self.retest.as_ref()?.before;
            before.iter().find(|(j, _)| *j == i).map(|(_, cell)| cell)
        };
        let stored = cells.iter().enumerate();
        let bytes = stored.map(|(i, cell)| match had(i).unwrap_or(cell).state {
            state if untested(state) => STORED_UNTESTED,
            _ => STORED_CELL,
        });
        let mut out = AllocVec::with_capacity(28 + 4 * MAX_STEPS + bytes.sum::<usize>());
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(end.map_or(0, |e| e as u8));
        out.push(c.voltages.len() as u8);
        out.push(c.frequencies.len() as u8);
        for &v in c.voltages.iter().chain(c.frequencies.iter()) {
            put16(&mut out, v);
        }
        put16(&mut out, c.settle_s as u16);
        put16(&mut out, c.measure_s as u16);
        let l = &c.limits;
        put16(&mut out, scaled(l.max_temp_c, 10.0));
        put16(&mut out, scaled(l.max_vr_temp_c, 10.0));
        put16(&mut out, scaled(l.max_power_w, 10.0));
        put16(&mut out, scaled_opt(l.max_current_a, 10.0));
        put16(&mut out, scaled_opt(l.min_input_v, 100.0));
        put16(&mut out, scaled(l.min_hashrate_pct, 10.0));
        put16(&mut out, self.before_mv);
        put32(&mut out, self.before_mhz.to_bits());
        for (i, cell) in cells.iter().enumerate() {
            let cell = had(i).unwrap_or(cell);
            out.push(cell.state as u8);
            if untested(cell.state) {
                continue;
            }
            out.push(cell.reason as u8);
            put16(&mut out, cell.measured_s);
            let hashrate = cell.hashrate_ghs * 100.0;
            put32(
                &mut out,
                if hashrate.is_nan() || hashrate < 0.0 || hashrate >= u32::MAX as f32 {
                    u32::MAX
                } else {
                    (hashrate + 0.5) as u32
                },
            );
            put16(&mut out, scaled(cell.power_w, 100.0));
            put16(&mut out, scaled(cell.temp_avg_c, 10.0));
            put16(&mut out, scaled(cell.temp_max_c, 10.0));
            put16(&mut out, scaled(cell.vr_temp_avg_c, 10.0));
            put16(&mut out, scaled(cell.vr_temp_max_c, 10.0));
            put16(&mut out, scaled(cell.vcore_mv, 10.0));
            put32(&mut out, cell.nonces);
            put32(&mut out, cell.errors);
            put16(&mut out, scaled(cell.fan_max_pct, 10.0));
        }
        out
    }

    /// A test from [`Run::encode`]'s bytes; `None` when they are not one.
    pub fn decode(bytes: &[u8], make: MakeCells) -> Option<Self> {
        let mut r = Reader(bytes);
        if r.take(2)? != MAGIC {
            return None;
        }
        let version = r.u8()?;
        if !(1..=VERSION).contains(&version) {
            return None;
        }
        let end = match r.u8()? {
            0 => None,
            e => Some(End::from_u8(e)?),
        };
        let (nv, nf) = (usize::from(r.u8()?), usize::from(r.u8()?));
        if nv == 0 || nf == 0 || nv > MAX_STEPS || nf > MAX_STEPS {
            return None;
        }
        let mut voltages = Vec::new();
        for _ in 0..nv {
            voltages.push(r.u16()?).ok()?;
        }
        let mut frequencies = Vec::new();
        for _ in 0..nf {
            frequencies.push(r.u16()?).ok()?;
        }
        let settle_s = u32::from(r.u16()?);
        let measure_s = u32::from(r.u16()?);
        let limits = Limits {
            max_temp_c: unscaled(r.u16()?, 10.0),
            max_vr_temp_c: unscaled(r.u16()?, 10.0),
            max_power_w: unscaled(r.u16()?, 10.0),
            max_current_a: unscaled_opt(r.u16()?, 10.0),
            min_input_v: unscaled_opt(r.u16()?, 100.0),
            min_hashrate_pct: if version >= 3 {
                unscaled(r.u16()?, 10.0)
            } else {
                f32::NAN
            },
        };
        let before_mv = r.u16()?;
        let before_mhz = f32::from_bits(r.u32()?);
        let config = Config {
            voltages,
            frequencies,
            settle_s,
            measure_s,
            limits,
        };
        let mut run = Run::new(config, before_mv, before_mhz, make);
        run.end = end;
        for cell in run.cells.iter_mut() {
            let state = CellState::from_u8(r.u8()?)?;
            if version >= 4 && untested(state) {
                cell.state = state;
                continue;
            }
            let reason = Reason::from_u8(r.u8()?);
            let measured_s = r.u16()?;
            let hashrate = r.u32()?;
            *cell = Cell {
                state,
                reason,
                measured_s,
                hashrate_ghs: if hashrate == u32::MAX {
                    f32::NAN
                } else {
                    hashrate as f32 / 100.0
                },
                power_w: unscaled(r.u16()?, 100.0),
                temp_avg_c: unscaled(r.u16()?, 10.0),
                temp_max_c: unscaled(r.u16()?, 10.0),
                vr_temp_avg_c: unscaled(r.u16()?, 10.0),
                vr_temp_max_c: unscaled(r.u16()?, 10.0),
                vcore_mv: unscaled(r.u16()?, 10.0),
                nonces: r.u32()?,
                errors: r.u32()?,
                fan_max_pct: if version >= 2 {
                    unscaled(r.u16()?, 10.0)
                } else {
                    f32::NAN
                },
            };
        }
        r.0.is_empty().then_some(run)
    }
}

/// Reads little-endian values off the front of a slice.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
}

#[cfg(test)]
mod tests;
