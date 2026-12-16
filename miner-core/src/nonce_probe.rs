//! Which bits of a nonce name the chip that found it. One chip at a time answers at difficulty 1,
//! the others quiet, on a fixed job: each chip at its own address, then chip 0 given the addresses
//! 00, 01, 02, 04 … 80 in turn, then, on the chips with a nonce offset, chip 0 at address 00 with
//! offset bit 31 set and each of bits 0 to 15. Each measurement keeps, over its valid nonces, the
//! bits always set (AND), the bits ever set (OR), the values bits 31:17 took and the first
//! responses as they came. Written piece by piece as the `nonceProbe` member of the debug report
//! (version 4).
//!
//! A nonce word `W` is a response's four nonce bytes in the order they came, read most significant
//! byte first.

use alloc::{boxed::Box, string::String, vec::Vec};
use core::fmt::Write;

use crate::json_text::{Number, Plain};

/// The addresses chip 0 takes in turn.
pub const ADDRESSES: [u8; 9] = [0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80];
/// The nonce offset register.
pub const OFFSET_REGISTER: u8 = 0x0C;
/// The offset register's bit that makes the offset count.
pub const OFFSET_ENABLE: u32 = 0x8000_0000;
/// The offset bits walked, from bit 0, after `OFFSET_ENABLE` alone.
pub const OFFSET_BITS: u32 = 16;
/// A measurement ends with this many valid nonces, or after `WINDOW_MS`.
pub const ENOUGH: u32 = 2000;
pub const WINDOW_MS: u64 = 5000;
/// The nonce word's top bits whose values are kept: 31:17.
pub const TOP_BITS: u32 = 15;
/// The values of the top bits seen, a bit each, value `v` at byte `v / 8`, bit `v % 8`.
pub const SET_BYTES: usize = 1 << (TOP_BITS - 3);
/// Responses kept whole at the start of a measurement.
pub const RESPONSES: usize = 16;
/// The longest response.
pub const FRAME_MAX: usize = 11;
/// The bytes kept of a measurement's responses.
pub const RX_BYTES: usize = RESPONSES * FRAME_MAX;
const SLOT: usize = SET_BYTES + RX_BYTES;
/// The set's bytes written in one piece: 1024 base64 characters.
const SET_PER_PIECE: usize = 768;

/// The nonce word of a nonce decoded from its response least significant byte first.
pub fn word(nonce: u32) -> u32 {
    nonce.swap_bytes()
}

/// The addresses the other chips take while chip 0 is moved: the smallest never in `ADDRESSES`.
pub fn other_addresses() -> impl Iterator<Item = u8> {
    (1..=u8::MAX).filter(|a| !ADDRESSES.contains(a))
}

/// The offset of the offset walk's step `step`: `OFFSET_ENABLE` alone, then with bit `step - 1`.
pub fn offset(step: u32) -> u32 {
    match step {
        0 => OFFSET_ENABLE,
        s => OFFSET_ENABLE | 1 << (s - 1),
    }
}

/// The measurements a probe of `chips` chips makes, with the offset walk or not.
pub fn measurements(chips: usize, offsets: bool) -> usize {
    chips + ADDRESSES.len() + if offsets { 1 + OFFSET_BITS as usize } else { 0 }
}

/// Bytes the sets and responses of `measurements` measurements take.
pub const fn buffer_len(measurements: usize) -> usize {
    measurements * SLOT
}

/// What a measurement changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// A chip at its own address, the chain as brought up.
    Chip,
    /// Chip 0 at another address.
    Address,
    /// Chip 0 at address 0 with another nonce offset.
    Offset,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Chip => "chip",
            Phase::Address => "address",
            Phase::Offset => "offset",
        }
    }
}

/// The fixed job: the jobs of a measurement are this one with its `ntime` moved on by one each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Job {
    pub version: u32,
    pub version_mask: u32,
    /// Display order.
    pub prev_blockhash: [u8; 32],
    /// Display order.
    pub merkle_root: [u8; 32],
    pub ntime: u32,
    pub nbits: u32,
}

/// A measurement: where the chip was, and what its valid nonces showed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Measurement {
    pub phase: Phase,
    pub chip: u8,
    pub address: u8,
    /// The offset register's value written, `None` when left as the bring-up made it.
    pub offset: Option<u32>,
    /// Whether the chip answered at its new address, `None` when it was not moved.
    pub taken: Option<bool>,
    pub valid: u32,
    pub invalid: u32,
    /// Nonces of jobs sent before the measurement.
    pub other_jobs: u32,
    pub and: u32,
    pub or: u32,
    pub duration_ms: u32,
    /// The ids the first jobs went with, the `n`th the fixed job with `ntime + n`.
    pub job_ids: heapless::Vec<u8, RESPONSES>,
    pub jobs: u32,
    rx: usize,
}

