//! The ASIC register dump: every register address read on the whole chain, at reset and once the
//! chain is brought up, with the frames sent to the chips in between. Written as ESP-Miner's
//! register dump document (format 1), piece by piece, so that no buffer holds it whole.

use alloc::{boxed::Box, string::String};
use core::fmt::Write;

/// Register addresses read: all of them.
pub const REGISTERS: usize = 256;
/// Bytes read at most in answer to one register read: those of every chip of the chain.
pub const RX_MAX: usize = 128;
/// Each stage is read twice, to tell the registers that change by themselves.
pub const PASSES: u8 = 2;
/// Two stages of `PASSES` scans.
pub const SCANS: usize = 4;

/// The 5-bit CRC of the chips' frames (polynomial x^5 + x^2 + 1, from 0x1F, most significant bit
/// first). Over a whole answer after its preamble it is 0.
pub fn crc5(data: &[u8]) -> u8 {
    let mut crc: u8 = 0x1F;
    for &byte in data {
        for bit in (0..8).rev() {
            let feedback = ((crc >> 4) ^ (byte >> bit)) & 1;
            crc = (crc << 1) & 0x1F;
            if feedback != 0 {
                crc ^= 0x05;
            }
        }
    }
    crc
}

/// The command reading register `reg` on every chip.
pub fn read_command(reg: u8) -> [u8; 7] {
    let mut command = [0x55, 0xAA, 0x52, 0x05, 0x00, reg, 0x00];
    command[6] = crc5(&command[2..6]);
    command
}

/// The length of the frames `rx` is made of, 9 or 11 bytes, or 0 when it is not whole valid
/// frames.
pub fn frame_length(rx: &[u8]) -> u8 {
    for length in [9usize, 11] {
        if rx.len() < length || !rx.len().is_multiple_of(length) {
            continue;
        }
        let valid = rx
            .chunks(length)
            .all(|f| f[0] == 0xAA && f[1] == 0x55 && crc5(&f[2..]) == 0);
        if valid {
            return length as u8;
        }
    }
    0
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Idle,
    Running,
    Done,
    Error,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Done => "done",
            Self::Error => "error",
        }
    }
}

/// The board, firmware and settings the document opens with.
#[derive(Clone, Debug)]
pub struct Header {
    pub firmware: heapless::String<32>,
    pub board_version: &'static str,
    pub family: &'static str,
    pub asic_model: &'static str,
    pub asic_count: u8,
    pub voltage_domains: u8,
    /// The settings' core voltage (mV) and frequency (MHz).
    pub core_voltage: u16,
    pub frequency: f32,
}

/// One read of every register address.
#[derive(Clone, Debug)]
struct Scan {
    stage: &'static str,
    pass: u8,
    baud: u32,
    core_voltage_mv: i32,
    frequency_mhz: f32,
    /// 9 or 11 when the answer of register 0x00 is made of valid frames, else 0.
    frame_length: u8,
    chip_count: u8,
    chip_id: u16,
    /// Where its answers start in the dump's buffer, and their lengths (0 on timeout).
    start: usize,
    lengths: [u8; REGISTERS],
}

/// What a scan found, for the log.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ScanSummary {
    pub baud: u32,
    pub chip_count: u8,
    pub chip_id: u16,
    pub frame_length: u8,
    pub answered: usize,
}

/// The frames sent to the chips while it records, in a buffer the caller gives: each a header
/// (milliseconds since the dump started, baudrate, scans done, length) and its bytes.
pub struct TxLog {
    start_ms: u64,
    scan: u8,
    count: usize,
    dropped: usize,
    bytes: Box<[u8]>,
    length: usize,
}

const TX_HEADER: usize = 10;

/// A frame sent to the chips.
struct Frame<'a> {
    time_ms: u32,
    scan: u8,
    baud: u32,
    data: &'a [u8],
}

impl TxLog {
    pub fn new(start_ms: u64, bytes: Box<[u8]>) -> Self {
        Self {
            start_ms,
            scan: 0,
            count: 0,
            dropped: 0,
            bytes,
            length: 0,
        }
    }

