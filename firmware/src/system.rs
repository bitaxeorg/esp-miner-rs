//! What the system reports besides mining: why it last started, its heap and PSRAM, and the
//! counters kept across restarts (total uptime and hashes).
//!
//! The counters live in RTC memory that a restart keeps (not a power cut), and in the settings
//! once an hour: after a restart the RTC copy is the latest, after a power cut the settings'.

use core::sync::atomic::{compiler_fence, AtomicBool, AtomicUsize, Ordering};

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

/// The longest panic message and location kept, and the backtrace frames kept.
const PANIC_TEXT_LEN: usize = 160;
const PANIC_FRAMES: usize = 12;

/// What a panic leaves in RTC memory, which a restart keeps, for the next start to report.
#[derive(Clone, Copy)]
#[repr(C)]
struct PanicRecord {
    mark: u32,
    message_len: u32,
    message: [u8; PANIC_TEXT_LEN],
    location_len: u32,
    location: [u8; PANIC_TEXT_LEN],
    frames: u32,
    pcs: [u32; PANIC_FRAMES],
    /// Panics met while this one was handled.
    nested: u32,
}

// SAFETY: only integers, valid for any bits; the mark tells a written record from noise.
unsafe impl esp_hal::Persistable for PanicRecord {}

/// Written last over the location and the backtrace; another mark than the one of records without
/// [`PanicRecord::nested`].
const PANIC_MARK: u32 = 0x5041_4e44;

#[esp_hal::ram(unstable(rtc_fast, persistent))]
static mut PANIC_RECORD: PanicRecord = PanicRecord {
    mark: 0,
    message_len: 0,
    message: [0; PANIC_TEXT_LEN],
    location_len: 0,
    location: [0; PANIC_TEXT_LEN],
    frames: 0,
    pcs: [0; PANIC_FRAMES],
    nested: 0,
};

/// A panic is being handled: another one meanwhile only counts.
static HANDLING: AtomicBool = AtomicBool::new(false);

/// This start follows a panic.
static RESTARTED_AFTER_PANIC: AtomicBool = AtomicBool::new(false);

/// A panic, as the next start reports it.
pub struct Panic {
    /// Empty when it could not be kept.
    pub message: heapless::String<PANIC_TEXT_LEN>,
    pub location: heapless::String<PANIC_TEXT_LEN>,
    pub pcs: heapless::Vec<u32, PANIC_FRAMES>,
    /// Panics met while it was handled.
    pub nested: u32,
}

/// Writes into a fixed buffer, dropping what does not fit: a panic must not allocate.
struct Truncating<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl core::fmt::Write for Truncating<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for c in s.chars() {
            let mut utf8 = [0; 4];
            let bytes = c.encode_utf8(&mut utf8).as_bytes();
            if self.len + bytes.len() > self.buf.len() {
                break;
            }
            self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
            self.len += bytes.len();
        }
        Ok(())
    }
}

fn truncated(buf: &mut [u8], args: core::fmt::Arguments) -> u32 {
    let mut out = Truncating { buf, len: 0 };
    let _ = core::fmt::write(&mut out, args);
    out.len as u32
}

/// Keeps a panic's location, backtrace and message for the next start, logs it, and restarts the
/// chip. Written in that order, straight into the RTC memory: formatting the message runs the
/// panic's own arguments, and with the stack used up or the panic's data overwritten it can fault
/// in turn; that second panic then only counts, and the record keeps what it holds of the first.
pub fn restart_after_panic(info: &core::panic::PanicInfo) -> ! {
    let record = core::ptr::addr_of_mut!(PANIC_RECORD);
    if HANDLING.swap(true, Ordering::Relaxed) {
        // SAFETY: nothing else runs while a panic is handled; the record is read once at boot
        unsafe {
            let nested = core::ptr::addr_of_mut!((*record).nested);
            nested.write_volatile(nested.read_volatile().saturating_add(1));
            core::ptr::addr_of_mut!((*record).mark).write_volatile(PANIC_MARK);
        }
        esp_hal::system::software_reset()
    }
    let backtrace = esp_backtrace::Backtrace::capture();
    // SAFETY: as above
    unsafe {
        core::ptr::addr_of_mut!((*record).mark).write_volatile(0);
        compiler_fence(Ordering::SeqCst);
        (*record).message_len = 0;
        (*record).nested = 0;
        (*record).location_len = 0;
        if let Some(l) = info.location() {
            (*record).location_len = truncated(
                &mut (*record).location,
                format_args!("{}:{}", l.file(), l.line()),
            );
        }
        (*record).frames = 0;
        for (i, frame) in backtrace.frames().iter().take(PANIC_FRAMES).enumerate() {
            (*record).pcs[i] = frame.program_counter() as u32;
            (*record).frames = i as u32 + 1;
        }
        compiler_fence(Ordering::SeqCst);
        core::ptr::addr_of_mut!((*record).mark).write_volatile(PANIC_MARK);
        compiler_fence(Ordering::SeqCst);
    }
    defmt::error!("panic: {}", defmt::Display2Format(info));
    // SAFETY: as above
    unsafe {
        let pcs = &(&(*record).pcs)[..(*record).frames as usize];
        for pc in pcs {
            defmt::error!("{=u32:#010x}", *pc);
        }
        let len = truncated(&mut (*record).message, format_args!("{}", info.message()));
        compiler_fence(Ordering::SeqCst);
        core::ptr::addr_of_mut!((*record).message_len).write_volatile(len);
    }
    esp_hal::system::software_reset()
}

