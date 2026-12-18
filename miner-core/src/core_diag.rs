//! A diagnosis of the chips' cores while they mine on the pool. Each core counts its hits at
//! difficulty 1 (its `GOLD_TICKET_CNT`, the chip's checks failed included), read at the start and
//! at the end of a window, and during the window the chips return every nonce of difficulty 1
//! (their ticket mask at 1), counted by the core that found it: a core's hits less its nonces are
//! its errors, the hits its chip checked and dropped. Its hash clock is read at the end. Each core's
//! verdict compares it with the other cores of its chip. The API's `/api/system/cores`.

use alloc::{boxed::Box, vec::Vec};
use core::fmt::Write;

use crate::json::JsonWriter;

/// The window's length, by default and at most, in s.
pub const DEFAULT_DURATION_S: u32 = 60;
pub const DURATION_RANGE_S: (u32, u32) = (10, 3600);

/// A core is in error from this many errors, when they are also `ERROR_PERCENT` of its hits.
pub const ERROR_MIN: u32 = 5;
pub const ERROR_PERCENT: u32 = 10;
/// A core is slow below the hits its chip's median gives it (its share of a core of all its small
/// cores) by more than this many standard deviations of a Poisson count, and dead without a hit,
/// once the median is at least `MIN_MEDIAN_HITS`.
pub const SLOW_SIGMAS: u32 = 4;
pub const MIN_MEDIAN_HITS: u32 = 10;
/// A core's hash clock is off beyond this share of its chip's median, in %.
pub const CLOCK_PERCENT: f32 = 5.0;
/// The small cores of a chip's cores: `per_core` each, but the cores `short` lists, as (core,
/// its small cores), which have fewer. A core finds hits in proportion to its small cores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmallCores {
    pub per_core: usize,
    pub short: &'static [(usize, usize)],
}

impl SmallCores {
    /// Every core alike.
    pub const UNIFORM: Self = Self {
        per_core: 1,
        short: &[],
    };

    /// The small cores of core `core`.
    pub fn of(&self, core: usize) -> usize {
        self.short
            .iter()
            .find(|&&(c, _)| c == core)
            .map_or(self.per_core, |&(_, n)| n)
    }

    /// `hits` of a core of `small` small cores, scaled to a core of `per_core`.
    fn scaled_to_full(&self, hits: u32, small: usize) -> Option<u32> {
        if small == 0 {
            return None;
        }
        let full = u64::from(hits) * self.per_core as u64 / small as u64;
        Some(full.min(u64::from(u32::MAX)) as u32)
    }

    /// What core `core` is expected to find when a core of `per_core` small cores finds `hits`.
    fn expected(&self, core: usize, hits: u32) -> u32 {
        let per_core = self.per_core.max(1) as u64;
        (u64::from(hits) * self.of(core) as u64 / per_core) as u32
    }
}

/// The supply sense channels read per chip at the end: on the BM1370 the supply tiers of its four
/// hash domains, in series.
pub const TIERS: usize = 4;

/// The window's length from a start request's JSON (`{"duration": <s>}`, every member optional).
pub fn parse_start(body: &str) -> Result<u32, &'static str> {
    let mut duration = DEFAULT_DURATION_S;
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Ok(duration);
    }
    for member in crate::json_read::members(trimmed) {
        let (key, value) = member.map_err(|_| "Invalid JSON")?;
        if !crate::json_read::key_is(key, "duration") {
            continue;
        }
        let seconds = crate::json_read::number(value).ok_or("duration must be a number")?;
        let (min, max) = DURATION_RANGE_S;
        if !(f64::from(min)..=f64::from(max)).contains(&seconds) {
            return Err("duration must be from 10 to 3600 s");
        }
        duration = seconds as u32;
    }
    Ok(duration)
}

/// One core's readings.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CoreReading {
    /// Its hit count at the start and at the end of the window; `None` when it did not answer.
    pub start: Option<u16>,
    pub end: Option<u16>,
    /// The nonces it returned in the window, and those of them that failed difficulty 1 here.
    pub returned: u32,
    pub invalid: u32,
    /// Its hash clock at the end, in MHz.
    pub clock_mhz: Option<f32>,
}

impl CoreReading {
    /// Its hits in the window: the growth of its count, which wraps at 2^16.
    pub fn hits(&self) -> Option<u32> {
        Some(u32::from(self.end?.wrapping_sub(self.start?)))
    }

    /// Its hits that it did not return.
    pub fn errors(&self) -> Option<u32> {
        Some(self.hits()?.saturating_sub(self.returned))
    }
}

/// What a core's readings say, the most serious first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// It did not answer the reads of its hit count.
    NoAnswer,
    /// No hit in the window.
    Dead,
    /// Many of its hits failed its chip's check.
    Errors,
    /// Far fewer hits than its chip's other cores.
    Slow,
    /// Its hash clock is off.
    Clock,
    Ok,
}

impl Verdict {
    pub const ALL: [Verdict; 6] = [
        Verdict::Ok,
        Verdict::Errors,
        Verdict::Slow,
        Verdict::Dead,
        Verdict::Clock,
        Verdict::NoAnswer,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::NoAnswer => "noAnswer",
            Verdict::Dead => "dead",
            Verdict::Errors => "errors",
            Verdict::Slow => "slow",
            Verdict::Clock => "clock",
            Verdict::Ok => "ok",
        }
    }
}

/// A chip's own counters: its hits at difficulty 1 (`0x8C`) and the hits it dropped (`0x4C`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChipCounters {
    pub hits: Option<u32>,
    pub errors: Option<u32>,
}

/// How the window ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Completed = 1,
    /// Stopped by the user: shorter than asked.
    Stopped = 2,
    /// Ended early by a change of the frequency.
    FrequencyChanged = 3,
}

impl End {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(End::Completed),
            2 => Some(End::Stopped),
            3 => Some(End::FrequencyChanged),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            End::Completed => "completed",
            End::Stopped => "stopped",
            End::FrequencyChanged => "frequencyChanged",
        }
    }
}

/// A chip's figures the verdicts of its cores rest on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChipStats {
    /// The median of its cores' hits, each scaled to a core of all its small cores, and of their
    /// hash clocks, of those that have one.
    pub median_hits: Option<u32>,
    pub median_clock_mhz: Option<f32>,
}