    /// Keeps a frame sent at `now_ms` at `baud`; one too long or without room is only counted.
    pub fn record(&mut self, now_ms: u64, baud: u32, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let end = self.length + TX_HEADER + data.len();
        if data.len() > RX_MAX || end > self.bytes.len() {
            self.dropped += 1;
            return;
        }
        let time = now_ms
            .saturating_sub(self.start_ms)
            .min(u64::from(u32::MAX)) as u32;
        let record = &mut self.bytes[self.length..end];
        record[..4].copy_from_slice(&time.to_le_bytes());
        record[4..8].copy_from_slice(&baud.to_le_bytes());
        record[8] = self.scan;
        record[9] = data.len() as u8;
        record[TX_HEADER..].copy_from_slice(data);
        self.length = end;
        self.count += 1;
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// The frame at byte `at` of the log: time (ms), scans done before, baudrate, bytes, and where
    /// the next one starts.
    fn entry_at(&self, at: usize) -> Option<(Frame<'_>, usize)> {
        let bytes = &self.bytes[..self.length];
        let header = bytes.get(at..at + TX_HEADER)?;
        let length = usize::from(header[9]);
        let frame = Frame {
            time_ms: u32::from_le_bytes([header[0], header[1], header[2], header[3]]),
            baud: u32::from_le_bytes([header[4], header[5], header[6], header[7]]),
            scan: header[8],
            data: bytes.get(at + TX_HEADER..at + TX_HEADER + length)?,
        };
        Some((frame, at + TX_HEADER + length))
    }
}

/// A register dump: its scans' answers in one buffer the caller gives, each scan an equal part of
/// it, and the frames sent to the chips.
pub struct Dump {
    pub state: State,
    pub error: &'static str,
    header: Header,
    init_status: heapless::String<64>,
    init_chip_count: u8,
    scans: heapless::Vec<Scan, SCANS>,
    rx: Box<[u8]>,
    rx_length: usize,
    tx: Option<TxLog>,
}

impl Dump {
    pub fn new(header: Header, rx: Box<[u8]>, tx: TxLog) -> Self {
        Self {
            state: State::Running,
            error: "",
            header,
            init_status: heapless::String::new(),
            init_chip_count: 0,
            scans: heapless::Vec::new(),
            rx,
            rx_length: 0,
            tx: Some(tx),
        }
    }

    /// Bytes kept for one register's answer: each scan gets an equal part of the buffer.
    fn per_register(&self) -> usize {
        (self.rx.len() / (SCANS * REGISTERS)).min(RX_MAX)
    }

    pub fn scan_count(&self) -> usize {
        self.scans.len()
    }

    /// Starts a scan; false when there is no room for another.
    pub fn begin_scan(
        &mut self,
        stage: &'static str,
        pass: u8,
        baud: u32,
        core_voltage_mv: i32,
        frequency_mhz: f32,
    ) -> bool {
        let scan = Scan {
            stage,
            pass,
            baud,
            core_voltage_mv,
            frequency_mhz,
            frame_length: 0,
            chip_count: 0,
            chip_id: 0,
            start: self.rx_length,
            lengths: [0; REGISTERS],
        };
        self.scans.push(scan).is_ok()
    }

    /// The bytes to wait for in answer to a read of the running scan: those register 0x00 gave
    /// once they were valid frames.
    pub fn expected(&self) -> usize {
        match self.scans.last() {
            Some(scan) if scan.frame_length != 0 => usize::from(scan.lengths[0]).max(1),
            _ => RX_MAX,
        }
    }

    /// Keeps the answer to register `reg` of the running scan, the registers in order.
    pub fn record(&mut self, reg: u8, rx: &[u8]) {
        let keep = rx
            .len()
            .min(self.per_register())
            .min(self.rx.len() - self.rx_length);
        let Some(scan) = self.scans.last_mut() else {
            return;
        };
        self.rx[self.rx_length..self.rx_length + keep].copy_from_slice(&rx[..keep]);
        self.rx_length += keep;
        scan.lengths[usize::from(reg)] = keep as u8;
        if reg == 0 {
            scan.frame_length = frame_length(&rx[..keep]);
            if scan.frame_length != 0 {
                scan.chip_count = (keep / usize::from(scan.frame_length)) as u8;
                scan.chip_id = u16::from_be_bytes([rx[2], rx[3]]);
            }
        }
    }

    /// What the running scan found.
    pub fn summary(&self) -> Option<ScanSummary> {
        let scan = self.scans.last()?;
        Some(ScanSummary {
            baud: scan.baud,
            chip_count: scan.chip_count,
            chip_id: scan.chip_id,
            frame_length: scan.frame_length,
            answered: scan.lengths.iter().filter(|&&l| l > 0).count(),
        })
    }

    /// The frame log, to record the frames sent from now on; given back with `put_tx`.
    pub fn take_tx(&mut self) -> Option<TxLog> {
        let mut tx = self.tx.take()?;
        tx.scan = self.scans.len() as u8;
        Some(tx)
    }

    pub fn put_tx(&mut self, tx: TxLog) {
        self.tx = Some(tx);
    }

    /// How the chain's bring-up went: "ok" and the chips found, or why it failed.
    pub fn set_init(&mut self, status: &str, chips: u8) {
        self.init_status.clear();
        for c in status.chars() {
            if self.init_status.push(c).is_err() {
                break;
            }
        }
        self.init_chip_count = chips;
    }

    /// The document, a piece at a time.
    pub fn pieces(&self) -> Pieces<'_> {
        Pieces {
            dump: self,
            next: 0,
            tx_at: 0,
        }
    }

    /// The document's length in bytes.
    pub fn document_length(&self) -> usize {
        let mut piece = String::new();
        let mut length = 0;
        let mut pieces = self.pieces();
        while pieces.next_into(&mut piece) {
            length += piece.len();
            piece.clear();
        }
        length
    }
}

