//! Firmware images: the app partitions and what they hold, the running image's checksum, updates
//! written to the next OTA partition, and the choice of the partition to boot.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use bitcoin_hashes::{sha256, HashEngine};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
use esp_bootloader_esp_idf::{
    ota::OtaImageState,
    ota_updater::OtaUpdater,
    partitions::{
        read_partition_table, AppPartitionSubType, PartitionEntry, PartitionTable, PartitionType,
        PARTITION_TABLE_MAX_LEN,
    },
};
use heapless::{String, Vec};
use picoserve::io::Read;

use crate::{flash, wlog};

/// First byte of an ESP image, and magic word of its application descriptor.
const IMAGE_MAGIC: u8 = 0xE9;
const APP_DESC_MAGIC: u32 = 0xABCD_5432;
/// The descriptor follows the 24-byte image header and the 8-byte first segment header.
const APP_DESC_OFFSET: u32 = 32;
const SECTOR: usize = 4096;

pub struct Partition {
    pub label: String<16>,
    pub current: bool,
    pub factory: bool,
    /// From the image's application descriptor, when the partition holds an image.
    pub version: Option<String<32>>,
    pub compile_date: Option<String<16>>,
    pub compile_time: Option<String<16>>,
    /// Image size over partition size (%).
    pub usage_percent: Option<u8>,
}

#[derive(Clone)]
pub struct Checksum {
    pub partition: String<16>,
    pub version: String<32>,
    pub size: u32,
    /// Lowercase hex.
    pub sha256: String<64>,
}

fn c_string<const N: usize>(bytes: &[u8]) -> String<N> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let mut s = String::new();
    for c in core::str::from_utf8(&bytes[..end]).unwrap_or("").chars() {
        if s.push(c).is_err() {
            break;
        }
    }
    s
}

/// Size of the image at `offset`: header, segments, checksum padding and the appended hash.
fn image_size<F: ReadNorFlash>(storage: &mut F, offset: u32, limit: u32) -> Option<u32> {
    let mut header = [0u8; 24];
    storage.read(offset, &mut header).ok()?;
    if header[0] != IMAGE_MAGIC {
        return None;
    }
    let segments = header[1];
    let hash_appended = header[23] == 1;
    let mut position = 24u32;
    for _ in 0..segments {
        let mut segment = [0u8; 8];
        storage.read(offset + position, &mut segment).ok()?;
        let len = u32::from_le_bytes([segment[4], segment[5], segment[6], segment[7]]);
        position = position.checked_add(8 + len)?;
        if position > limit {
            return None;
        }
    }
    // checksum byte at the end of the next 16-byte boundary
    let mut size = (position + 16) & !15;
    if hash_appended {
        size += 32;
    }
    (size <= limit).then_some(size)
}

fn describe(
    storage: &mut flash::Storage,
    entry: &PartitionEntry,
    booted: Option<u32>,
) -> Partition {
    let mut desc = [0u8; 256];
    let has_desc = embedded_storage::nor_flash::ReadNorFlash::read(
        storage,
        entry.offset() + APP_DESC_OFFSET,
        &mut desc,
    )
    .is_ok()
        && u32::from_le_bytes([desc[0], desc[1], desc[2], desc[3]]) == APP_DESC_MAGIC
        && image_size(storage, entry.offset(), entry.len()).is_some();
    let size = has_desc
        .then(|| image_size(storage, entry.offset(), entry.len()))
        .flatten();
    Partition {
        label: c_string(entry.label_as_str().as_bytes()),
        current: booted == Some(entry.offset()),
        factory: matches!(
            entry.partition_type(),
            PartitionType::App(AppPartitionSubType::Factory)
        ),
        version: has_desc.then(|| c_string(&desc[16..48])),
        compile_time: has_desc.then(|| c_string(&desc[80..96])),
        compile_date: has_desc.then(|| c_string(&desc[96..112])),
        usage_percent: size.map(|s| (u64::from(s) * 100 / u64::from(entry.len().max(1))) as u8),
    }
}