/// A diagnosis: its settings, and the readings of every core of every chip.
pub struct Diagnosis {
    /// The window asked for, in s, how long it lasted, in ms, and the chips' frequency.
    pub asked_s: u32,
    pub duration_ms: u64,
    pub frequency_mhz: f32,
    /// `None` until the window ends.
    pub end: Option<End>,
    /// When it ended, in Unix time, when known.
    pub at_unix: Option<u32>,
    /// Read back from its stored form, which keeps no raw count.
    pub restored: bool,
    /// Nonces returned whose chip or core is not known, and bytes the chain dropped in the window
    /// (a bad preamble or CRC): either makes the errors of some core look higher.
    pub unattributed: u32,
    pub dropped_bytes: u32,
    /// Receive errors in the diagnosis (answers or nonces lost; the cores' answers read again one
    /// at a time).
    pub rx_errors: u32,
    /// Cores on a slower clock than their chip's during the window (`core_tune`).
    pub slowed_cores: u32,
    /// Whether each core's own hit count was read: without it a core's hits are its valid
    /// nonces, and its errors are not known.
    pub core_counts: bool,
    chips: usize,
    cores: usize,
    domains: usize,
    small_cores: SmallCores,
    /// `chips × cores` readings, chip by chip.
    readings: Box<[CoreReading]>,
    counters: Vec<(ChipCounters, ChipCounters)>,
    /// Each chip's supply sense channels at the end, in mV.
    tiers: Vec<[Option<f32>; TIERS]>,
}

impl Diagnosis {
    /// A diagnosis of `chips` chips of `cores` cores in `domains` hash domains (each `cores /
    /// domains` cores in order), at most the chips `readings` holds (`chips × cores` cleared
    /// readings).
    pub fn new(
        readings: Box<[CoreReading]>,
        chips: usize,
        cores: usize,
        domains: usize,
        asked_s: u32,
        frequency_mhz: f32,
    ) -> Self {
        let chips = readings
            .len()
            .checked_div(cores)
            .map_or(0, |fit| chips.min(fit));
        Self {
            asked_s,
            duration_ms: 0,
            frequency_mhz,
            end: None,
            at_unix: None,
            restored: false,
            unattributed: 0,
            dropped_bytes: 0,
            rx_errors: 0,
            slowed_cores: 0,
            core_counts: true,
            chips,
            cores,
            domains: domains.clamp(1, cores.max(1)),
            small_cores: SmallCores::UNIFORM,
            readings,
            counters: alloc::vec![Default::default(); chips],
            tiers: alloc::vec![[None; TIERS]; chips],
        }
    }

    pub fn chips(&self) -> usize {
        self.chips
    }

    pub fn cores(&self) -> usize {
        self.cores
    }

    pub fn domains(&self) -> usize {
        self.domains
    }

    /// The chips' small cores, every core alike until set: the verdicts expect a core with fewer
    /// small cores to find fewer hits.
    pub fn set_small_cores(&mut self, small_cores: SmallCores) {
        self.small_cores = small_cores;
    }

    pub fn small_cores(&self) -> SmallCores {
        self.small_cores
    }

    /// The hash domain of core `core`.
    pub fn domain_of(&self, core: usize) -> usize {
        core * self.domains / self.cores.max(1)
    }

    fn chip_readings(&self, chip: usize) -> &[CoreReading] {
        &self.readings[chip * self.cores..(chip + 1) * self.cores]
    }

    fn chip_readings_mut(&mut self, chip: usize) -> &mut [CoreReading] {
        &mut self.readings[chip * self.cores..(chip + 1) * self.cores]
    }

    pub fn core(&self, chip: usize, core: usize) -> &CoreReading {
        &self.chip_readings(chip)[core]
    }

    /// The hits of `chip`'s core `core` in the window: the growth of its own count, or, without
    /// the cores' counts, the nonces it returned less those that failed difficulty 1.
    pub fn hits(&self, chip: usize, core: usize) -> Option<u32> {
        let r = self.core(chip, core);
        if self.core_counts {
            r.hits()
        } else {
            Some(r.returned.saturating_sub(r.invalid))
        }
    }

    /// The hits of `chip`'s core `core` that it did not return; not known without the cores'
    /// counts.
    pub fn errors(&self, chip: usize, core: usize) -> Option<u32> {
        if self.core_counts {
            self.core(chip, core).errors()
        } else {
            None
        }
    }

    /// The hit counts of `chip`'s cores read at the start (or the end) of the window, by core.
    pub fn set_counts(&mut self, chip: usize, end: bool, counts: &[Option<u16>]) {
        if chip >= self.chips {
            return;
        }
        for (reading, count) in self.chip_readings_mut(chip).iter_mut().zip(counts) {
            if end {
                reading.end = *count;
            } else {
                reading.start = *count;
            }
        }
    }

    /// The hash clocks of `chip`'s cores, by core, in MHz.
    pub fn set_clocks(&mut self, chip: usize, clocks: &[Option<f32>]) {
        if chip >= self.chips {
            return;
        }
        for (reading, clock) in self.chip_readings_mut(chip).iter_mut().zip(clocks) {
            reading.clock_mhz = *clock;
        }
    }

    /// `chip`'s own counters at the start (or the end) of the window.
    pub fn set_counters(&mut self, chip: usize, end: bool, counters: ChipCounters) {
        if let Some(c) = self.counters.get_mut(chip) {
            if end {
                c.1 = counters;
            } else {
                c.0 = counters;
            }
        }
    }

    /// `chip`'s supply sense channel `channel` read at the end, in mV.
    pub fn set_tier(&mut self, chip: usize, channel: usize, mv: Option<f32>) {
        if let Some(tier) = self.tiers.get_mut(chip).and_then(|t| t.get_mut(channel)) {
            *tier = mv;
        }
    }

    /// `chip`'s supply sense channels read at the end, in mV.
    pub fn tiers(&self, chip: usize) -> [Option<f32>; TIERS] {
        self.tiers.get(chip).copied().unwrap_or([None; TIERS])
    }