/// Takes what [`restart_after_panic`] kept, once at boot: the panic this start follows, if any.
pub fn take_panic() -> Option<Panic> {
    // SAFETY: see `restart_after_panic`
    let record = unsafe {
        let record = core::ptr::addr_of!(PANIC_RECORD).read_volatile();
        core::ptr::addr_of_mut!(PANIC_RECORD.mark).write_volatile(0);
        record
    };
    if record.mark != PANIC_MARK {
        return None;
    }
    RESTARTED_AFTER_PANIC.store(true, Ordering::Relaxed);
    let text = |bytes: &[u8], len: u32| {
        let bytes = &bytes[..(len as usize).min(bytes.len())];
        let mut s = heapless::String::new();
        let _ = s.push_str(core::str::from_utf8(bytes).unwrap_or("?"));
        s
    };
    Some(Panic {
        message: text(&record.message, record.message_len),
        location: text(&record.location, record.location_len),
        pcs: record.pcs[..(record.frames as usize).min(PANIC_FRAMES)]
            .iter()
            .copied()
            .collect(),
        nested: record.nested,
    })
}

static PSRAM_SIZE: AtomicUsize = AtomicUsize::new(0);
static PSRAM_IN_USE: AtomicBool = AtomicBool::new(false);

/// The PSRAM the heap takes after its internal RAM, at most half of the module's: the Bluetooth
/// controller of the setup service leaves the internal RAM a few KiB, which a page of the web
/// interface or a change of the settings outgrows; the web connections' buffers take 72 KiB of
/// it, and a debug report's buffers up to some 750 KiB on six chips.
const PSRAM_HEAP: usize = 1024 * 1024;
/// The least PSRAM the heap takes, or none.
const PSRAM_HEAP_MIN: usize = 384 * 1024;
/// The PSRAM the heap took, 0 without PSRAM.
static PSRAM_HEAP_SIZE: AtomicUsize = AtomicUsize::new(0);

/// Whether the heap has a PSRAM part.
pub fn psram_heap() -> bool {
    PSRAM_HEAP_SIZE.load(Ordering::Relaxed) > 0
}

