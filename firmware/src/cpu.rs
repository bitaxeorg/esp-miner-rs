//! CPU usage: the share of time the executor spends polling its tasks, measured with its trace
//! hooks and taken every second. The radio driver's own threads are not counted.

use core::sync::atomic::{AtomicU32, Ordering};

use embassy_time::Instant;

/// When the executor started polling (µs, 0 when idle), and the polling time so far (µs).
static BUSY_SINCE: AtomicU32 = AtomicU32::new(0);
static BUSY_US: AtomicU32 = AtomicU32::new(0);
/// The last measurement: when (µs), the polling time then (µs), the usage (% × 100).
static LAST_AT: AtomicU32 = AtomicU32::new(0);
static LAST_BUSY: AtomicU32 = AtomicU32::new(0);
static USAGE: AtomicU32 = AtomicU32::new(0);

fn now_us() -> u32 {
    Instant::now().as_micros() as u32
}

/// Measures the usage since the last call.
pub fn sample() {
    let now = now_us();
    let mut busy = BUSY_US.load(Ordering::Relaxed);
    // a polling still going on counts up to now
    let since = BUSY_SINCE.load(Ordering::Relaxed);
    if since != 0 {
        busy = busy.wrapping_add(now.wrapping_sub(since));
    }
    let elapsed = now.wrapping_sub(LAST_AT.swap(now, Ordering::Relaxed));
    let busy_delta = busy.wrapping_sub(LAST_BUSY.swap(busy, Ordering::Relaxed));
    if elapsed > 0 {
        let usage = (u64::from(busy_delta.min(elapsed)) * 10_000 / u64::from(elapsed)) as u32;
        USAGE.store(usage, Ordering::Relaxed);
    }
}

/// CPU usage over the last second, in %.
pub fn usage() -> f32 {
    USAGE.load(Ordering::Relaxed) as f32 / 100.0
}

#[unsafe(no_mangle)]
fn _embassy_trace_poll_start(_executor_id: u32) {
    BUSY_SINCE.store(now_us().max(1), Ordering::Relaxed);
}

#[unsafe(no_mangle)]
fn _embassy_trace_executor_idle(_executor_id: u32) {
    let since = BUSY_SINCE.swap(0, Ordering::Relaxed);
    if since != 0 {
        BUSY_US.fetch_add(now_us().wrapping_sub(since), Ordering::Relaxed);
    }
}

#[unsafe(no_mangle)]
fn _embassy_trace_task_new(_executor_id: u32, _task_id: u32) {}

#[unsafe(no_mangle)]
fn _embassy_trace_task_end(_executor_id: u32, _task_id: u32) {}

#[unsafe(no_mangle)]
fn _embassy_trace_task_exec_begin(_executor_id: u32, _task_id: u32) {}

#[unsafe(no_mangle)]
fn _embassy_trace_task_exec_end(_executor_id: u32, _task_id: u32) {}

#[unsafe(no_mangle)]
fn _embassy_trace_task_ready_begin(_executor_id: u32, _task_id: u32) {}