    /// The growth of `chip`'s own counters over the window.
    pub fn counter_growth(&self, chip: usize) -> ChipCounters {
        let Some((start, end)) = self.counters.get(chip) else {
            return ChipCounters::default();
        };
        let grew = |a: Option<u32>, b: Option<u32>| Some(b?.wrapping_sub(a?));
        ChipCounters {
            hits: grew(start.hits, end.hits),
            errors: grew(start.errors, end.errors),
        }
    }

    /// Counts a nonce returned in the window: its chip and core when known, and whether it meets
    /// difficulty 1 (`None` when its job is no longer known).
    pub fn record(&mut self, chip: Option<usize>, core: Option<usize>, valid: Option<bool>) {
        let (Some(chip), Some(core)) = (chip, core) else {
            self.unattributed += 1;
            return;
        };
        if chip >= self.chips || core >= self.cores {
            self.unattributed += 1;
            return;
        }
        let reading = &mut self.chip_readings_mut(chip)[core];
        reading.returned += 1;
        if valid == Some(false) {
            reading.invalid += 1;
        }
    }

    /// The nonces counted so far.
    pub fn nonces(&self) -> u32 {
        let counted: u32 = self.readings[..self.chips * self.cores]
            .iter()
            .map(|r| r.returned)
            .sum();
        counted + self.unattributed
    }

    pub fn stats(&self, chip: usize) -> ChipStats {
        let mut hits: Vec<u32> = (0..self.cores)
            .filter_map(|core| {
                let small = self.small_cores.of(core);
                self.small_cores
                    .scaled_to_full(self.hits(chip, core)?, small)
            })
            .collect();
        let mut clocks: Vec<f32> = self
            .chip_readings(chip)
            .iter()
            .filter_map(|r| r.clock_mhz)
            .collect();
        hits.sort_unstable();
        clocks.sort_unstable_by(f32::total_cmp);
        ChipStats {
            median_hits: median(&hits, |a, b| (a + b) / 2),
            median_clock_mhz: median(&clocks, |a, b| (a + b) / 2.0),
        }
    }

    /// What `chip`'s core `core` readings say, against its chip's `stats`.
    pub fn verdict(&self, chip: usize, core: usize, stats: &ChipStats) -> Verdict {
        let r = self.core(chip, core);
        let Some(hits) = self.hits(chip, core) else {
            return Verdict::NoAnswer;
        };
        let median = stats.median_hits.unwrap_or(0);
        let judged = median >= MIN_MEDIAN_HITS;
        if judged && hits == 0 {
            return Verdict::Dead;
        }
        if let Some(errors) = self.errors(chip, core) {
            if errors >= ERROR_MIN && errors * 100 >= ERROR_PERCENT * hits {
                return Verdict::Errors;
            }
        }
        let expected = self.small_cores.expected(core, median);
        if judged && hits + SLOW_SIGMAS * expected.isqrt() < expected {
            return Verdict::Slow;
        }
        if let (Some(clock), Some(median_clock)) = (r.clock_mhz, stats.median_clock_mhz) {
            let off = if clock > median_clock {
                clock - median_clock
            } else {
                median_clock - clock
            };
            if median_clock > 0.0 && off * 100.0 > CLOCK_PERCENT * median_clock {
                return Verdict::Clock;
            }
        }
        Verdict::Ok
    }

    /// Bytes `write_json` needs at most, about.
    pub fn json_capacity(&self) -> usize {
        1024 + self.small_cores.short.len() * 16 + self.chips * (512 + self.cores * 56)
    }