/// Gives the heap the start of `psram`, tried after the internal RAM; returns the rest.
pub fn add_psram_heap(psram: Option<&'static mut [u8]>) -> Option<&'static mut [u8]> {
    let memory = psram?;
    let size = PSRAM_HEAP.min((memory.len() / 2) & !0xFFF);
    if size < PSRAM_HEAP_MIN {
        return Some(memory);
    }
    let (heap, rest) = memory.split_at_mut(size);
    // SAFETY: borrowed for the program's life and given to the heap alone; the internal regions
    // were added before, so allocations without capabilities try them first
    unsafe {
        esp_alloc::HEAP.add_region(esp_alloc::HeapRegion::new(
            heap.as_mut_ptr(),
            heap.len(),
            esp_alloc::MemoryCapability::External.into(),
        ))
    };
    PSRAM_HEAP_SIZE.store(size, Ordering::Relaxed);
    Some(rest)
}

/// What `make` returns, on the heap: in the PSRAM's part of it when there is one, for the large
/// buffers the internal RAM should not hold.
pub fn boxed_external<T>(make: impl FnOnce() -> T) -> alloc::boxed::Box<T> {
    let layout = core::alloc::Layout::new::<T>();
    // SAFETY: the layout of a sized `T`
    let ptr = unsafe { esp_alloc::HEAP.alloc_caps(external(), layout) } as *mut T;
    if ptr.is_null() {
        return alloc::boxed::Box::new(make());
    }
    // SAFETY: allocated above for a `T` by the global allocator, which frees it from any region
    unsafe {
        ptr.write(make());
        alloc::boxed::Box::from_raw(ptr)
    }
}

/// `length` copies of `value` on the heap, in the PSRAM's part of it when there is one. Made in
/// place, never on the stack.
pub fn boxed_slice_external<T: Copy>(length: usize, value: T) -> alloc::boxed::Box<[T]> {
    let Ok(layout) = core::alloc::Layout::array::<T>(length) else {
        return alloc::vec![value; length].into_boxed_slice();
    };
    if layout.size() == 0 {
        return alloc::vec![value; length].into_boxed_slice();
    }
    // SAFETY: a layout of a non-zero size
    let ptr = unsafe { esp_alloc::HEAP.alloc_caps(external(), layout) } as *mut T;
    if ptr.is_null() {
        return alloc::vec![value; length].into_boxed_slice();
    }
    // SAFETY: `length` elements allocated above by the global allocator, which frees them from
    // any region with the same layout, each written before the slice is made
    unsafe {
        for i in 0..length {
            ptr.add(i).write(value);
        }
        alloc::boxed::Box::from_raw(core::ptr::slice_from_raw_parts_mut(ptr, length))
    }
}

/// `length` zeroed bytes on the heap, in the PSRAM's part of it when there is one; None without
/// room. Made in place, never on the stack.
pub fn zeroed_bytes(length: usize) -> Option<alloc::boxed::Box<[u8]>> {
    zeroed(length, true)
}

/// `length` zeroed bytes in the heap's PSRAM part alone; None without room there.
pub fn zeroed_external_bytes(length: usize) -> Option<alloc::boxed::Box<[u8]>> {
    zeroed(length, false)
}

/// An empty string with room for `capacity` bytes, in the PSRAM's part of the heap when there is
/// one: for a large document, which does not grow past it.
pub fn string_external(capacity: usize) -> alloc::string::String {
    let mut bytes = zeroed_bytes(capacity).map_or_else(alloc::vec::Vec::new, Into::into);
    bytes.clear();
    alloc::string::String::from_utf8(bytes).unwrap_or_default()
}

/// The free bytes of the heap's PSRAM part.
pub fn free_external_heap() -> usize {
    esp_alloc::HEAP.free_caps(external())
}

fn zeroed(length: usize, internal: bool) -> Option<alloc::boxed::Box<[u8]>> {
    let layout = core::alloc::Layout::array::<u8>(length).ok()?;
    if layout.size() == 0 {
        return None;
    }
    // SAFETY: a layout of a non-zero size
    let mut ptr = unsafe { esp_alloc::HEAP.alloc_caps(external(), layout) };
    if ptr.is_null() && internal {
        // SAFETY: as above
        ptr = unsafe { alloc::alloc::alloc(layout) };
    }
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `length` bytes allocated above by the global allocator, which frees them from any
    // region with the same layout, an array of bytes
    unsafe {
        ptr.write_bytes(0, length);
        Some(alloc::boxed::Box::from_raw(
            core::ptr::slice_from_raw_parts_mut(ptr, length),
        ))
    }
}

fn internal() -> Capabilities {
    esp_alloc::MemoryCapability::Internal.into()
}

fn external() -> Capabilities {
    esp_alloc::MemoryCapability::External.into()
}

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

/// PSRAM not in use, in bytes: the free part of the heap's, and the rest unless a DATUM session
/// holds it.
pub fn free_psram() -> usize {
    let heap_free = esp_alloc::HEAP.free_caps(external());
    if PSRAM_IN_USE.load(Ordering::Relaxed) {
        heap_free
    } else {
        psram_size() - (PSRAM_HEAP_SIZE.load(Ordering::Relaxed) - heap_free)
    }
}

/// The least internal heap free since the start, the allocations of [`largest_free_block`] left
/// out.
static MIN_FREE: AtomicUsize = AtomicUsize::new(usize::MAX);
static PROBING: AtomicBool = AtomicBool::new(false);

type Capabilities = esp_alloc::export::enumset::EnumSet<esp_alloc::MemoryCapability>;

/// Called by the allocator after each allocation.
#[unsafe(no_mangle)]
fn _esp_alloc_alloc(heap: &esp_alloc::EspHeap, _caps: Capabilities, ptr: usize, _size: usize) {
    if ptr != 0 && !PROBING.load(Ordering::Relaxed) {
        MIN_FREE.fetch_min(heap.free_caps(internal()), Ordering::Relaxed);
    }
}

/// Called by the allocator before each deallocation.
#[unsafe(no_mangle)]
fn _esp_alloc_dealloc(_heap: &esp_alloc::EspHeap, _ptr: usize, _size: usize) {}

/// The largest block the internal heap can give at once: the largest allocation that succeeds,
/// found by halving (to 32 bytes) with interrupts off, so nothing else allocates meanwhile.
pub fn largest_free_block() -> usize {
    critical_section::with(|_| {
        PROBING.store(true, Ordering::Relaxed);
        let (mut fits, mut too_big) = (0usize, esp_alloc::HEAP.free_caps(internal()) + 1);
        while too_big - fits > 32 {
            let size = (fits + too_big) / 2;
            let Ok(layout) = core::alloc::Layout::from_size_align(size, 4) else {
                break;
            };
            // SAFETY: a non-zero size; the block is given back at once
            let block = unsafe { esp_alloc::HEAP.alloc_caps(internal(), layout) };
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

/// The internal heap: free bytes now, and the fewest free since the start.
pub fn heap() -> (usize, usize) {
    let free = esp_alloc::HEAP.free_caps(internal());
    (free, MIN_FREE.load(Ordering::Relaxed).min(free))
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