/// The probe's settings and measurements, their sets and responses kept in a buffer the caller
/// gives.
pub struct Probe {
    pub status: heapless::String<64>,
    pub frequency: f32,
    pub job: Option<Job>,
    measurements: Vec<Measurement>,
    capacity: usize,
    buffer: Box<[u8]>,
}

impl Probe {
    /// A probe holding as many measurements as `buffer` has room for (`buffer_len`).
    pub fn new(buffer: Box<[u8]>) -> Self {
        Self {
            status: heapless::String::new(),
            frequency: 0.0,
            job: None,
            measurements: Vec::new(),
            capacity: buffer.len() / SLOT,
            buffer,
        }
    }

    /// Starts a measurement; false when the buffer holds no more.
    pub fn begin(
        &mut self,
        phase: Phase,
        chip: u8,
        address: u8,
        offset: Option<u32>,
        taken: Option<bool>,
    ) -> bool {
        if self.measurements.len() == self.capacity {
            return false;
        }
        self.measurements.push(Measurement {
            phase,
            chip,
            address,
            offset,
            taken,
            valid: 0,
            invalid: 0,
            other_jobs: 0,
            and: u32::MAX,
            or: 0,
            duration_ms: 0,
            job_ids: heapless::Vec::new(),
            jobs: 0,
            rx: 0,
        });
        true
    }

    fn slot(&self, index: usize) -> usize {
        index * SLOT
    }

    /// The current measurement's next job went with `id`.
    pub fn job_sent(&mut self, id: u8) {
        if let Some(m) = self.measurements.last_mut() {
            let _ = m.job_ids.push(id);
            m.jobs += 1;
        }
    }

    /// Counts a nonce of the current measurement, decoded least significant byte first, `valid`
    /// at difficulty 1 or not.
    pub fn record(&mut self, nonce: u32, valid: bool) {
        let Some(index) = self.measurements.len().checked_sub(1) else {
            return;
        };
        let at = self.slot(index);
        let m = &mut self.measurements[index];
        if !valid {
            m.invalid += 1;
            return;
        }
        let w = word(nonce);
        m.valid += 1;
        m.and &= w;
        m.or |= w;
        let top = (w >> (32 - TOP_BITS)) as usize;
        self.buffer[at + top / 8] |= 1 << (top % 8);
    }

    /// Counts a nonce of a job sent before the current measurement.
    pub fn record_other_job(&mut self) {
        if let Some(m) = self.measurements.last_mut() {
            m.other_jobs += 1;
        }
    }

    /// Keeps the first bytes received during the current measurement, `RESPONSES` responses at
    /// most.
    pub fn set_rx(&mut self, rx: &[u8]) {
        let Some(index) = self.measurements.len().checked_sub(1) else {
            return;
        };
        let at = self.slot(index) + SET_BYTES;
        let length = rx.len().min(RX_BYTES);
        self.buffer[at..at + length].copy_from_slice(&rx[..length]);
        self.measurements[index].rx = length;
    }

    /// Ends the current measurement after `duration_ms`.
    pub fn finish(&mut self, duration_ms: u64) {
        if let Some(m) = self.measurements.last_mut() {
            m.duration_ms = duration_ms.min(u64::from(u32::MAX)) as u32;
        }
    }

    pub fn measurements(&self) -> &[Measurement] {
        &self.measurements
    }

    /// The current measurement's valid nonces.
    pub fn valid(&self) -> u32 {
        self.measurements.last().map_or(0, |m| m.valid)
    }

    /// Whether measurement `index` saw the top bits take `value`.
    pub fn seen(&self, index: usize, value: u16) -> bool {
        let at = self.slot(index) + usize::from(value) / 8;
        index < self.measurements.len()
            && usize::from(value) < 1 << TOP_BITS
            && self.buffer[at] & (1 << (value % 8)) != 0
    }

    /// The values the top bits of measurement `index` took.
    pub fn values(&self, index: usize) -> u32 {
        if index >= self.measurements.len() {
            return 0;
        }
        let at = self.slot(index);
        self.buffer[at..at + SET_BYTES]
            .iter()
            .map(|b| b.count_ones())
            .sum()
    }