    /// The diagnosis as it is stored: its settings, each chip's counter growth and supply tiers,
    /// and each core's hits, nonces, invalid nonces and hash clock (`STORED_CORE` bytes a core),
    /// without the raw counts.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            STORED_HEADER + self.chips * (STORED_CHIP + self.cores * STORED_CORE),
        );
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(self.end.map_or(0, |e| e as u8));
        put16(&mut out, self.asked_s.min(u32::from(u16::MAX)) as u16);
        put32(&mut out, self.duration_ms.min(u64::from(u32::MAX)) as u32);
        put32(&mut out, self.frequency_mhz.to_bits());
        put32(&mut out, self.at_unix.unwrap_or(0));
        put32(&mut out, self.unattributed);
        put32(&mut out, self.dropped_bytes);
        put32(&mut out, self.rx_errors);
        out.push(self.chips as u8);
        put16(&mut out, self.cores as u16);
        out.push(self.domains as u8);
        put16(&mut out, self.slowed_cores.min(u32::from(u16::MAX)) as u16);
        out.push(if self.core_counts { 0 } else { NO_CORE_COUNTS });
        for chip in 0..self.chips {
            let growth = self.counter_growth(chip);
            put32(&mut out, growth.hits.unwrap_or(NONE32));
            put32(&mut out, growth.errors.unwrap_or(NONE32));
            for tier in self.tiers(chip) {
                put16(&mut out, tenths(tier));
            }
        }
        for (i, r) in self.readings[..self.chips * self.cores].iter().enumerate() {
            put16(
                &mut out,
                self.hits(i / self.cores, i % self.cores)
                    .map_or(NONE16, |h| h.min(u32::from(NONE16 - 1)) as u16),
            );
            put16(&mut out, r.returned.min(u32::from(u16::MAX)) as u16);
            out.push(r.invalid.min(u32::from(u8::MAX)) as u8);
            put16(&mut out, tenths(r.clock_mhz));
        }
        out
    }

    /// A diagnosis from its stored form, its readings in the buffer `readings` makes for a count;
    /// `None` when `bytes` are not one.
    pub fn decode(
        bytes: &[u8],
        readings: impl FnOnce(usize) -> Box<[CoreReading]>,
    ) -> Option<Self> {
        let mut r = Reader(bytes);
        if r.take(2)? != MAGIC {
            return None;
        }
        // version 1 kept no supply tiers, versions 1 and 2 no slowed cores, versions 1 to 3 no
        // flags
        let (stored_chip, has_slowed, has_flags) = match r.u8()? {
            1 => (STORED_CHIP_V1, false, false),
            2 => (STORED_CHIP, false, false),
            3 => (STORED_CHIP, true, false),
            VERSION => (STORED_CHIP, true, true),
            _ => return None,
        };
        let end = End::from_u8(r.u8()?)?;
        let asked_s = u32::from(r.u16()?);
        let duration_ms = u64::from(r.u32()?);
        let frequency_mhz = f32::from_bits(r.u32()?);
        let at_unix = Some(r.u32()?).filter(|&t| t != 0);
        let unattributed = r.u32()?;
        let dropped_bytes = r.u32()?;
        let rx_errors = r.u32()?;
        let chips = usize::from(r.u8()?);
        let cores = usize::from(r.u16()?);
        let domains = usize::from(r.u8()?);
        let slowed_cores = if has_slowed { u32::from(r.u16()?) } else { 0 };
        let flags = if has_flags { r.u8()? } else { 0 };
        if chips == 0 || cores == 0 || cores > 1024 || domains == 0 || domains > cores {
            return None;
        }
        if r.0.len() != chips * (stored_chip + cores * STORED_CORE) {
            return None;
        }
        let buffer = readings(chips * cores);
        if buffer.len() < chips * cores {
            return None;
        }
        let mut d = Diagnosis::new(buffer, chips, cores, domains, asked_s, frequency_mhz);
        let from = |v: Option<u32>| v.map(|_| 0);
        for chip in 0..chips {
            let hits = Some(r.u32()?).filter(|&v| v != NONE32);
            let errors = Some(r.u32()?).filter(|&v| v != NONE32);
            d.set_counters(
                chip,
                false,
                ChipCounters {
                    hits: from(hits),
                    errors: from(errors),
                },
            );
            d.set_counters(chip, true, ChipCounters { hits, errors });
            if stored_chip == STORED_CHIP {
                for channel in 0..TIERS {
                    let tier = Some(r.u16()?).filter(|&v| v != NONE16);
                    d.set_tier(chip, channel, tier.map(|v| f32::from(v) / 10.0));
                }
            }
        }
        for reading in d.readings[..chips * cores].iter_mut() {
            let hits = Some(r.u16()?).filter(|&h| h != NONE16);
            *reading = CoreReading {
                start: hits.map(|_| 0),
                end: hits,
                returned: u32::from(r.u16()?),
                invalid: u32::from(r.u8()?),
                clock_mhz: Some(r.u16()?)
                    .filter(|&c| c != NONE16)
                    .map(|c| f32::from(c) / 10.0),
            };
        }
        d.duration_ms = duration_ms;
        d.end = Some(end);
        d.at_unix = at_unix;
        d.slowed_cores = slowed_cores;
        d.core_counts = flags & NO_CORE_COUNTS == 0;
        d.restored = true;
        d.unattributed = unattributed;
        d.dropped_bytes = dropped_bytes;
        d.rx_errors = rx_errors;
        Some(d)
    }
}

/// The stored form: its first bytes, its version, and the bytes of its header, of a chip and of
/// a core.
const MAGIC: [u8; 2] = *b"CD";
const VERSION: u8 = 4;
const STORED_HEADER: usize = 37;
/// The header's flag of a diagnosis made without the cores' counts.
const NO_CORE_COUNTS: u8 = 1;
/// The header of versions 1 and 2, without the slowed cores.
#[cfg(test)]
const STORED_HEADER_V2: usize = 34;
const STORED_CHIP: usize = 8 + 2 * TIERS;
const STORED_CHIP_V1: usize = 8;
pub const STORED_CORE: usize = 7;
const NONE16: u16 = u16::MAX;
const NONE32: u32 = u32::MAX;

/// A value in tenths, as stored, `NONE16` without one or beyond.
fn tenths(value: Option<f32>) -> u16 {
    match value.map(|v| v * 10.0 + 0.5) {
        Some(v) if v >= 0.0 && v < f32::from(NONE16) => v as u16,
        _ => NONE16,
    }
}

fn put16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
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

/// The middle value of sorted `values`, the mean of the two middle ones for an even count.
fn median<T: Copy>(values: &[T], mean: impl Fn(T, T) -> T) -> Option<T> {
    let n = values.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(values[n / 2]),
        _ => Some(mean(values[n / 2 - 1], values[n / 2])),
    }
}

/// Where a running diagnosis stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Asked for, waiting for a frequency ramp to end.
    Waiting,
    /// Reading the cores' counts at the start.
    Starting,
    /// The window: counting the nonces.
    Counting,
    /// Reading the cores at the end.
    Reading,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Waiting => "waiting",
            Phase::Starting => "starting",
            Phase::Counting => "counting",
            Phase::Reading => "reading",
        }
    }
}

/// A running diagnosis's progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub elapsed_s: u32,
    pub duration_s: u32,
    pub nonces: u32,
}

/// What `/api/system/cores` shows.
pub struct View<'a> {
    /// Whether the chips have core reads.
    pub supported: bool,
    /// `idle`, `running`, or how the last one ended (`End::as_str`, `interrupted`, `failed`).
    pub state: &'a str,
    /// Why it was interrupted or failed.
    pub reason: Option<&'a str>,
    pub progress: Option<Progress>,
    pub result: Option<&'a Diagnosis>,
}

/// The fields of a core's array in the JSON.
pub const FIELDS: [&str; 8] = [
    "hits", "nonces", "errors", "invalid", "clock", "verdict", "start", "end",
];

/// Writes `view` as the API's JSON document.
pub fn write_json<W: Write>(j: &mut JsonWriter<W>, view: &View) {
    write_json_with(j, view, |_| {});
}