/// A JSON number of a measure, 0 when not finite.
struct Number(f32);

impl core::fmt::Display for Number {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        if self.0.is_finite() {
            write!(f, "{}", self.0)
        } else {
            f.write_str("0")
        }
    }
}

/// A JSON string of text that holds no quote, backslash nor control character but those it
/// drops.
struct Plain<'a>(&'a str);

impl core::fmt::Display for Plain<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.write_char('"')?;
        for c in self
            .0
            .chars()
            .filter(|&c| c != '"' && c != '\\' && !c.is_control())
        {
            f.write_char(c)?;
        }
        f.write_char('"')
    }
}

fn write_header(
    out: &mut String,
    header: &Header,
    state: State,
    error: &str,
    init_status: &str,
    init_chip_count: u8,
) {
    let _ = write!(
        out,
        "{{\"format\":1,\"status\":\"{}\",\"error\":{},\"firmware\":{}",
        state.as_str(),
        Plain(error),
        Plain(&header.firmware)
    );
    let _ = write!(
        out,
        ",\"boardVersion\":{},\"family\":{},\"asicModel\":{},\"asicCount\":{},\"voltageDomains\":{}",
        Plain(header.board_version),
        Plain(header.family),
        Plain(header.asic_model),
        header.asic_count,
        header.voltage_domains
    );
    let _ = write!(
        out,
        ",\"coreVoltage\":{},\"frequency\":{},\"initStatus\":{},\"initChipCount\":{},\"scans\":[",
        header.core_voltage,
        Number(header.frequency),
        Plain(init_status),
        init_chip_count
    );
}

fn write_hex(out: &mut String, data: &[u8]) {
    out.push('"');
    for b in data {
        let _ = write!(out, "{b:02x}");
    }
    out.push('"');
}

/// The pieces of a dump's document, in order.
pub struct Pieces<'a> {
    dump: &'a Dump,
    /// The next piece: the header, then each scan's head, registers and end, then the frames' head.
    next: usize,
    /// Where the next frame starts in the frame log.
    tx_at: usize,
}

impl Pieces<'_> {
    /// Appends the next piece to `out`; false once the document is whole.
    pub fn next_into(&mut self, out: &mut String) -> bool {
        let dump = self.dump;
        let per_scan = REGISTERS + 2;
        let scans = dump.scans.len();
        let frames_head = 1 + scans * per_scan;
        let i = self.next;
        if i == 0 {
            write_header(
                out,
                &dump.header,
                dump.state,
                dump.error,
                &dump.init_status,
                dump.init_chip_count,
            );
        } else if i < frames_head {
            let s = (i - 1) / per_scan;
            let part = (i - 1) % per_scan;
            let scan = &dump.scans[s];
            if part == 0 {
                let _ = write!(
                    out,
                    "{}{{\"stage\":{},\"pass\":{},\"baud\":{},\"coreVoltageActual\":{},\"frequencyActual\":{}\
                     ,\"frameLength\":{},\"chipCount\":{},\"chipId\":\"{:04x}\",\"rx\":[",
                    if s > 0 { "," } else { "" },
                    Plain(scan.stage),
                    scan.pass,
                    scan.baud,
                    scan.core_voltage_mv,
                    Number(scan.frequency_mhz),
                    scan.frame_length,
                    scan.chip_count,
                    scan.chip_id
                );
            } else if part <= REGISTERS {
                let reg = part - 1;
                let start = scan.start
                    + scan.lengths[..reg]
                        .iter()
                        .map(|&l| usize::from(l))
                        .sum::<usize>();
                let end = start + usize::from(scan.lengths[reg]);
                if reg > 0 {
                    out.push(',');
                }
                write_hex(
                    out,
                    dump.rx[..dump.rx_length]
                        .get(start..end)
                        .unwrap_or_default(),
                );
            } else {
                out.push_str("]}");
            }
        } else if i == frames_head {
            let dropped = dump.tx.as_ref().map_or(0, |tx| tx.dropped);
            let _ = write!(out, "],\"txDropped\":{dropped},\"tx\":[");
        } else {
            match dump.tx.as_ref().and_then(|tx| tx.entry_at(self.tx_at)) {
                Some((frame, next)) => {
                    let _ = write!(
                        out,
                        "{}{{\"time\":{},\"scan\":{},\"baud\":{},\"data\":",
                        if self.tx_at > 0 { "," } else { "" },
                        frame.time_ms,
                        frame.scan,
                        frame.baud
                    );
                    write_hex(out, frame.data);
                    out.push('}');
                    self.tx_at = next;
                }
                None => {
                    if self.next == usize::MAX {
                        return false;
                    }
                    out.push_str("]}");
                    self.next = usize::MAX;
                    return true;
                }
            }
            return true;
        }
        self.next += 1;
        true
    }
}

#[cfg(test)]
mod tests;