    /// The member, a piece at a time.
    pub fn pieces(&self) -> Pieces<'_> {
        Pieces {
            probe: self,
            part: Part::Head,
        }
    }
}

#[derive(Clone, Copy)]
enum Part {
    Head,
    /// Measurement `index`, its set written up to byte `at`.
    Set {
        index: usize,
        at: usize,
    },
    Rx(usize),
    Done,
}

/// The pieces of the member, in order.
pub struct Pieces<'a> {
    probe: &'a Probe,
    part: Part,
}

fn write_hex(out: &mut String, bytes: &[u8]) {
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 of `bytes`, padded.
fn write_base64(out: &mut String, bytes: &[u8]) {
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(BASE64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
}

impl Pieces<'_> {
    /// Appends the next piece to `out`; false once the member is whole.
    pub fn next_into(&mut self, out: &mut String) -> bool {
        let p = self.probe;
        match self.part {
            Part::Head => {
                let _ = write!(
                    out,
                    "{{\"status\":{},\"frequency\":{},\"enough\":{ENOUGH},\"window\":{WINDOW_MS}\
                     ,\"topBits\":{TOP_BITS},\"job\":",
                    Plain(&p.status),
                    Number(p.frequency),
                );
                match &p.job {
                    Some(job) => {
                        let _ = write!(
                            out,
                            "{{\"version\":\"{:08x}\",\"versionMask\":\"{:08x}\",\"prevHash\":\"",
                            job.version, job.version_mask
                        );
                        write_hex(out, &job.prev_blockhash);
                        out.push_str("\",\"merkleRoot\":\"");
                        write_hex(out, &job.merkle_root);
                        let _ = write!(
                            out,
                            "\",\"ntime\":\"{:08x}\",\"nbits\":\"{:08x}\"}}",
                            job.ntime, job.nbits
                        );
                    }
                    None => out.push_str("null"),
                }
                out.push_str(",\"measurements\":[");
                self.part = Part::Set { index: 0, at: 0 };
            }
            Part::Set { index, at } => {
                let Some(m) = p.measurements.get(index) else {
                    out.push_str("]}");
                    self.part = Part::Done;
                    return true;
                };
                if at == 0 {
                    let _ = write!(
                        out,
                        "{}{{\"phase\":\"{}\",\"chip\":{},\"address\":{},\"offset\":",
                        if index > 0 { "," } else { "" },
                        m.phase.name(),
                        m.chip,
                        m.address
                    );
                    match m.offset {
                        Some(offset) => {
                            let _ = write!(out, "\"{offset:08x}\"");
                        }
                        None => out.push_str("null"),
                    }
                    out.push_str(",\"taken\":");
                    out.push_str(match m.taken {
                        Some(true) => "true",
                        Some(false) => "false",
                        None => "null",
                    });
                    let _ = write!(
                        out,
                        ",\"valid\":{},\"invalid\":{},\"otherJobs\":{},\"duration\":{},\"jobs\":{}\
                         ,\"jobIds\":[",
                        m.valid, m.invalid, m.other_jobs, m.duration_ms, m.jobs
                    );
                    for (i, id) in m.job_ids.iter().enumerate() {
                        let _ = write!(out, "{}{id}", if i > 0 { "," } else { "" });
                    }
                    out.push(']');
                    if m.valid == 0 {
                        out.push_str(",\"and\":null,\"or\":null,\"set\":null,\"rx\":\"");
                        self.part = Part::Rx(index);
                        return true;
                    }
                    let _ = write!(
                        out,
                        ",\"and\":\"{:08x}\",\"or\":\"{:08x}\",\"set\":\"",
                        m.and, m.or
                    );
                }
                let base = p.slot(index);
                let end = (at + SET_PER_PIECE).min(SET_BYTES);
                write_base64(out, &p.buffer[base + at..base + end]);
                self.part = if end == SET_BYTES {
                    out.push_str("\",\"rx\":\"");
                    Part::Rx(index)
                } else {
                    Part::Set { index, at: end }
                };
            }
            Part::Rx(index) => {
                let m = &p.measurements[index];
                let base = p.slot(index) + SET_BYTES;
                write_hex(out, &p.buffer[base..base + m.rx]);
                out.push_str("\"}");
                self.part = Part::Set {
                    index: index + 1,
                    at: 0,
                };
            }
            Part::Done => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests;
