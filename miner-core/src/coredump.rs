//! The core registers of the chips, read on the whole chain once it has mined: what the chain
//! answers to each read through `CORE_REGISTER_CONTROL`, then its answer to a read of
//! `CORE_RESPONSE`, which holds the last reply of a core. Every core register is read on all the
//! cores at once, two of them after the write that starts their measurement; then a few on each
//! core in turn. Written piece by piece as the `cores` member of the debug report (version 2).

use alloc::{boxed::Box, string::String};
use core::fmt::Write;

use crate::json_text::{Number, Plain};

/// Core register addresses: 5 bits.
pub const CORE_REGISTERS: u8 = 32;
/// `MISC_CONTROL`, whose bits 27:24 and 19:16 let the cores return the reads of their registers.
pub const MISC_CONTROL: u8 = 0x18;
pub const CORE_READ_RETURNS: u32 = 0x0F0F_0000;
/// `CORE_REGISTER_CONTROL`, through which the core registers are read and written.
pub const CORE_REGISTER_CONTROL: u8 = 0x3C;
/// `CORE_RESPONSE`: the core and the value of the last core register read.
pub const CORE_RESPONSE: u8 = 0x40;
/// `HASH_CLOCK_COUNTER`, read once `HASH_CLOCK_CTRL` is 1.
pub const HASH_CLOCK_COUNTER: u8 = 4;
const HASH_CLOCK_CTRL: u8 = 3;
/// `PROCESS_MONITOR_DATA`, read once `PROCESS_MONITOR_CTRL` selects one of the four monitors
/// (`4 | sel`), the read carrying the same value.
pub const PROCESS_MONITOR_DATA: u8 = 16;
const PROCESS_MONITOR_CTRL: u8 = 15;
/// The monitor read on each core.
const CORE_MONITOR: u8 = 2;
/// `JOB_VALID_CNT` and `GOLD_TICKET_CNT`, read on each core.
const PER_CORE: [u8; 2] = [9, 10];
/// Cores read one at a time at most: the core field's 8 bits.
pub const MAX_CORES: u16 = 256;
/// Reads on all the cores: every register, and the three other monitors.
const ALL_CORE_READS: usize = CORE_REGISTERS as usize + 3;

/// A write to a core register of every core that starts a measurement, and the value it is put
/// back to after the read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Measure {
    pub reg: u8,
    pub value: u8,
    pub undo: u8,
}

/// One read of a core register: on every core, or on one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CoreRead {
    pub reg: u8,
    /// The value field of the read.
    pub data: u8,
    pub core: Option<u16>,
    pub measure: Option<Measure>,
}

impl CoreRead {
    /// The value of `CORE_REGISTER_CONTROL` that makes this read.
    pub fn control(&self) -> u32 {
        let fields = u32::from(self.reg & 0x1F) << 8 | u32::from(self.data);
        match self.core {
            Some(core) => u32::from(core & 0xFF) << 16 | fields,
            None => 0x8000_0000 | fields,
        }
    }
}

impl Measure {
    /// The value of `CORE_REGISTER_CONTROL` that writes `value` into the register of every core.
    pub fn control(&self, value: u8) -> u32 {
        0x8000_8000 | u32::from(self.reg & 0x1F) << 8 | u32::from(value)
    }
}

fn process_monitor(sel: u8) -> Measure {
    Measure {
        reg: PROCESS_MONITOR_CTRL,
        value: 4 | sel,
        undo: 0,
    }
}

/// The reads, in order, on chips of `cores` cores: every register on all the cores (`HASH_CLOCK_
/// COUNTER` after its clock is started, `PROCESS_MONITOR_DATA` once per monitor), then on each core
/// in turn the two counters and the core's monitor.
pub fn plan(cores: u16) -> impl Iterator<Item = CoreRead> {
    let all = (0..ALL_CORE_READS).map(|i| {
        let (reg, data, measure) = match i {
            r if r == HASH_CLOCK_COUNTER as usize => (
                r as u8,
                0,
                Some(Measure {
                    reg: HASH_CLOCK_CTRL,
                    value: 1,
                    undo: 0,
                }),
            ),
            r if r == PROCESS_MONITOR_DATA as usize => (r as u8, 4, Some(process_monitor(0))),
            r if r < CORE_REGISTERS as usize => (r as u8, 0, None),
            r => {
                let sel = (r - CORE_REGISTERS as usize + 1) as u8;
                (PROCESS_MONITOR_DATA, 4 | sel, Some(process_monitor(sel)))
            }
        };
        CoreRead {
            reg,
            data,
            core: None,
            measure,
        }
    });
    let each = (0..cores.min(MAX_CORES)).flat_map(|core| {
        let counters = PER_CORE.into_iter().map(move |reg| CoreRead {
            reg,
            data: 0,
            core: Some(core),
            measure: None,
        });
        let monitor = CoreRead {
            reg: PROCESS_MONITOR_DATA,
            data: 4 | CORE_MONITOR,
            core: Some(core),
            measure: Some(process_monitor(CORE_MONITOR)),
        };
        counters.chain(core::iter::once(monitor))
    });
    all.chain(each)
}