/// The app partitions, in table order.
pub async fn partitions() -> Vec<Partition, 4> {
    let mut list = Vec::new();
    let mut guard = flash::lock().await;
    let Some(storage) = guard.as_mut() else {
        return list;
    };
    let mut buffer = [0; PARTITION_TABLE_MAX_LEN];
    let (booted, entries) = {
        let Ok(table) = read_partition_table(storage.raw(), &mut buffer) else {
            return list;
        };
        let booted = booted(&table).map(|p| p.offset());
        let entries: Vec<PartitionEntry, 8> = table
            .iter()
            .filter(|e| matches!(e.partition_type(), PartitionType::App(_)))
            .take(8)
            .collect();
        (booted, entries)
    };
    for entry in &entries {
        let _ = list.push(describe(storage, entry, booted));
    }
    list
}

/// The running image's checksum, once computed: the image does not change while it runs.
static CHECKSUM: embassy_sync::blocking_mutex::Mutex<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    core::cell::RefCell<Option<Checksum>>,
> = embassy_sync::blocking_mutex::Mutex::new(core::cell::RefCell::new(None));

/// The SHA-256 of the running image (computed once: about 2 s for 4 MB).
pub async fn checksum() -> Option<Checksum> {
    if let Some(known) = CHECKSUM.lock(|c| c.borrow().clone()) {
        return Some(known);
    }
    let computed = compute_checksum().await?;
    CHECKSUM.lock(|c| *c.borrow_mut() = Some(computed.clone()));
    Some(computed)
}

/// The running image's fingerprint, lowercase hex: the SHA-256 appended to it, which its builder
/// computed and the bootloader checks; the hash of the whole image when none is appended.
async fn fingerprint() -> Option<String<64>> {
    let appended = {
        let mut guard = flash::lock().await;
        let storage = guard.as_mut()?;
        let mut buffer = [0; PARTITION_TABLE_MAX_LEN];
        let table = read_partition_table(storage.raw(), &mut buffer).ok()?;
        let entry = booted(&table)?;
        let size = image_size(storage, entry.offset(), entry.len())?;
        let mut header = [0u8; 24];
        storage.read(entry.offset(), &mut header).ok()?;
        let mut hash = [0u8; 32];
        if header[23] == 1 {
            storage.read(entry.offset() + size - 32, &mut hash).ok()?;
            Some(hash)
        } else {
            None
        }
    };
    match appended {
        Some(hash) => {
            let mut hex = String::new();
            for b in hash {
                let _ = core::fmt::write(&mut hex, format_args!("{b:02x}"));
            }
            Some(hex)
        }
        None => checksum().await.map(|c| c.sha256),
    }
}

async fn compute_checksum() -> Option<Checksum> {
    let mut guard = flash::lock().await;
    let storage = guard.as_mut()?;
    let mut buffer = [0; PARTITION_TABLE_MAX_LEN];
    let table = read_partition_table(storage.raw(), &mut buffer).ok()?;
    let entry = booted(&table)?;
    let info = describe(storage, &entry, Some(entry.offset()));
    let size = image_size(storage, entry.offset(), entry.len())?;
    let mut engine = sha256::HashEngine::default();
    let mut chunk = [0u8; 1024];
    let mut done = 0;
    while done < size {
        let n = (size - done).min(chunk.len() as u32) as usize;
        embedded_storage::nor_flash::ReadNorFlash::read(
            storage,
            entry.offset() + done,
            &mut chunk[..n],
        )
        .ok()?;
        engine.input(&chunk[..n]);
        done += n as u32;
    }
    let hash = sha256::Hash::from_engine(engine);
    let mut hex = String::new();
    for b in hash.to_byte_array() {
        let _ = core::fmt::write(&mut hex, format_args!("{b:02x}"));
    }
    Some(Checksum {
        partition: info.label,
        version: info.version.unwrap_or_default(),
        size,
        sha256: hex,
    })
}

