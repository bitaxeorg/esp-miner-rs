//! The Logs page's Debug: a debug report, made and published once for each version of it
//! (`miner_core::debug::REPORT_VERSION`, version 1 the register dump), and started by that page's
//! button alone. The ASIC task makes the register dump (`asic::run_dump`), `publish_task` sends the
//! report to the debug server itself and keeps its version in the settings. Nothing of the report
//! stays on the device: not the dump once sent, not where the server keeps it.

use alloc::{boxed::Box, string::String};
use core::{
    cell::{Cell, RefCell},
    fmt::Write as _,
    sync::atomic::{AtomicBool, Ordering},
};

use embassy_net::Stack;
use embassy_sync::{
    blocking_mutex::{raw::CriticalSectionRawMutex, Mutex},
    signal::Signal,
};
use embassy_time::{with_timeout, Duration, Instant};
use embedded_io_async::{Read, Write};
use miner_core::{
    debug::{self as report, Server, REPORT_VERSION},
    regdump::{Dump, Header, TxLog, REGISTERS, RX_MAX, SCANS},
};

use crate::{autotune, board, power, selftest, settings, status, system, wlog};

/// The debug server, where anyone can read the reports. A build can name another with
/// `DEBUG_SERVER` (`http://10.0.2.2:8788`: a local one, from an emulator).
pub const SERVER_URL: &str = match option_env!("DEBUG_SERVER") {
    Some(url) => url,
    None => "https://esp-miner-rs-debug.nebula-miner.workers.dev",
};

/// Bytes kept for each register's answer: an 11-byte frame from each chip of the board, and one
/// more.
const PER_REGISTER: usize = {
    let bytes = 11 * (board::ASIC_COUNT as usize + 1);
    if bytes < RX_MAX {
        bytes
    } else {
        RX_MAX
    }
};
const RX_BYTES: usize = SCANS * REGISTERS * PER_REGISTER;
/// The frames sent while the chain is brought up.
const TX_BYTES: usize = 16 * 1024;
/// The socket's buffers, and what the report is written by.
const SOCKET_BUFFER: usize = 2048;
const CHUNK: usize = 1024;
/// The whole publication, connection included.
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(90);

/// Where the debug stands, for the Logs page.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    /// Asked for, until the ASIC task takes it.
    Asked,
    Dumping,
    Publishing,
    Published,
    Failed(&'static str),
}

static PHASE: Mutex<CriticalSectionRawMutex, Cell<Phase>> = Mutex::new(Cell::new(Phase::Idle));
static ASKED: AtomicBool = AtomicBool::new(false);
static DUMPED: Signal<CriticalSectionRawMutex, Box<Dump>> = Signal::new();

pub fn phase() -> Phase {
    PHASE.lock(Cell::get)
}

fn set_phase(phase: Phase) {
    PHASE.lock(|p| p.set(phase));
}

/// Whether a debug report is being made or published.
pub fn running() -> bool {
    matches!(phase(), Phase::Asked | Phase::Dumping | Phase::Publishing)
}

/// Why the debug may not start now, None when it may: the Logs page shows its button then.
pub fn refusal() -> Option<&'static str> {
    let published = settings::with(|s| s.debug_report);
    let (chips, connected) = status::with(|s| (s.asic_count, s.ipv4.is_some()));
    if !report::due(published) {
        Some("This device published this version of the debug report already")
    } else if !cfg!(feature = "tls") && Server::parse(SERVER_URL).is_none_or(|s| s.tls) {
        Some("This build cannot reach the debug server")
    } else if running() || phase() == Phase::Published {
        Some("A debug report is being made")
    } else if selftest::active() {
        Some("The self-test is running")
    } else if autotune::running() {
        Some("An auto-tune test is running")
    } else if !power::mining() || chips == 0 {
        Some("The chips are not mining")
    } else if !connected {
        Some("The device is not on the network")
    } else {
        None
    }
}

/// Starts the debug: the register dump at the ASIC task's next chain restart, asked for at once,
/// then its publication. Only the Logs page's button calls it.
pub fn start() -> Result<(), &'static str> {
    if let Some(reason) = refusal() {
        return Err(reason);
    }
    set_phase(Phase::Asked);
    ASKED.store(true, Ordering::Release);
    power::RESTART_CHAIN.signal(());
    Ok(())
}

/// Whether the register dump was asked for; the caller makes it.
pub fn take_dump_request() -> bool {
    let asked = ASKED.swap(false, Ordering::AcqRel);
    if asked {
        set_phase(Phase::Dumping);
    }
    asked
}

/// Drops a dump asked for that mining stopping leaves unmade.
pub fn drop_request() {
    if ASKED.swap(false, Ordering::AcqRel) {
        set_phase(Phase::Failed("mining stopped before the register dump"));
    }
}

/// The board, firmware and settings the register dump opens with.
pub fn header() -> Header {
    let (core_voltage, frequency) = settings::with(|s| (s.core_voltage, s.frequency));
    let mut firmware = heapless::String::new();
    let _ = write!(firmware, "esp-miner-rs {}", env!("CARGO_PKG_VERSION"));
    Header {
        firmware,
        board_version: env!("BOARD_VERSION"),
        family: env!("BOARD_NAME"),
        asic_model: board::ASIC_MODEL,
        asic_count: board::ASIC_COUNT,
        voltage_domains: board::VOLTAGE_DOMAINS as u8,
        core_voltage,
        frequency,
    }
}

/// A new register dump, its buffers in the PSRAM when the module has some; None without room.
pub fn new_dump() -> Option<Dump> {
    let rx = system::zeroed_bytes(RX_BYTES)?;
    let tx = system::zeroed_bytes(TX_BYTES)?;
    let frames = TxLog::new(Instant::now().as_millis(), tx);
    Some(Dump::new(header(), rx, frames))
}