/// Writes `view` as the API's JSON document, `more` writing its last members.
pub fn write_json_with<W: Write>(
    j: &mut JsonWriter<W>,
    view: &View,
    more: impl FnOnce(&mut JsonWriter<W>),
) {
    j.begin_object()
        .field_bool("supported", view.supported)
        .field_str("state", view.state)
        .field_bool("running", view.progress.is_some())
        .key("reason");
    match view.reason {
        Some(reason) => j.str(reason),
        None => j.null(),
    };
    j.key("defaults")
        .begin_object()
        .field_num("duration", DEFAULT_DURATION_S)
        .end_object()
        .key("bounds")
        .begin_object()
        .key("duration")
        .begin_array()
        .num(DURATION_RANGE_S.0)
        .num(DURATION_RANGE_S.1)
        .end_array()
        .end_object()
        .key("progress");
    match view.progress {
        Some(p) => {
            j.begin_object()
                .field_str("phase", p.phase.as_str())
                .field_num("elapsed", p.elapsed_s)
                .field_num("duration", p.duration_s)
                .field_num("nonces", p.nonces)
                .end_object();
        }
        None => {
            j.null();
        }
    }
    j.key("result");
    match view.result {
        Some(d) => write_result(j, d),
        None => {
            j.null();
        }
    }
    more(j);
    j.end_object();
}

fn opt_num<W: Write>(j: &mut JsonWriter<W>, value: Option<u32>) {
    match value {
        Some(v) => j.num(v),
        None => j.null(),
    };
}

