//! What the system reports besides mining: why it last started, its heap and PSRAM, and the
//! counters kept across restarts (total uptime and hashes).
//!
//! The counters live in RTC memory that a restart keeps (not a power cut), and in the settings
//! once an hour: after a restart the RTC copy is the latest, after a power cut the settings'.

use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use embassy_sync::blocking_mutex::{raw::CriticalSectionRawMutex, Mutex};
use embassy_time::Instant;
use esp_hal::rtc_cntl::SocResetReason;

/// Why the chip last started, as ESP-IDF words it.
pub fn reset_reason() -> &'static str {
    match esp_hal::system::reset_reason() {
        Some(SocResetReason::ChipPowerOn) => "Reset due to power-on event",
        Some(SocResetReason::CoreSw | SocResetReason::CpuSw)
            if RESTARTED_AFTER_PANIC.load(Ordering::Relaxed) =>
        {
            "Software reset due to exception/panic"
        }
        Some(SocResetReason::CoreSw | SocResetReason::CpuSw) => "Software reset via esp_restart",
        Some(SocResetReason::CoreDeepSleep) => "Reset after exiting deep sleep mode",
        Some(SocResetReason::CoreMwdt0) => "Reset due to task watchdog",
        Some(SocResetReason::CoreMwdt1) => "Reset (software or hardware) due to interrupt watchdog",
        Some(
            SocResetReason::CoreRtcWdt
            | SocResetReason::CpuMwdt0
            | SocResetReason::CpuMwdt1
            | SocResetReason::CpuRtcWdt
            | SocResetReason::SysRtcWdt
            | SocResetReason::SysSuperWdt,
        ) => "Reset due to other watchdogs",
        Some(SocResetReason::SysBrownOut) => "Brownout reset (software or hardware)",
        Some(SocResetReason::CoreEfuseCrc) => "Reset due to efuse error",
        Some(SocResetReason::CoreUsbUart) => "Reset by USB peripheral",
        Some(SocResetReason::CoreUsbJtag) => "Reset by JTAG",
        Some(SocResetReason::CorePwrGlitch | SocResetReason::SysClkGlitch) => {
            "Reset due to power glitch detected"
        }
        None => "Reset reason can not be determined",
    }
}

/// Left in RTC memory by [`restart_after_panic`], which a restart keeps.
const PANIC_MARK: u32 = 0x5041_4e43;

#[esp_hal::ram(unstable(rtc_fast, persistent))]
static mut RESTART_MARK: u32 = 0;

/// This start follows a panic.
static RESTARTED_AFTER_PANIC: AtomicBool = AtomicBool::new(false);

/// Restarts the chip after a panic, once its backtrace is logged, leaving a mark for the next
/// start to report.
pub fn restart_after_panic() -> ! {
    // SAFETY: written here and read once at boot, never concurrently (nothing runs after this)
    unsafe { core::ptr::addr_of_mut!(RESTART_MARK).write_volatile(PANIC_MARK) };
    esp_hal::system::software_reset()
}

/// Takes the mark of [`restart_after_panic`], once at boot. Returns whether this start follows a
/// panic.
pub fn take_panic_mark() -> bool {
    // SAFETY: see `restart_after_panic`
    let marked = unsafe {
        let marked = core::ptr::addr_of!(RESTART_MARK).read_volatile() == PANIC_MARK;
        core::ptr::addr_of_mut!(RESTART_MARK).write_volatile(0);
        marked
    };
    RESTARTED_AFTER_PANIC.store(marked, Ordering::Relaxed);
    marked
}

static PSRAM_SIZE: AtomicUsize = AtomicUsize::new(0);
static PSRAM_IN_USE: AtomicBool = AtomicBool::new(false);

/// The PSRAM found at boot, in bytes (0 without).
pub fn set_psram_size(size: usize) {
    PSRAM_SIZE.store(size, Ordering::Relaxed);
}

pub fn psram_size() -> usize {
    PSRAM_SIZE.load(Ordering::Relaxed)
}

/// A DATUM session holds the PSRAM.
pub fn set_psram_in_use(in_use: bool) {
    PSRAM_IN_USE.store(in_use, Ordering::Relaxed);
}

/// PSRAM not in use, in bytes.
pub fn free_psram() -> usize {
    if PSRAM_IN_USE.load(Ordering::Relaxed) {
        0
    } else {
        psram_size()
    }
}

/// The most heap in use since the start, the allocations of [`largest_free_block`] left out.
static PEAK_USED: AtomicUsize = AtomicUsize::new(0);
static PROBING: AtomicBool = AtomicBool::new(false);

type Capabilities = esp_alloc::export::enumset::EnumSet<esp_alloc::MemoryCapability>;

/// Called by the allocator after each allocation.
#[unsafe(no_mangle)]
fn _esp_alloc_alloc(heap: &esp_alloc::EspHeap, _caps: Capabilities, ptr: usize, _size: usize) {
    if ptr != 0 && !PROBING.load(Ordering::Relaxed) {
        PEAK_USED.fetch_max(heap.used(), Ordering::Relaxed);
    }
}