/// The register dump made, which `publish_task` publishes; or not made, and why.
pub fn dumped(dump: Result<Dump, &'static str>) {
    match dump {
        Ok(dump) => {
            set_phase(Phase::Publishing);
            DUMPED.signal(system::boxed_external(|| dump));
        }
        Err(reason) => set_phase(Phase::Failed(reason)),
    }
}

/// Publishes each register dump made as a debug report, then forgets it; a report published, its
/// version is kept in the settings.
#[embassy_executor::task]
pub async fn publish_task(stack: Stack<'static>) {
    loop {
        let dump = DUMPED.wait().await;
        // in PSRAM, its TLS session and the settings saved: the task's own future, in the
        // internal RAM, stays a few bytes, which the stack keeps
        Box::into_pin(system::boxed_external(|| publish_report(stack, dump))).await;
    }
}

/// Publishes the report of `dump`, then keeps its version in the settings.
async fn publish_report(stack: Stack<'static>, dump: Box<Dump>) {
    let outcome = match with_timeout(PUBLISH_TIMEOUT, publish(stack, &dump)).await {
        Ok(outcome) => outcome,
        Err(_) => Err("the debug server did not answer in time"),
    };
    drop(dump);
    match outcome {
        Ok(()) => {
            if settings::update(|s| s.debug_report = REPORT_VERSION)
                .await
                .is_err()
            {
                wlog!(Warn, "debug", "saving the debug report's version failed");
            }
            set_phase(Phase::Published);
            wlog!(
                Info,
                "debug",
                "debug report v{} published, anonymously",
                REPORT_VERSION
            );
        }
        Err(reason) => {
            set_phase(Phase::Failed(reason));
            wlog!(
                Warn,
                "debug",
                "the debug report was not published: {}",
                reason
            );
        }
    }
}

/// Posts the report of `dump` to the debug server.
async fn publish(stack: Stack<'static>, dump: &Dump) -> Result<(), &'static str> {
    const NO_MEMORY: &str = "no memory left for the connection";
    let server = Server::parse(SERVER_URL).ok_or("the debug server's address is wrong")?;
    let mut rx = system::zeroed_bytes(SOCKET_BUFFER).ok_or(NO_MEMORY)?;
    let mut tx = system::zeroed_bytes(SOCKET_BUFFER).ok_or(NO_MEMORY)?;
    wlog!(
        Info,
        "debug",
        "publishing the debug report to {}",
        server.host
    );
    let mut socket = crate::pool::open(stack, &mut rx, &mut tx, server.host, server.port)
        .await
        .map_err(|e| {
            wlog!(Warn, "debug", "{}: {}", server.host, e);
            if e.is_name_lookup() {
                "the debug server's name could not be resolved"
            } else {
                "the debug server could not be reached"
            }
        })?;
    let outcome = if server.tls {
        #[cfg(feature = "tls")]
        {
            use crate::pool::tls;
            let shared = RefCell::new(socket);
            let outcome = match system::zeroed_bytes(tls::BUFFERS) {
                Some(mut memory) => {
                    let mut buffers = tls::Buffers::new(Some(&mut memory));
                    match tls::open(&shared, &mut buffers, server.host, &tls::ROOTS).await {
                        Ok(mut stream) => exchange(&mut stream, &server, dump).await,
                        Err(_) => Err("the debug server's TLS failed"),
                    }
                }
                None => Err(NO_MEMORY),
            };
            socket = shared.into_inner();
            outcome
        }
        #[cfg(not(feature = "tls"))]
        Err("this build cannot reach the debug server")
    } else {
        exchange(&mut socket, &server, dump).await
    };
    socket.close();
    let _ = socket.flush().await;
    outcome
}

/// Sends the report over `connection` and reads the answer's status.
async fn exchange<C: Read + Write>(
    connection: &mut C,
    server: &Server<'_>,
    dump: &Dump,
) -> Result<(), &'static str> {
    const SEND: &str = "sending the report failed";
    let mut head = String::new();
    report::report_head(&mut head);
    let length = head.len() + dump.document_length() + report::REPORT_TAIL.len();
    let mut chunk = String::with_capacity(CHUNK + 512);
    report::request_head(server, length, &mut chunk);
    chunk.push_str(&head);
    let mut pieces = dump.pieces();
    while pieces.next_into(&mut chunk) {
        if chunk.len() >= CHUNK {
            connection
                .write_all(chunk.as_bytes())
                .await
                .map_err(|_| SEND)?;
            chunk.clear();
        }
    }
    chunk.push_str(report::REPORT_TAIL);
    connection
        .write_all(chunk.as_bytes())
        .await
        .map_err(|_| SEND)?;
    connection.flush().await.map_err(|_| SEND)?;
    // the status line
    let mut line = heapless::Vec::<u8, 64>::new();
    loop {
        let mut byte = [0u8];
        match connection.read(&mut byte).await {
            Ok(1) if byte[0] == b'\n' => break,
            Ok(1) => {
                let _ = line.push(byte[0]);
            }
            _ => return Err("the debug server did not answer"),
        }
    }
    match report::status_code(line.trim_ascii_end()) {
        Some(code) if (200..300).contains(&code) => Ok(()),
        Some(code) => {
            wlog!(Warn, "debug", "the debug server answered HTTP {}", code);
            Err(if code == 429 {
                "the debug server takes few reports at a time: try again later"
            } else {
                "the debug server refused the report"
            })
        }
        None => Err("the debug server's answer is not HTTP"),
    }
}