fn write_result<W: Write>(j: &mut JsonWriter<W>, d: &Diagnosis) {
    j.begin_object()
        .field_num("asked", d.asked_s)
        .key("duration")
        .fixed(d.duration_ms as f64 / 1000.0, 1)
        .key("frequency")
        .fixed(f64::from(d.frequency_mhz), 2)
        .key("end");
    match d.end {
        Some(end) => j.str(end.as_str()),
        None => j.null(),
    };
    j.key("at");
    match d.at_unix {
        Some(t) => j.num(t),
        None => j.null(),
    };
    j.field_bool("restored", d.restored)
        .field_bool("coreCounts", d.core_counts)
        .field_num("nonces", d.nonces())
        .field_num("unattributed", d.unattributed)
        .field_num("droppedBytes", d.dropped_bytes)
        .field_num("rxErrors", d.rx_errors)
        .field_num("slowedCores", d.slowed_cores)
        .field_num("smallCores", d.small_cores.per_core)
        .key("shortCores")
        .begin_array();
    for &(core, small) in d.small_cores.short {
        j.begin_array().num(core).num(small).end_array();
    }
    j.end_array().key("fields").begin_array();
    for field in FIELDS {
        j.str(field);
    }
    j.end_array().key("chips").begin_array();
    for chip in 0..d.chips {
        let stats = d.stats(chip);
        let growth = d.counter_growth(chip);
        j.begin_object()
            .field_num("cores", d.cores)
            .field_num("domains", d.domains)
            .key("medianHits");
        opt_num(j, stats.median_hits);
        j.key("medianClock");
        match stats.median_clock_mhz {
            Some(c) => j.fixed(f64::from(c), 1),
            None => j.null(),
        };
        j.key("counters").begin_object().key("hits");
        opt_num(j, growth.hits);
        j.key("errors");
        opt_num(j, growth.errors);
        j.end_object().key("tiers");
        let tiers = d.tiers(chip);
        if tiers.iter().all(Option::is_none) {
            j.null();
        } else {
            j.begin_array();
            for tier in tiers {
                match tier {
                    Some(mv) => j.fixed(f64::from(mv), 1),
                    None => j.null(),
                };
            }
            j.end_array();
        }
        let mut counts = [0u32; Verdict::ALL.len()];
        let mut verdicts = Vec::with_capacity(d.cores);
        for core in 0..d.cores {
            let v = d.verdict(chip, core, &stats);
            if let Some(i) = Verdict::ALL.iter().position(|&a| a == v) {
                counts[i] += 1;
            }
            verdicts.push(v);
        }
        j.key("verdicts").begin_object();
        for (v, n) in Verdict::ALL.iter().zip(counts) {
            j.field_num(v.as_str(), n);
        }
        j.end_object().key("core").begin_array();
        for (core, verdict) in verdicts.iter().enumerate() {
            let r = d.core(chip, core);
            j.begin_array();
            opt_num(j, d.hits(chip, core));
            j.num(r.returned);
            opt_num(j, d.errors(chip, core));
            j.num(r.invalid);
            match r.clock_mhz {
                Some(c) => j.fixed(f64::from(c), 1),
                None => j.null(),
            };
            j.str(verdict.as_str());
            // the stored form keeps no raw count
            let raw = |count: Option<u16>| count.filter(|_| !d.restored).map(u32::from);
            opt_num(j, raw(r.start));
            opt_num(j, raw(r.end));
            j.end_array();
        }
        j.end_array().end_object();
    }
    j.end_array().end_object();
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;

    const CORES: usize = 128;

    /// One chip of 128 cores, each with 120 hits all returned at 550 MHz, but: core 3 silent,
    /// core 10 dead, cores 46 and 47 in error, core 70 slow, core 99 at twice the clock.
    fn diagnosis() -> Diagnosis {
        let readings = alloc::vec![CoreReading::default(); CORES].into_boxed_slice();
        let mut d = Diagnosis::new(readings, 1, CORES, 4, 60, 550.0);
        let mut start = [Some(0xFFF0u16); CORES];
        let mut end = [Some(0xFFF0u16.wrapping_add(120)); CORES];
        start[3] = None;
        end[10] = start[10];
        end[70] = Some(0xFFF0u16.wrapping_add(60));
        d.set_counts(0, false, &start);
        d.set_counts(0, true, &end);
        let mut clocks = [Some(550.0f32); CORES];
        clocks[99] = Some(1100.0);
        d.set_clocks(0, &clocks);
        for core in 0..CORES {
            let returned = match core {
                10 => 0,
                46 | 47 => 60,
                70 => 60,
                _ => 120,
            };
            for _ in 0..returned {
                d.record(Some(0), Some(core), Some(true));
            }
        }
        d.record(Some(0), Some(5), Some(false));
        d.record(None, Some(5), Some(true));
        d.record(Some(1), Some(5), Some(true));
        d.set_counters(
            0,
            false,
            ChipCounters {
                hits: Some(u32::MAX - 9),
                errors: Some(7),
            },
        );
        d.set_counters(
            0,
            true,
            ChipCounters {
                hits: Some(15_000),
                errors: Some(127),
            },
        );
        d.duration_ms = 60_012;
        d.end = Some(End::Completed);
        d
    }

    #[test]
    fn hits_wrap_and_errors_are_the_hits_not_returned() {
        let r = CoreReading {
            start: Some(0xFFFE),
            end: Some(3),
            returned: 2,
            ..Default::default()
        };
        assert_eq!(r.hits(), Some(5));
        assert_eq!(r.errors(), Some(3));
        let more_returned = CoreReading { returned: 9, ..r };
        assert_eq!(more_returned.errors(), Some(0));
        assert_eq!(CoreReading::default().hits(), None);
    }

    #[test]
    fn verdicts_against_the_chip() {
        let d = diagnosis();
        let stats = d.stats(0);
        assert_eq!(stats.median_hits, Some(120));
        assert_eq!(stats.median_clock_mhz, Some(550.0));
        let v = |core| d.verdict(0, core, &stats);
        assert_eq!(v(0), Verdict::Ok);
        assert_eq!(v(3), Verdict::NoAnswer);
        assert_eq!(v(10), Verdict::Dead);
        assert_eq!(v(46), Verdict::Errors);
        assert_eq!(v(47), Verdict::Errors);
        assert_eq!(v(70), Verdict::Slow);
        assert_eq!(v(99), Verdict::Clock);
        // one invalid nonce among 121 returned is no error
        assert_eq!(d.core(0, 5).returned, 121);
        assert_eq!(d.core(0, 5).invalid, 1);
        assert_eq!(v(5), Verdict::Ok);
    }

    /// 128 cores of 16 small cores but cores 15 and 127, which have 12: 1,200 hits for a full core.
    const SHORT: SmallCores = SmallCores {
        per_core: 16,
        short: &[(15, 12), (127, 12)],
    };

    #[test]
    fn a_core_with_fewer_small_cores_is_expected_to_find_fewer_hits() {
        let readings = alloc::vec![CoreReading::default(); CORES].into_boxed_slice();
        let mut d = Diagnosis::new(readings, 1, CORES, 4, 600, 550.0);
        d.set_small_cores(SHORT);
        assert_eq!((SHORT.of(15), SHORT.of(16), SHORT.of(127)), (12, 16, 12));
        let mut end = [Some(1200u16); CORES];
        // cores 15 and 127 find their 3/4; core 20 has every small core, and as few hits
        end[15] = Some(900);
        end[127] = Some(890);
        end[20] = Some(900);
        d.set_counts(0, false, &[Some(0); CORES]);
        d.set_counts(0, true, &end);
        // every hit returned
        for (core, hits) in end.iter().enumerate() {
            d.readings[core].returned = u32::from(hits.unwrap());
        }
        let stats = d.stats(0);
        assert_eq!(stats.median_hits, Some(1200));
        assert_eq!(d.verdict(0, 15, &stats), Verdict::Ok);
        assert_eq!(d.verdict(0, 127, &stats), Verdict::Ok);
        assert_eq!(d.verdict(0, 20, &stats), Verdict::Slow);
        // without the short cores known, they read slow too
        d.set_small_cores(SmallCores::UNIFORM);
        let stats = d.stats(0);
        assert_eq!(d.verdict(0, 15, &stats), Verdict::Slow);
        assert_eq!(d.verdict(0, 127, &stats), Verdict::Slow);
        // and slow below their own share
        d.set_small_cores(SHORT);
        let mut end = [Some(1200u16); CORES];
        end[15] = Some(700);
        d.set_counts(0, true, &end);
        d.readings[15].returned = 700;
        let stats = d.stats(0);
        assert_eq!(d.verdict(0, 15, &stats), Verdict::Slow);
    }

    #[test]
    fn the_short_cores_in_the_json() {
        let mut d = diagnosis();
        d.set_small_cores(SHORT);
        let mut out = String::with_capacity(d.json_capacity());
        let mut j = JsonWriter::new(&mut out);
        write_json(
            &mut j,
            &View {
                supported: true,
                state: "completed",
                reason: None,
                progress: None,
                result: Some(&d),
            },
        );
        j.finish().unwrap();
        assert!(out.len() <= d.json_capacity(), "{} bytes", out.len());
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["result"]["smallCores"], 16);
        assert_eq!(
            v["result"]["shortCores"],
            serde_json::json!([[15, 12], [127, 12]])
        );
    }

    #[test]
    fn a_few_errors_or_a_short_window_judge_nothing() {
        let readings = alloc::vec![CoreReading::default(); 4].into_boxed_slice();
        let mut d = Diagnosis::new(readings, 1, 4, 4, 10, 525.0);
        d.set_counts(0, false, &[Some(0); 4]);
        // 4 errors of 8 hits: under `ERROR_MIN`; the median (6) too low to call a core dead
        d.set_counts(0, true, &[Some(8), Some(0), Some(6), Some(6)]);
        for _ in 0..4 {
            d.record(Some(0), Some(0), Some(true));
        }
        let stats = d.stats(0);
        assert_eq!(stats.median_hits, Some(6));
        assert_eq!(d.verdict(0, 0, &stats), Verdict::Ok);
        assert_eq!(d.verdict(0, 1, &stats), Verdict::Ok);
    }

    #[test]
    fn domains_are_quarters_in_order() {
        let d = diagnosis();
        assert_eq!(d.domain_of(0), 0);
        assert_eq!(d.domain_of(31), 0);
        assert_eq!(d.domain_of(32), 1);
        assert_eq!(d.domain_of(127), 3);
    }

    #[test]
    fn nonces_and_counters() {
        let d = diagnosis();
        // 120 on 124 cores (the silent one too), 60 on three, none on the dead one, the invalid
        // one, and two of no chip
        assert_eq!(d.nonces(), 124 * 120 + 3 * 60 + 1 + 2);
        assert_eq!(d.unattributed, 2);
        let growth = d.counter_growth(0);
        assert_eq!(growth.hits, Some(15_010));
        assert_eq!(growth.errors, Some(120));
    }

    #[test]
    fn readings_beyond_the_buffer_are_left_out() {
        let readings = alloc::vec![CoreReading::default(); 200].into_boxed_slice();
        let d = Diagnosis::new(readings, 6, CORES, 4, 60, 525.0);
        assert_eq!(d.chips(), 1);
    }

    #[test]
    fn json_document() {
        let d = diagnosis();
        let mut out = String::with_capacity(d.json_capacity());
        let mut j = JsonWriter::new(&mut out);
        write_json(
            &mut j,
            &View {
                supported: true,
                state: "completed",
                reason: None,
                progress: None,
                result: Some(&d),
            },
        );
        j.finish().unwrap();
        assert!(out.len() <= d.json_capacity(), "{} bytes", out.len());
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["state"], "completed");
        assert_eq!(v["running"], false);
        assert_eq!(v["defaults"]["duration"], 60);
        assert_eq!(v["bounds"]["duration"][1], 3600);
        let r = &v["result"];
        assert_eq!(r["duration"], 60.0);
        assert_eq!(r["end"], "completed");
        assert_eq!(r["rxErrors"], 0);
        assert_eq!(r["fields"][5], "verdict");
        assert_eq!(r["smallCores"], 1);
        assert_eq!(r["shortCores"], serde_json::json!([]));
        let chip = &r["chips"][0];
        assert_eq!(chip["medianHits"], 120);
        assert_eq!(chip["counters"]["hits"], 15_010);
        assert_eq!(chip["verdicts"]["ok"], 122);
        assert_eq!(chip["verdicts"]["errors"], 2);
        assert_eq!(chip["verdicts"]["noAnswer"], 1);
        let core = &chip["core"];
        assert_eq!(core.as_array().unwrap().len(), CORES);
        assert_eq!(
            core[46],
            serde_json::json!([120, 60, 60, 0, 550.0, "errors", 65520, 104])
        );
        assert_eq!(core[3][0], serde_json::Value::Null);
        assert_eq!(core[3][5], "noAnswer");
    }

    #[test]
    fn stored_and_read_back() {
        let mut d = diagnosis();
        d.at_unix = Some(1_796_934_443);
        d.rx_errors = 3;
        d.dropped_bytes = 15;
        d.slowed_cores = 8;
        let bytes = d.encode();
        assert_eq!(
            bytes.len(),
            STORED_HEADER + STORED_CHIP + CORES * STORED_CORE
        );
        let back = Diagnosis::decode(&bytes, |n| {
            alloc::vec![CoreReading::default(); n].into_boxed_slice()
        })
        .unwrap();
        assert!(back.restored);
        assert_eq!(back.slowed_cores, 8);
        assert_eq!(back.end, Some(End::Completed));
        assert_eq!(back.at_unix, Some(1_796_934_443));
        assert_eq!(back.duration_ms, 60_012);
        assert_eq!(back.frequency_mhz, 550.0);
        assert_eq!(
            (back.unattributed, back.dropped_bytes, back.rx_errors),
            (2, 15, 3)
        );
        assert_eq!(back.counter_growth(0), d.counter_growth(0));
        let (a, b) = (d.stats(0), back.stats(0));
        assert_eq!(a, b);
        for core in 0..CORES {
            let (x, y) = (d.core(0, core), back.core(0, core));
            assert_eq!(x.hits(), y.hits(), "core {core}");
            assert_eq!(x.errors(), y.errors(), "core {core}");
            assert_eq!(
                (x.returned, x.invalid, x.clock_mhz),
                (y.returned, y.invalid, y.clock_mhz)
            );
            assert_eq!(
                d.verdict(0, core, &a),
                back.verdict(0, core, &b),
                "core {core}"
            );
        }
        // raw counts are not shown for a stored one
        let mut out = String::new();
        let mut j = JsonWriter::new(&mut out);
        write_json(
            &mut j,
            &View {
                supported: true,
                state: "completed",
                reason: None,
                progress: None,
                result: Some(&back),
            },
        );
        j.finish().unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["result"]["restored"], true);
        assert_eq!(v["result"]["at"], 1_796_934_443u32);
        assert_eq!(
            v["result"]["chips"][0]["core"][46][6],
            serde_json::Value::Null
        );
        assert_eq!(v["result"]["chips"][0]["core"][46][0], 120);
    }

    #[test]
    fn tiers_stored_and_shown() {
        let mut d = diagnosis();
        d.set_tier(0, 0, Some(263.6));
        d.set_tier(0, 1, Some(260.6));
        d.set_tier(0, 3, Some(268.8));
        d.set_tier(0, 9, Some(1.0));
        let back = Diagnosis::decode(&d.encode(), |n| {
            alloc::vec![CoreReading::default(); n].into_boxed_slice()
        })
        .unwrap();
        assert_eq!(back.tiers(0), [Some(263.6), Some(260.6), None, Some(268.8)]);
        let mut out = String::new();
        let mut j = JsonWriter::new(&mut out);
        write_json(
            &mut j,
            &View {
                supported: true,
                state: "completed",
                reason: None,
                progress: None,
                result: Some(&back),
            },
        );
        j.finish().unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            v["result"]["chips"][0]["tiers"],
            serde_json::json!([263.6, 260.6, null, 268.8])
        );
        // without a tier read, none shown
        let mut out = String::new();
        let mut j = JsonWriter::new(&mut out);
        let plain = diagnosis();
        write_json(
            &mut j,
            &View {
                supported: true,
                state: "completed",
                reason: None,
                progress: None,
                result: Some(&plain),
            },
        );
        j.finish().unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["result"]["chips"][0]["tiers"], serde_json::Value::Null);
    }

    #[test]
    fn version_3_still_read() {
        // version 4 less the flags is version 3
        let mut d = diagnosis();
        d.slowed_cores = 8;
        let mut bytes = d.encode();
        bytes[2] = 3;
        bytes.remove(STORED_HEADER - 1);
        let back = Diagnosis::decode(&bytes, |n| {
            alloc::vec![CoreReading::default(); n].into_boxed_slice()
        })
        .unwrap();
        assert_eq!(back.slowed_cores, 8);
        assert!(back.core_counts);
        assert_eq!(back.errors(0, 46), d.errors(0, 46));
    }

    /// The diagnosis of a chip whose cores' counts are not read: 168 cores of 4 small cores,
    /// cores 84 to 125 silent, core 3 slow, core 7 with every nonce invalid.
    fn nonces_only() -> Diagnosis {
        const N: usize = 168;
        let readings = alloc::vec![CoreReading::default(); N].into_boxed_slice();
        let mut d = Diagnosis::new(readings, 1, N, 1, 600, 400.0);
        d.core_counts = false;
        d.set_small_cores(SmallCores {
            per_core: 4,
            short: &[],
        });
        for core in 0..N {
            let (valid, invalid) = match core {
                84..=125 => (0, 0),
                3 => (60, 0),
                7 => (0, 150),
                _ => (150, 1),
            };
            for _ in 0..valid {
                d.record(Some(0), Some(core), Some(true));
            }
            for _ in 0..invalid {
                d.record(Some(0), Some(core), Some(false));
            }
        }
        d.duration_ms = 600_000;
        d.end = Some(End::Completed);
        d
    }

    #[test]
    fn without_the_cores_counts_the_hits_are_the_valid_nonces() {
        let d = nonces_only();
        assert_eq!(d.hits(0, 0), Some(150));
        assert_eq!(d.errors(0, 0), None);
        assert_eq!(d.hits(0, 7), Some(0));
        let stats = d.stats(0);
        assert_eq!(stats.median_hits, Some(150));
        let v = |core| d.verdict(0, core, &stats);
        assert_eq!(v(0), Verdict::Ok);
        assert_eq!(v(3), Verdict::Slow);
        assert_eq!(v(7), Verdict::Dead);
        assert!((84..=125).all(|core| v(core) == Verdict::Dead));
        assert_eq!(v(126), Verdict::Ok);
        // no plan of slowed cores from it
        assert_eq!(
            crate::core_tune::plan(&d).err(),
            Some("The last diagnosis could not count each core's errors")
        );
        let mut out = String::with_capacity(d.json_capacity());
        let mut j = JsonWriter::new(&mut out);
        write_json(
            &mut j,
            &View {
                supported: true,
                state: "completed",
                reason: None,
                progress: None,
                result: Some(&d),
            },
        );
        j.finish().unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let chip = &v["result"]["chips"][0];
        assert_eq!(v["result"]["coreCounts"], false);
        assert_eq!(chip["core"][0][0], 150);
        assert_eq!(chip["core"][0][1], 151);
        assert_eq!(chip["core"][0][2], serde_json::Value::Null);
        assert_eq!(chip["verdicts"]["dead"], 43);
        assert_eq!(chip["verdicts"]["slow"], 1);
        assert_eq!(chip["verdicts"]["errors"], 0);
        // stored and read back
        let back = Diagnosis::decode(&d.encode(), |n| {
            alloc::vec![CoreReading::default(); n].into_boxed_slice()
        })
        .unwrap();
        assert!(!back.core_counts);
        let b = back.stats(0);
        assert_eq!(b, stats);
        for core in 0..168 {
            assert_eq!(back.hits(0, core), d.hits(0, core), "core {core}");
            assert_eq!(back.errors(0, core), None);
            assert_eq!(back.verdict(0, core, &b), d.verdict(0, core, &stats));
        }
    }

    #[test]
    fn version_2_still_read() {
        // version 4 less the slowed cores and the flags is version 2
        let mut d = diagnosis();
        d.slowed_cores = 8;
        let mut bytes = d.encode();
        bytes[2] = 2;
        bytes.drain(STORED_HEADER_V2..STORED_HEADER);
        let back = Diagnosis::decode(&bytes, |n| {
            alloc::vec![CoreReading::default(); n].into_boxed_slice()
        })
        .unwrap();
        assert_eq!(back.slowed_cores, 0);
        assert_eq!(back.core(0, 46).errors(), d.core(0, 46).errors());
    }

    #[test]
    fn version_1_still_read() {
        // version 2 less each chip's tiers is version 1
        let d = diagnosis();
        let mut bytes = d.encode();
        bytes[2] = 1;
        bytes.drain(STORED_HEADER_V2..STORED_HEADER);
        let chip = STORED_HEADER_V2 + STORED_CHIP_V1;
        bytes.drain(chip..chip + 2 * TIERS);
        let back = Diagnosis::decode(&bytes, |n| {
            alloc::vec![CoreReading::default(); n].into_boxed_slice()
        })
        .unwrap();
        assert_eq!(back.tiers(0), [None; TIERS]);
        assert_eq!(back.core(0, 46).errors(), d.core(0, 46).errors());
    }

    #[test]
    fn bad_stored_forms_are_refused() {
        let bytes = diagnosis().encode();
        let make = |n| alloc::vec![CoreReading::default(); n].into_boxed_slice();
        assert!(Diagnosis::decode(&bytes[..bytes.len() - 1], make).is_none());
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(Diagnosis::decode(&longer, make).is_none());
        let mut version = bytes.clone();
        version[2] = 9;
        assert!(Diagnosis::decode(&version, make).is_none());
        let mut running = bytes.clone();
        running[3] = 0;
        assert!(Diagnosis::decode(&running, make).is_none());
        assert!(Diagnosis::decode(b"", make).is_none());
    }

    #[test]
    fn start_requests() {
        assert_eq!(parse_start(""), Ok(DEFAULT_DURATION_S));
        assert_eq!(parse_start("{}"), Ok(DEFAULT_DURATION_S));
        assert_eq!(parse_start(r#"{"duration": 300}"#), Ok(300));
        assert_eq!(parse_start(r#"{"other": 1, "duration": 10}"#), Ok(10));
        assert!(parse_start(r#"{"duration": 5}"#).is_err());
        assert!(parse_start(r#"{"duration": "60"}"#).is_err());
        assert!(parse_start("{").is_err());
    }

    #[test]
    fn json_while_running() {
        let mut out = String::new();
        let mut j = JsonWriter::new(&mut out);
        write_json(
            &mut j,
            &View {
                supported: true,
                state: "running",
                reason: None,
                progress: Some(Progress {
                    phase: Phase::Counting,
                    elapsed_s: 12,
                    duration_s: 60,
                    nonces: 1_400,
                }),
                result: None,
            },
        );
        j.finish().unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["running"], true);
        assert_eq!(v["progress"]["phase"], "counting");
        assert_eq!(v["progress"]["nonces"], 1_400);
        assert_eq!(v["result"], serde_json::Value::Null);
    }
}