/// The partition the running image was booted from. The bootloader maps the image's first page at
/// the last entry of the flash data window, and the image's read-only data starts the window, so
/// its first entry maps that page too; the last entry may map PSRAM instead.
fn booted(table: &PartitionTable<'_>) -> Option<PartitionEntry> {
    if let Ok(Some(entry)) = table.booted_partition() {
        return Some(entry);
    }
    let first = esp_hal::flash::flash_mmu_drom_entries().start;
    let offset = esp_hal::flash::flash_mmu_entry_offset(first)?;
    table.iter().find(|entry| {
        matches!(entry.partition_type(), PartitionType::App(_)) && entry.offset() == offset
    })
}

/// After the firmware changed (another image than at the last start, also one flashed over USB),
/// the custom web interface is turned off: its pages may not match this firmware's API.
pub async fn check_firmware_change() {
    let Some(current) = fingerprint().await else {
        return;
    };
    let (last, custom) = crate::settings::with(|s| (s.last_firmware.clone(), s.use_custom_www));
    if last.as_str() == current.as_str() {
        return;
    }
    if custom {
        crate::wlog!(
            Info,
            "ota",
            "firmware changed: the custom web interface is turned off"
        );
    }
    let saved = crate::settings::update(|s| {
        s.use_custom_www = false;
        s.last_firmware = current.as_str().into();
    })
    .await;
    if saved.is_err() {
        defmt::warn!("saving the firmware fingerprint failed");
    }
}

/// Marks the running image as good, so that a bootloader with rollback keeps it.
pub async fn confirm() {
    let mut guard = flash::lock().await;
    let Some(storage) = guard.as_mut() else {
        return;
    };
    let mut buffer = [0; PARTITION_TABLE_MAX_LEN];
    if let Ok(mut updater) = OtaUpdater::new(storage.raw(), &mut buffer) {
        if matches!(
            updater.current_ota_state(),
            Ok(OtaImageState::New | OtaImageState::PendingVerify)
        ) {
            let _ = updater.set_current_ota_state(OtaImageState::Valid);
        }
    }
}

/// Where an image comes from.
#[derive(Clone, Copy)]
pub enum Source {
    /// The body of a request to the device.
    Upload,
    /// A file the device downloads itself.
    Download,
}

impl Source {
    /// What the update shows while the image comes.
    fn progress(self) -> &'static str {
        match self {
            Source::Upload => "Working",
            Source::Download => "Downloading",
        }
    }

    /// Why the update failed when the image stopped coming.
    fn read_error(self) -> &'static str {
        match self {
            Source::Upload => "Protocol Error",
            Source::Download => "Download interrupted",
        }
    }
}

/// How long a short press of the BOOT button opens updates, in seconds.
pub const UNLOCK_S: u32 = 120;
/// Why an update is refused while they are locked.
pub const LOCKED: &str = "Press the BOOT button to unlock OTA for 120 seconds";
/// Why a boot partition change is refused while updates are locked.
pub const ACTIVATION_LOCKED: &str =
    "Press the BOOT button to unlock firmware activation for 120 seconds";

/// Until when updates are open, in seconds since boot; 0 when they are not.
static UNLOCKED_UNTIL: AtomicU32 = AtomicU32::new(0);

fn now_s() -> u32 {
    embassy_time::Instant::now().as_secs() as u32
}

/// A short press of the BOOT button: updates open for [`UNLOCK_S`].
pub fn unlock_from_button() {
    UNLOCKED_UNTIL.store(now_s() + UNLOCK_S, Ordering::Relaxed);
    wlog!(Info, "ota", "updates unlocked for {} seconds", UNLOCK_S);
}

/// Closes updates at once (the button protection turned on).
pub fn lock() {
    UNLOCKED_UNTIL.store(0, Ordering::Relaxed);
}

/// Seconds before updates close again, 0 when they are closed.
pub fn unlock_remaining_s() -> u32 {
    UNLOCKED_UNTIL
        .load(Ordering::Relaxed)
        .saturating_sub(now_s())
}

/// Whether a firmware or web interface update, or a boot partition change, may start: the
/// button protection is off, or the BOOT button was pressed in the last [`UNLOCK_S`] seconds.
pub fn update_allowed() -> bool {
    !crate::settings::with(|s| s.ota_button_required) || unlock_remaining_s() > 0
}