/// How many reads `plan(cores)` makes.
pub fn plan_len(cores: u16) -> usize {
    ALL_CORE_READS + usize::from(cores.min(MAX_CORES)) * (PER_CORE.len() + 1)
}

/// Bytes to keep each read's answers in, for a chain of `chips` chips of `cores` cores: a frame
/// from each core of each chip for the reads on all the cores, a few frames from each chip for the
/// others, at most `limit` in all.
pub fn buffer_len(chips: usize, cores: u16, limit: usize) -> usize {
    let all = ALL_CORE_READS * (HEADER + 11 * chips * (usize::from(cores) + 2));
    let each = (plan_len(cores) - ALL_CORE_READS) * (HEADER + 11 * chips * 3);
    (all + each).min(limit)
}

/// Each read's header in the buffer: register, value field, flags (1 one core, 2 a measure),
/// core, the measure's register, value and undo value, the lengths of the chain's answer kept, of
/// what did not fit, and of the answer to the `CORE_RESPONSE` read.
const HEADER: usize = 14;

/// The core register reads of the chain, kept in a buffer the caller gives.
pub struct CoreScan {
    pub status: heapless::String<64>,
    baud: u32,
    frequency: f32,
    /// `MISC_CONTROL` as read, and as written for the reads; the ticket mask written to keep the
    /// nonces away meanwhile.
    misc_control: Option<(u32, u32)>,
    ticket_mask: Option<u32>,
    /// The chips' answer to a read of `CORE_RESPONSE` before any core register read.
    before: heapless::Vec<u8, 128>,
    reads: usize,
    dropped: usize,
    buffer: Box<[u8]>,
    length: usize,
}

impl CoreScan {
    pub fn new(buffer: Box<[u8]>) -> Self {
        Self {
            status: heapless::String::new(),
            baud: 0,
            frequency: 0.0,
            misc_control: None,
            ticket_mask: None,
            before: heapless::Vec::new(),
            reads: 0,
            dropped: 0,
            buffer,
            length: 0,
        }
    }

    /// The chain's baudrate and frequency (MHz) during the reads.
    pub fn set_chain(&mut self, baud: u32, frequency: f32) {
        self.baud = baud;
        self.frequency = frequency;
    }

    /// `MISC_CONTROL` as read, and as written for the reads.
    pub fn set_misc_control(&mut self, read: u32, written: u32) {
        self.misc_control = Some((read, written));
    }

    pub fn set_ticket_mask(&mut self, mask: u32) {
        self.ticket_mask = Some(mask);
    }

    /// The answer to the `CORE_RESPONSE` read before the core register reads, what fits.
    pub fn set_before(&mut self, rx: &[u8]) {
        self.before.clear();
        let _ = self
            .before
            .extend_from_slice(&rx[..rx.len().min(self.before.capacity())]);
    }

    /// Keeps `read`: the chain's answer `rx` and the answer `latched` to the `CORE_RESPONSE` read
    /// after it, what fits of each; false when not even its header does.
    pub fn record(&mut self, read: &CoreRead, rx: &[u8], latched: &[u8]) -> bool {
        let room = self.buffer.len() - self.length;
        if room < HEADER {
            self.dropped += 1;
            return false;
        }
        let latched = &latched[..latched.len().min(room - HEADER).min(0xFFFF)];
        let kept = rx.len().min(room - HEADER - latched.len()).min(0xFFFF);
        let dropped = (rx.len() - kept).min(0xFFFF);
        let core = read.core.unwrap_or(0);
        let measure = read.measure.unwrap_or(Measure {
            reg: 0,
            value: 0,
            undo: 0,
        });
        let flags = u8::from(read.core.is_some()) | u8::from(read.measure.is_some()) << 1;
        let header = [
            read.reg,
            read.data,
            flags,
            (core >> 8) as u8,
            core as u8,
            measure.reg,
            measure.value,
            measure.undo,
            (kept >> 8) as u8,
            kept as u8,
            (dropped >> 8) as u8,
            dropped as u8,
            (latched.len() >> 8) as u8,
            latched.len() as u8,
        ];
        let at = self.length;
        self.buffer[at..at + HEADER].copy_from_slice(&header);
        self.buffer[at + HEADER..at + HEADER + kept].copy_from_slice(&rx[..kept]);
        let end = at + HEADER + kept;
        self.buffer[end..end + latched.len()].copy_from_slice(latched);
        self.length = end + latched.len();
        self.reads += 1;
        true
    }

