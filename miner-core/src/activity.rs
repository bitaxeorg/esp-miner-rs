//! What the chips' cores do while they mine: a minute of fixed jobs with the chips at difficulty
//! 1, every nonce counted by chip, core (nonce bits 31:25) and small core, valid or not, the
//! first bytes the chain sent kept as they came, and the chips' hash counters read at the start
//! and at the end. Written piece
//! by piece as the `activity` member of the debug report (version 2).

use alloc::{boxed::Box, string::String, vec::Vec};
use core::fmt::Write;

use crate::json_text::{Number, Plain};

/// Core numbers in a nonce: bits 31:25.
pub const CORE_IDS: usize = 128;
/// Small cores of a core at most.
pub const MAX_SMALL_CORES: usize = 16;
/// The first bytes the chain sent, kept: 1024 frames of 11 bytes.
pub const RX_HEAD: usize = 11 * 1024;
/// Hash domains of a chip at most.
pub const MAX_DOMAINS: usize = 8;
/// Counts written in one piece of the member.
const COUNTS_PER_PIECE: usize = 256;

/// The core that found `nonce`, the 32-bit word of response bytes 2 to 5 read least significant
/// byte first: the first byte's bits 7:1.
pub fn core_of(nonce: u32) -> u8 {
    (nonce as u8) >> 1
}

/// Whether a header hash, in internal byte order, meets difficulty 1 as the chips count it: its 32
/// most significant bits clear.
pub fn meets_difficulty_1(hash: &[u8; 32]) -> bool {
    hash[28..] == [0; 4]
}

/// A chip's counters, each `None` when it did not answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChipCounters {
    pub total: Option<u32>,
    pub domains: Option<heapless::Vec<u32, MAX_DOMAINS>>,
    pub errors: Option<u32>,
}

/// The chips' counters read at `time_ms` from the start of the window.
#[derive(Clone, Debug, Default)]
struct Reading {
    time_ms: u64,
    chips: Vec<ChipCounters>,
}

/// The window's settings and what it found, its counts kept in a buffer the caller gives.
pub struct Activity {
    pub status: heapless::String<64>,
    /// How long it mined, in ms.
    pub duration_ms: u64,
    pub frequency: f32,
    pub difficulty: u32,
    pub version_mask: u32,
    pub jobs: u32,
    /// Nonces of a job no longer known, and responses that were not nonces.
    pub unknown_job: u32,
    pub other_responses: u32,
    chips: usize,
    small_cores: usize,
    readings: heapless::Vec<Reading, 2>,
    valid: u32,
    invalid: u32,
    /// The counts, valid then invalid, then the first bytes received: a row of `CORE_IDS ×
    /// small_cores` 16-bit counts per chip and one for the nonces of no known chip.
    buffer: Box<[u8]>,
    rx: usize,
}

impl Activity {
    /// Bytes the counts and samples of `chips` chips take.
    pub const fn buffer_len(chips: usize) -> usize {
        2 * 2 * (chips + 1) * CORE_IDS * MAX_SMALL_CORES + RX_HEAD
    }

    /// A window over `chips` chips whose cores have `small_cores` small cores, at most what
    /// `buffer` holds (`buffer_len`).
    pub fn new(buffer: Box<[u8]>, chips: usize, small_cores: usize) -> Self {
        let small_cores = small_cores.clamp(1, MAX_SMALL_CORES);
        let fits =
            |chips: usize| 2 * 2 * (chips + 1) * CORE_IDS * small_cores + RX_HEAD <= buffer.len();
        let mut chips = chips;
        while chips > 0 && !fits(chips) {
            chips -= 1;
        }
        Self {
            status: heapless::String::new(),
            duration_ms: 0,
            frequency: 0.0,
            difficulty: 1,
            version_mask: 0,
            jobs: 0,
            unknown_job: 0,
            other_responses: 0,
            chips,
            small_cores,
            readings: heapless::Vec::new(),
            valid: 0,
            invalid: 0,
            buffer,
            rx: 0,
        }
    }

    pub fn chips(&self) -> usize {
        self.chips
    }

    fn row_len(&self) -> usize {
        CORE_IDS * self.small_cores
    }

    /// Where the counts of `valid` or invalid nonces start in the buffer.
    fn counts_at(&self, valid: bool) -> usize {
        if valid {
            0
        } else {
            2 * (self.chips + 1) * self.row_len()
        }
    }

    fn rx_at(&self) -> usize {
        2 * self.counts_at(false)
    }

    /// Counts a nonce: found by chip `chip` (`None` unknown), core `core` (`core_of`), small core
    /// `small_core`, `valid` or not.
    pub fn record(&mut self, chip: Option<usize>, core: u8, small_core: usize, valid: bool) {
        let row = chip.filter(|&c| c < self.chips).unwrap_or(self.chips);
        let index = (row * CORE_IDS + usize::from(core) % CORE_IDS) * self.small_cores
            + small_core % self.small_cores;
        let at = self.counts_at(valid) + 2 * index;
        if let Some(bytes) = self.buffer.get_mut(at..at + 2) {
            let count = u16::from_be_bytes([bytes[0], bytes[1]]).saturating_add(1);
            bytes.copy_from_slice(&count.to_be_bytes());
        }
        if valid {
            self.valid += 1;
        } else {
            self.invalid += 1;
        }
    }

    /// Keeps the first bytes the chain sent, `RX_HEAD` at most.
    pub fn set_rx(&mut self, rx: &[u8]) {
        let at = self.rx_at();
        self.rx = rx
            .len()
            .min(RX_HEAD)
            .min(self.buffer.len().saturating_sub(at));
        if self.rx > 0 {
            self.buffer[at..at + self.rx].copy_from_slice(&rx[..self.rx]);
        }
    }