/// Whether an image is being written.
pub fn updating() -> bool {
    UPDATING.load(Ordering::Acquire)
}

/// Shows that a firmware update starts, before its image comes.
pub fn begin() {
    update_file(FIRMWARE_FILE);
    update_state("Starting...", 0, false);
}

/// Shows that a firmware update failed, and why.
pub fn failed(reason: &str) {
    update_state(reason, 0, true);
}

/// Writes the image read from `body` to the next OTA partition and makes it the one to boot.
pub async fn update<R: Read>(body: &mut R, total: usize) -> Result<(), &'static str> {
    install(body, total, Source::Upload).await
}

/// Writes the image of `total` bytes read from `body`, which comes from `source`, to the next
/// OTA partition and makes it the one to boot.
pub async fn install<R: Read>(
    body: &mut R,
    total: usize,
    source: Source,
) -> Result<(), &'static str> {
    begin();
    let result = write_update(body, total, source).await;
    match result {
        Ok(()) => {
            update_state("Rebooting...", 100, false);
            // the new firmware's own web interface
            let _ = crate::settings::update(|s| s.use_custom_www = false).await;
        }
        Err(e) => update_state(e, 0, true),
    }
    result
}

/// The files an update takes, shown on the display.
const FIRMWARE_FILE: &str = "esp-miner-rs.bin";
const WWW_FILE: &str = "www.bin";

fn update_file(name: &'static str) {
    crate::status::update(|s| s.firmware_update_file = name);
}

/// Writes the body, a SPIFFS image of `total` bytes, to the `www` partition, and turns the
/// custom web interface on.
pub async fn update_www<R: Read>(body: &mut R, total: usize) -> Result<(), &'static str> {
    update_file(WWW_FILE);
    update_state("Starting...", 0, false);
    let result = write_www(body, total).await;
    match result {
        Ok(()) => {
            update_state("Rebooting...", 100, false);
            let _ = crate::settings::update(|s| s.use_custom_www = true).await;
        }
        Err(e) => update_state(e, 0, true),
    }
    result
}

async fn write_www<R: Read>(body: &mut R, total: usize) -> Result<(), &'static str> {
    let _updating = Updating::start()?;
    let region = flash::www_partition().ok_or("WWW partition not found")?;
    if total > region.size as usize {
        return Err("File provided is too large for device");
    }
    // erased in 64 KiB steps, the other tasks running in between
    const ERASE_STEP: u32 = 64 * 1024;
    for start in (0..region.size).step_by(ERASE_STEP as usize) {
        let end = (start + ERASE_STEP).min(region.size);
        {
            let mut guard = flash::lock().await;
            let storage = guard.as_mut().ok_or("Flash unavailable")?;
            storage
                .erase(region.offset + start, region.offset + end)
                .map_err(|_| "Write Error")?;
        }
        embassy_futures::yield_now().await;
    }
    let mut sector = alloc::vec![0xFFu8; SECTOR];
    let mut written = 0usize;
    loop {
        let mut filled = 0;
        while filled < SECTOR {
            let n = body
                .read(&mut sector[filled..])
                .await
                .map_err(|_| "Protocol Error")?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        if filled == 0 {
            break;
        }
        if written + filled > region.size as usize {
            return Err("File provided is too large for device");
        }
        sector[filled..].fill(0xFF);
        {
            let mut guard = flash::lock().await;
            let storage = guard.as_mut().ok_or("Flash unavailable")?;
            // into the sector erased above
            NorFlash::write(storage, region.offset + written as u32, &sector)
                .map_err(|_| "Write Error")?;
        }
        written += filled;
        if let Some(percent) = (written * 100).checked_div(total) {
            update_progress(Source::Upload, percent.min(100) as u8);
        }
        if filled < SECTOR {
            break;
        }
    }
    if written == 0 {
        return Err("Protocol Error");
    }
    wlog!(Info, "ota", "www partition written: {} bytes", written);
    Ok(())
}