    /// Reads kept.
    pub fn count(&self) -> usize {
        self.reads
    }

    /// Reads that did not fit.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// The member, a piece at a time.
    pub fn pieces(&self) -> Pieces<'_> {
        Pieces {
            scan: self,
            next: 0,
            at: 0,
            rx_at: None,
        }
    }

    /// The read kept at `at` in the buffer, and where the next starts.
    fn entry_at(&self, at: usize) -> Option<(Entry<'_>, usize)> {
        if at + HEADER > self.length {
            return None;
        }
        let h = &self.buffer[at..at + HEADER];
        let word = |i: usize| usize::from(h[i]) << 8 | usize::from(h[i + 1]);
        let (kept, dropped, latched) = (word(8), word(10), word(12));
        let rx_at = at + HEADER;
        let end = rx_at + kept + latched;
        if end > self.length {
            return None;
        }
        let entry = Entry {
            read: CoreRead {
                reg: h[0],
                data: h[1],
                core: (h[2] & 1 != 0).then_some(word(3) as u16),
                measure: (h[2] & 2 != 0).then_some(Measure {
                    reg: h[5],
                    value: h[6],
                    undo: h[7],
                }),
            },
            rx: &self.buffer[rx_at..rx_at + kept],
            dropped,
            latched: &self.buffer[rx_at + kept..end],
        };
        Some((entry, end))
    }
}

struct Entry<'a> {
    read: CoreRead,
    rx: &'a [u8],
    dropped: usize,
    latched: &'a [u8],
}

pub(crate) fn write_hex(out: &mut String, data: &[u8]) {
    out.push('"');
    for b in data {
        let _ = write!(out, "{b:02x}");
    }
    out.push('"');
}

fn write_word(out: &mut String, value: Option<u32>) {
    match value {
        Some(v) => {
            let _ = write!(out, "\"{v:08x}\"");
        }
        None => out.push_str("null"),
    }
}

/// The pieces of a core scan's member, in order: its head, each read (its fields, its answer a
/// part at a time, the rest), its end.
pub struct Pieces<'a> {
    scan: &'a CoreScan,
    next: usize,
    /// Where the next read starts in the buffer.
    at: usize,
    /// How much of the read's answer is written, once its fields are.
    rx_at: Option<usize>,
}

/// Bytes of an answer written in one piece.
const RX_PER_PIECE: usize = 512;

impl Pieces<'_> {
    /// Appends the next piece to `out`; false once the member is whole.
    pub fn next_into(&mut self, out: &mut String) -> bool {
        let scan = self.scan;
        if self.next == usize::MAX {
            return false;
        }
        if self.next == 0 {
            let _ = write!(
                out,
                "{{\"status\":{},\"baud\":{},\"frequency\":{},\"miscControl\":",
                Plain(&scan.status),
                scan.baud,
                Number(scan.frequency)
            );
            write_word(out, scan.misc_control.map(|m| m.0));
            out.push_str(",\"miscControlWritten\":");
            write_word(out, scan.misc_control.map(|m| m.1));
            out.push_str(",\"ticketMask\":");
            write_word(out, scan.ticket_mask);
            out.push_str(",\"responseBefore\":");
            write_hex(out, &scan.before);
            let _ = write!(out, ",\"dropped\":{},\"reads\":[", scan.dropped);
            self.next = 1;
            return true;
        }
        match scan.entry_at(self.at) {
            Some((entry, next)) => match self.rx_at {
                None => {
                    let read = entry.read;
                    let _ = write!(
                        out,
                        "{}{{\"reg\":{},\"data\":{},\"core\":",
                        if self.at > 0 { "," } else { "" },
                        read.reg,
                        read.data
                    );
                    match read.core {
                        Some(core) => {
                            let _ = write!(out, "{core}");
                        }
                        None => out.push_str("null"),
                    }
                    out.push_str(",\"measure\":");
                    match read.measure {
                        Some(m) => {
                            let _ = write!(
                                out,
                                "{{\"reg\":{},\"value\":{},\"undo\":{}}}",
                                m.reg, m.value, m.undo
                            );
                        }
                        None => out.push_str("null"),
                    }
                    out.push_str(",\"rx\":\"");
                    self.rx_at = Some(0);
                }
                Some(i) if i < entry.rx.len() => {
                    let end = (i + RX_PER_PIECE).min(entry.rx.len());
                    for b in &entry.rx[i..end] {
                        let _ = write!(out, "{b:02x}");
                    }
                    self.rx_at = Some(end);
                }
                Some(_) => {
                    let _ = write!(out, "\",\"rxDropped\":{},\"latched\":", entry.dropped);
                    write_hex(out, entry.latched);
                    out.push('}');
                    self.at = next;
                    self.rx_at = None;
                }
            },
            None => {
                out.push_str("]}");
                self.next = usize::MAX;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests;
