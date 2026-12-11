//! Lab commands for the ASIC chain (build feature `lab`, never in a release): a script of register
//! and core register reads and writes, posted to `POST /api/lab/chain` and run by the ASIC task
//! between two turns of its mining loop, its output answered as text.
//!
//! One command a line; a number is hexadecimal with `0x`, else decimal; `*` for every chip or
//! every core:
//! - `w CHIP REG VALUE`: write a chip register.
//! - `r CHIP REG`: read a chip register.
//! - `cw CHIP CORE REG VALUE`: write a core register (8 bits).
//! - `cr CHIP CORE REG [DATA]`: read a core register, `DATA` in the read's value field.
//! - `clk CHIP`: each core's hash clock.
//! - `adc CHIP CHANNEL`: a supply voltage of the chip, in mV.
//! - `sleep MS`.
//!
//! The core reads open the chips' core read gate and close it after.

use alloc::string::String;
use core::sync::atomic::{AtomicBool, Ordering};

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embassy_time::{with_timeout, Duration};

static SCRIPT: Signal<CriticalSectionRawMutex, String> = Signal::new();
static ANSWER: Signal<CriticalSectionRawMutex, String> = Signal::new();
static BUSY: AtomicBool = AtomicBool::new(false);

/// The longest a script may wait for the ASIC task and run.
const TIMEOUT: Duration = Duration::from_secs(120);

/// Has the ASIC task run `script`, and returns its output.
pub async fn run(script: String) -> Result<String, &'static str> {
    if BUSY.swap(true, Ordering::AcqRel) {
        return Err("a lab script is already running\n");
    }
    ANSWER.reset();
    SCRIPT.signal(script);
    let answer = with_timeout(TIMEOUT, ANSWER.wait()).await;
    SCRIPT.reset();
    BUSY.store(false, Ordering::Release);
    answer.map_err(|_| "no answer from the ASIC task: are the chips mining?\n")
}

/// The script asked for, which the ASIC task runs.
pub fn take() -> Option<String> {
    SCRIPT.try_take()
}

/// The output of the script the ASIC task took.
pub fn answer(output: String) {
    ANSWER.signal(output);
}

/// A number of a script: hexadecimal with `0x`, else decimal.
pub fn number(s: &str) -> Option<u32> {
    match s.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => s.parse().ok(),
    }
}