/// Shows the state of the update and how much of its image came (%) on the display and in the
/// API; the state of a failed one for a while.
fn update_state(state: &str, percent: u8, failed: bool) {
    let until = if failed {
        embassy_time::Instant::now().as_millis() + FAILED_UPDATE_SHOWN_MS
    } else {
        0
    };
    crate::status::update(|s| {
        let mut text = heapless::String::new();
        crate::status::set_str(&mut text, state);
        s.firmware_update = Some(text);
        s.firmware_update_until_ms = until;
        s.firmware_update_percent = percent;
    });
}

/// Shows how much of the image came.
fn update_progress(source: Source, percent: u8) {
    let mut state = heapless::String::<24>::new();
    let _ = core::fmt::write(
        &mut state,
        format_args!("{} ({percent}%)", source.progress()),
    );
    update_state(&state, percent, false);
}

/// How long the display shows that an update failed (ms).
const FAILED_UPDATE_SHOWN_MS: u64 = 10_000;

/// One update at a time: the flash lock is taken for each sector, not for the whole upload.
static UPDATING: AtomicBool = AtomicBool::new(false);

/// Clears [`UPDATING`] when the update ends, however it ends.
struct Updating;

impl Updating {
    fn start() -> Result<Self, &'static str> {
        if UPDATING.swap(true, Ordering::Acquire) {
            return Err("Another update is in progress");
        }
        Ok(Updating)
    }
}

impl Drop for Updating {
    fn drop(&mut self) {
        UPDATING.store(false, Ordering::Release);
    }
}

async fn write_update<R: Read>(
    body: &mut R,
    total: usize,
    source: Source,
) -> Result<(), &'static str> {
    let _updating = Updating::start()?;
    let (slot, offset, capacity) = next_partition().await?;
    wlog!(
        Info,
        "ota",
        "writing the update to {:?}",
        defmt::Debug2Format(&slot)
    );
    let written = write_image(body, total, offset, capacity, source).await?;
    let mut guard = flash::lock().await;
    let storage = guard.as_mut().ok_or("Flash unavailable")?;
    let mut table = [0u8; PARTITION_TABLE_MAX_LEN];
    let mut updater = OtaUpdater::new(storage.raw(), &mut table).map_err(|_| "No OTA partition")?;
    // still the partition written, the running one not having changed meanwhile
    match updater.next_partition() {
        Ok((_, next)) if next == slot => {}
        _ => return Err("Validation / Activation Error"),
    }
    updater
        .activate_next_partition()
        .map_err(|_| "Validation / Activation Error")?;
    let _ = updater.set_current_ota_state(OtaImageState::New);
    wlog!(Info, "ota", "update written: {} bytes", written);
    Ok(())
}

/// The OTA partition an update goes to: its subtype, offset and size.
async fn next_partition() -> Result<(AppPartitionSubType, u32, u32), &'static str> {
    let mut guard = flash::lock().await;
    let storage = guard.as_mut().ok_or("Flash unavailable")?;
    let mut table = [0u8; PARTITION_TABLE_MAX_LEN];
    let slot = OtaUpdater::new(storage.raw(), &mut table)
        .and_then(|mut updater| updater.next_partition().map(|(_, slot)| slot))
        .map_err(|_| "No OTA partition")?;
    let mut table = [0u8; PARTITION_TABLE_MAX_LEN];
    let entry = read_partition_table(storage.raw(), &mut table)
        .ok()
        .and_then(|t| t.find_partition(PartitionType::App(slot)).ok().flatten())
        .ok_or("No OTA partition")?;
    Ok((slot, entry.offset(), entry.len()))
}