    /// Keeps the chips' counters read at `time_ms` from the start; the first and the last are
    /// kept.
    pub fn reading(&mut self, time_ms: u64, chips: Vec<ChipCounters>) {
        let reading = Reading { time_ms, chips };
        if self.readings.is_full() {
            self.readings[1] = reading;
        } else {
            let _ = self.readings.push(reading);
        }
    }

    /// Valid and invalid nonces counted.
    pub fn nonces(&self) -> (u32, u32) {
        (self.valid, self.invalid)
    }

    /// The count of nonces of `chip` (`chips()` for no known chip), core and small core.
    pub fn count(&self, valid: bool, chip: usize, core: usize, small_core: usize) -> u16 {
        let at =
            self.counts_at(valid) + 2 * ((chip * CORE_IDS + core) * self.small_cores + small_core);
        u16::from_be_bytes([self.byte(at), self.byte(at + 1)])
    }

    /// The buffer's byte `at`, 0 beyond it: a buffer too small for even one row counts nothing.
    fn byte(&self, at: usize) -> u8 {
        self.buffer.get(at).copied().unwrap_or(0)
    }

    /// The member, a piece at a time.
    pub fn pieces(&self) -> Pieces<'_> {
        Pieces {
            activity: self,
            part: Part::Head,
        }
    }
}

#[derive(Clone, Copy)]
enum Part {
    Head,
    /// The counts' rows, `valid` or not, the next starting at count `at` of all the rows.
    Counts {
        valid: bool,
        at: usize,
    },
    Rx(usize),
    End,
    Done,
}

/// The pieces of the member, in order.
pub struct Pieces<'a> {
    activity: &'a Activity,
    part: Part,
}

fn write_counter(out: &mut String, value: Option<u32>) {
    match value {
        Some(v) => {
            let _ = write!(out, "{v}");
        }
        None => out.push_str("null"),
    }
}

impl Pieces<'_> {
    /// Appends the next piece to `out`; false once the member is whole.
    pub fn next_into(&mut self, out: &mut String) -> bool {
        let a = self.activity;
        let row = a.row_len();
        let rows = a.chips + 1;
        match self.part {
            Part::Head => {
                let _ = write!(
                    out,
                    "{{\"status\":{},\"duration\":{},\"frequency\":{},\"difficulty\":{},\"versionMask\":\"{:08x}\"\
                     ,\"chips\":{},\"cores\":{},\"smallCores\":{},\"jobs\":{},\"valid\":{},\"invalid\":{}\
                     ,\"unknownJob\":{},\"otherResponses\":{},\"readings\":[",
                    Plain(&a.status),
                    a.duration_ms,
                    Number(a.frequency),
                    a.difficulty,
                    a.version_mask,
                    a.chips,
                    CORE_IDS,
                    a.small_cores,
                    a.jobs,
                    a.valid,
                    a.invalid,
                    a.unknown_job,
                    a.other_responses
                );
                for (i, reading) in a.readings.iter().enumerate() {
                    let _ = write!(
                        out,
                        "{}{{\"time\":{},\"chips\":[",
                        if i > 0 { "," } else { "" },
                        reading.time_ms
                    );
                    for (c, chip) in reading.chips.iter().enumerate() {
                        let _ = write!(out, "{}{{\"total\":", if c > 0 { "," } else { "" });
                        write_counter(out, chip.total);
                        out.push_str(",\"domains\":");
                        match &chip.domains {
                            Some(domains) => {
                                out.push('[');
                                for (d, value) in domains.iter().enumerate() {
                                    let _ = write!(out, "{}{value}", if d > 0 { "," } else { "" });
                                }
                                out.push(']');
                            }
                            None => out.push_str("null"),
                        }
                        out.push_str(",\"errors\":");
                        write_counter(out, chip.errors);
                        out.push('}');
                    }
                    out.push_str("]}");
                }
                out.push_str("],\"validCounts\":[");
                self.part = Part::Counts { valid: true, at: 0 };
            }
            Part::Counts { valid, at } => {
                if at == rows * row {
                    if valid {
                        out.push_str("],\"invalidCounts\":[");
                        self.part = Part::Counts {
                            valid: false,
                            at: 0,
                        };
                    } else {
                        out.push_str("],\"rx\":\"");
                        self.part = Part::Rx(0);
                    }
                    return true;
                }
                // a row is a string of 4 hex digits a count
                if at.is_multiple_of(row) {
                    if at > 0 {
                        out.push(',');
                    }
                    out.push('"');
                }
                let end = (at + COUNTS_PER_PIECE).min((at / row + 1) * row);
                let base = a.counts_at(valid);
                for i in at..end {
                    let _ = write!(
                        out,
                        "{:02x}{:02x}",
                        a.byte(base + 2 * i),
                        a.byte(base + 2 * i + 1)
                    );
                }
                if end.is_multiple_of(row) {
                    out.push('"');
                }
                self.part = Part::Counts { valid, at: end };
            }
            Part::Rx(at) => {
                if at == a.rx {
                    self.part = Part::End;
                    return self.next_into(out);
                }
                let end = (at + 512).min(a.rx);
                let base = a.rx_at();
                for b in &a.buffer[base + at..base + end] {
                    let _ = write!(out, "{b:02x}");
                }
                self.part = Part::Rx(end);
            }
            Part::End => {
                out.push_str("\"}");
                self.part = Part::Done;
            }
            Part::Done => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests;