/// Called by the allocator before each deallocation.
#[unsafe(no_mangle)]
fn _esp_alloc_dealloc(_heap: &esp_alloc::EspHeap, _ptr: usize, _size: usize) {}

/// The largest block the heap can give at once: the largest allocation that succeeds, found by
/// halving (to 32 bytes) with interrupts off, so nothing else allocates meanwhile.
pub fn largest_free_block() -> usize {
    critical_section::with(|_| {
        PROBING.store(true, Ordering::Relaxed);
        let (mut fits, mut too_big) = (0usize, esp_alloc::HEAP.free() + 1);
        while too_big - fits > 32 {
            let size = (fits + too_big) / 2;
            let Ok(layout) = core::alloc::Layout::from_size_align(size, 4) else {
                break;
            };
            // SAFETY: a non-zero size; the block is given back at once
            let block = unsafe { esp_alloc::HEAP.alloc_caps(Capabilities::empty(), layout) };
            if block.is_null() {
                too_big = size;
            } else {
                // SAFETY: allocated just above with this layout
                unsafe { core::alloc::GlobalAlloc::dealloc(&esp_alloc::HEAP, block, layout) };
                fits = size;
            }
        }
        PROBING.store(false, Ordering::Relaxed);
        fits
    })
}

/// The heap: free bytes now, and the fewest free since the start.
pub fn heap() -> (usize, usize) {
    let stats = esp_alloc::HEAP.stats();
    let peak = PEAK_USED.load(Ordering::Relaxed).max(stats.current_usage);
    (stats.size - stats.current_usage, stats.size - peak)
}

/// The counters a restart keeps.
#[derive(Clone, Copy)]
#[repr(C)]
struct Kept {
    uptime_s: u64,
    hashes_hi: u64,
    hashes_lo: u64,
    sentinel: u64,
}

// SAFETY: only integers, valid for any bits; the sentinel tells written counters from noise.
unsafe impl esp_hal::Persistable for Kept {}

const SENTINEL: u64 = 0x4c4f_4732_6b65_7074;

#[esp_hal::ram(unstable(rtc_fast, persistent))]
static mut KEPT: Kept = Kept {
    uptime_s: 0,
    hashes_hi: 0,
    hashes_lo: 0,
    sentinel: 0,
};

/// The counters at this start: uptime (s) and hashes before it, and the clock then (s).
static BASE: Mutex<CriticalSectionRawMutex, core::cell::Cell<(u64, f64, u64)>> =
    Mutex::new(core::cell::Cell::new((0, 0.0, 0)));

const TWO_64: f64 = 18_446_744_073_709_551_616.0;

fn hashes_of(hi: u64, lo: u64) -> f64 {
    hi as f64 * TWO_64 + lo as f64
}

fn split_hashes(hashes: f64) -> (u64, u64) {
    let hi = (hashes / TWO_64) as u64;
    let lo = (hashes - hi as f64 * TWO_64).max(0.0) as u64;
    (hi, lo)
}

fn read_kept() -> Kept {
    // SAFETY: read and written by this module's functions only, never concurrently (the
    // counters are taken at boot, then written by the statistics task alone)
    unsafe { core::ptr::addr_of!(KEPT).read_volatile() }
}

/// Takes the counters at boot: the ones a restart kept, else the saved ones.
pub fn init_totals(saved_uptime_s: u64, saved_hashes_hi: u64, saved_hashes_lo: u64) {
    let kept = read_kept();
    let base = if kept.sentinel == SENTINEL {
        (kept.uptime_s, hashes_of(kept.hashes_hi, kept.hashes_lo))
    } else {
        (saved_uptime_s, hashes_of(saved_hashes_hi, saved_hashes_lo))
    };
    BASE.lock(|b| b.set((base.0, base.1, Instant::now().as_secs())));
}

/// Uptime across restarts, in seconds.
pub fn total_uptime() -> u64 {
    let (uptime, _, clock) = BASE.lock(|b| b.get());
    uptime + Instant::now().as_secs().saturating_sub(clock)
}

/// Hashes across restarts, from those of this session.
pub fn total_hashes(session: f64) -> f64 {
    BASE.lock(|b| b.get().1) + session
}

/// The counters to save: uptime, hashes high and low 64 bits.
pub fn totals(session_hashes: f64) -> (u64, u64, u64) {
    let (hi, lo) = split_hashes(total_hashes(session_hashes));
    (total_uptime(), hi, lo)
}

/// Writes the counters where a restart keeps them.
pub fn keep_totals(session_hashes: f64) {
    let (uptime_s, hashes_hi, hashes_lo) = totals(session_hashes);
    let kept = Kept {
        uptime_s,
        hashes_hi,
        hashes_lo,
        sentinel: SENTINEL,
    };
    // SAFETY: see `read_kept`
    unsafe { core::ptr::addr_of_mut!(KEPT).write_volatile(kept) };
}