/// Writes the image of `body` to the partition at `offset`, a sector at a time under the flash
/// lock, then checks it. Returns its size.
async fn write_image<R: Read>(
    body: &mut R,
    total: usize,
    offset: u32,
    capacity: u32,
    source: Source,
) -> Result<usize, &'static str> {
    let mut sector = alloc::vec![0xFFu8; SECTOR];
    let mut written = 0usize;
    let mut first = true;
    loop {
        let mut filled = 0;
        while filled < SECTOR {
            let n = body
                .read(&mut sector[filled..])
                .await
                .map_err(|_| source.read_error())?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        if filled == 0 {
            break;
        }
        if first {
            if sector[0] != IMAGE_MAGIC {
                return Err("Not a firmware image");
            }
            first = false;
        }
        if written + filled > capacity as usize {
            return Err("File provided is too large for device");
        }
        sector[filled..].fill(0xFF);
        {
            let mut guard = flash::lock().await;
            let storage = guard.as_mut().ok_or("Flash unavailable")?;
            let at = offset + written as u32;
            storage
                .erase(at, at + SECTOR as u32)
                .map_err(|_| "Write Error")?;
            NorFlash::write(storage, at, &sector).map_err(|_| "Write Error")?;
        }
        written += filled;
        if let Some(percent) = (written * 100).checked_div(total) {
            update_progress(source, percent.min(100) as u8);
        }
        if filled < SECTOR {
            break;
        }
    }
    if written == 0 {
        return Err(source.read_error());
    }
    // a connection closed early ends the body before its announced length
    if total > 0 && written != total {
        return Err("Incomplete image");
    }
    let mut guard = flash::lock().await;
    let storage = guard.as_mut().ok_or("Flash unavailable")?;
    verify_image(storage, offset, capacity, written, &mut sector)?;
    Ok(written)
}

/// Checks the image just written at `offset` of `flash`, read back: its segments within the
/// `written` bytes, and the SHA-256 appended to it.
fn verify_image<F: ReadNorFlash>(
    flash: &mut F,
    offset: u32,
    limit: u32,
    written: usize,
    buf: &mut [u8],
) -> Result<(), &'static str> {
    let size = image_size(flash, offset, limit)
        .filter(|&size| size as usize <= written)
        .ok_or("Incomplete image")?;
    let mut header = [0u8; 24];
    flash.read(offset, &mut header).map_err(|_| "Read Error")?;
    if header[23] != 1 {
        // no hash appended
        return Ok(());
    }
    let hashed = size - 32;
    let mut engine = sha256::HashEngine::default();
    let mut done = 0u32;
    while done < hashed {
        let n = (hashed - done).min(buf.len() as u32) as usize;
        flash
            .read(offset + done, &mut buf[..n])
            .map_err(|_| "Read Error")?;
        engine.input(&buf[..n]);
        done += n as u32;
    }
    let mut appended = [0u8; 32];
    flash
        .read(offset + hashed, &mut appended)
        .map_err(|_| "Read Error")?;
    if sha256::Hash::from_engine(engine).to_byte_array() != appended {
        return Err("Image checksum mismatch");
    }
    Ok(())
}

/// Makes the app partition `label` the one to boot.
pub async fn set_boot(label: &str) -> Result<(), &'static str> {
    if UPDATING.load(Ordering::Acquire) {
        return Err("Another update is in progress");
    }
    let mut guard = flash::lock().await;
    let storage = guard.as_mut().ok_or("Flash unavailable")?;
    let mut buffer = [0; PARTITION_TABLE_MAX_LEN];
    let (subtype, offset, len) = {
        let table =
            read_partition_table(storage.raw(), &mut buffer).map_err(|_| "Partition not found")?;
        let entry = table
            .iter()
            .find(|e| e.label_as_str() == label)
            .ok_or("Partition not found")?;
        let PartitionType::App(subtype) = entry.partition_type() else {
            return Err("Partition not found");
        };
        (subtype, entry.offset(), entry.len())
    };
    if image_size(storage, offset, len).is_none() {
        return Err("No valid firmware found on partition");
    }
    let mut buffer = [0; PARTITION_TABLE_MAX_LEN];
    let mut updater =
        OtaUpdater::new(storage.raw(), &mut buffer).map_err(|_| "Partition not found")?;
    if subtype == AppPartitionSubType::Factory {
        updater.reset_data().map_err(|_| "Partition not found")?;
    } else {
        updater
            .ota_data()
            .and_then(|mut data| data.set_current_app_partition(subtype))
            .map_err(|_| "Partition not found")?;
    }
    drop(guard);
    // the firmware to boot shows its own web interface
    let _ = crate::settings::update(|s| s.use_custom_www = false).await;
    Ok(())
}
