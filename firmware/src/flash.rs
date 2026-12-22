//! The SPI flash, shared by the settings (NVS partition) and the firmware updates (OTA
//! partitions), and the partition table.

use core::cell::Cell;

use defmt::{error, info};
use embassy_sync::{
    blocking_mutex::{raw::CriticalSectionRawMutex, Mutex as BlockingMutex},
    mutex::{Mutex, MutexGuard},
};
use embedded_storage::nor_flash::{
    ErrorType, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};
use esp_bootloader_esp_idf::partitions::{
    read_partition_table, DataPartitionSubType, PartitionType, PARTITION_TABLE_MAX_LEN,
};
use esp_hal::{
    flash::{Config, Flash},
    Blocking,
};

/// A partition: offset and size in bytes.
#[derive(Clone, Copy, Debug, defmt::Format)]
pub struct Region {
    pub offset: u32,
    pub size: u32,
}

static FLASH: Mutex<CriticalSectionRawMutex, Option<Storage>> = Mutex::new(None);
static NVS: BlockingMutex<CriticalSectionRawMutex, Cell<Option<Region>>> =
    BlockingMutex::new(Cell::new(None));
static WWW: BlockingMutex<CriticalSectionRawMutex, Cell<Option<Region>>> =
    BlockingMutex::new(Cell::new(None));

/// Takes the flash and finds the NVS partition in the partition table.
pub async fn init(flash: esp_hal::peripherals::FLASH<'static>) {
    let mut storage = match Flash::new(flash, Config::default()) {
        Ok(flash) => Storage(flash),
        Err(e) => {
            error!("flash unusable: {}", e);
            return;
        }
    };
    let mut buffer = [0; PARTITION_TABLE_MAX_LEN];
    match read_partition_table(storage.raw(), &mut buffer) {
        Ok(table) => {
            match table.find_partition(PartitionType::Data(DataPartitionSubType::Nvs)) {
                Ok(Some(nvs)) => {
                    let region = Region {
                        offset: nvs.offset(),
                        size: nvs.len(),
                    };
                    info!("NVS partition: {}", region);
                    NVS.lock(|n| n.set(Some(region)));
                }
                _ => error!("no NVS partition: settings won't be kept"),
            }
            // the custom web interface's file system
            if let Ok(Some(www)) =
                table.find_partition(PartitionType::Data(DataPartitionSubType::Spiffs))
            {
                WWW.lock(|w| {
                    w.set(Some(Region {
                        offset: www.offset(),
                        size: www.len(),
                    }))
                });
            }
        }
        Err(e) => error!("partition table unreadable: {}", e),
    }
    *FLASH.lock().await = Some(storage);
}

/// The NVS partition, if the partition table has one.
pub fn nvs_partition() -> Option<Region> {
    NVS.lock(Cell::get)
}

/// The SPIFFS partition of the custom web interface, if the partition table has one.
pub fn www_partition() -> Option<Region> {
    WWW.lock(Cell::get)
}

/// The flash, for exclusive use while the guard lives. Panics before [`init`].
pub async fn lock() -> MutexGuard<'static, CriticalSectionRawMutex, Option<Storage>> {
    FLASH.lock().await
}

/// Bytes a flash word holds: the driver reads and programs whole words.
const WORD: usize = 4;
/// Words of the buffer between byte slices and the driver, which wants them aligned in RAM.
const BOUNCE_WORDS: usize = 64;

/// The flash as byte-addressed NOR flash. A write only programs (clears bits): the range must
/// have been erased.
pub struct Storage(Flash<'static, Blocking>);

/// A flash operation failed.
#[derive(Debug, defmt::Format)]
pub struct StorageError(pub esp_hal::flash::Error);

impl NorFlashError for StorageError {
    fn kind(&self) -> NorFlashErrorKind {
        match self.0 {
            esp_hal::flash::Error::OutOfBounds => NorFlashErrorKind::OutOfBounds,
            esp_hal::flash::Error::NotAligned => NorFlashErrorKind::NotAligned,
            _ => NorFlashErrorKind::Other,
        }
    }
}

impl Storage {
    /// The driver, for the partition table and OTA APIs.
    pub fn raw(&mut self) -> &mut Flash<'static, Blocking> {
        &mut self.0
    }
}

fn words_as_bytes(words: &[u32]) -> &[u8] {
    // SAFETY: every bit pattern is a valid `u8`, which has no alignment requirement
    unsafe { core::slice::from_raw_parts(words.as_ptr().cast(), size_of_val(words)) }
}

fn words_as_bytes_mut(words: &mut [u32]) -> &mut [u8] {
    // SAFETY: every bit pattern is a valid `u8` and `u32`, and `u8` has no alignment requirement
    unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast(), size_of_val(words)) }
}

impl ErrorType for Storage {
    type Error = StorageError;
}

impl ReadNorFlash for Storage {
    const READ_SIZE: usize = 1;

    fn read(&mut self, offset: u32, mut bytes: &mut [u8]) -> Result<(), Self::Error> {
        let mut buffer = [0u32; BOUNCE_WORDS];
        let mut address = offset;
        while !bytes.is_empty() {
            let lead = address as usize % WORD;
            let len = bytes.len().min(BOUNCE_WORDS * WORD - lead);
            let words = &mut buffer[..(lead + len).div_ceil(WORD)];
            self.0
                .read(address - lead as u32, words)
                .map_err(StorageError)?;
            let (head, tail) = bytes.split_at_mut(len);
            head.copy_from_slice(&words_as_bytes(words)[lead..][..len]);
            bytes = tail;
            address += len as u32;
        }
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.0.capacity()
    }
}

impl NorFlash for Storage {
    const WRITE_SIZE: usize = 1;
    const ERASE_SIZE: usize = Flash::SECTOR_SIZE as usize;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        // SAFETY: nothing erases the running application's partition, the only flash mapped for
        // code and read-only data
        unsafe { self.0.erase(from, to) }.map_err(StorageError)
    }

    // the bytes of a partial word around the data are written as 0xFF, which leaves them as
    // they are
    fn write(&mut self, offset: u32, mut bytes: &[u8]) -> Result<(), Self::Error> {
        let mut buffer = [0u32; BOUNCE_WORDS];
        let mut address = offset;
        while !bytes.is_empty() {
            let lead = address as usize % WORD;
            let len = bytes.len().min(BOUNCE_WORDS * WORD - lead);
            let words = &mut buffer[..(lead + len).div_ceil(WORD)];
            let staged = words_as_bytes_mut(words);
            staged.fill(0xFF);
            let (head, tail) = bytes.split_at(len);
            staged[lead..][..len].copy_from_slice(head);
            // SAFETY: as for `erase`
            unsafe { self.0.write(address - lead as u32, words) }.map_err(StorageError)?;
            bytes = tail;
            address += len as u32;
        }
        Ok(())
    }
}

/// The flash as the NVS library wants it: storage plus the ROM CRC32.
pub struct NvsFlash<'a>(pub &'a mut Storage);

impl ErrorType for NvsFlash<'_> {
    type Error = StorageError;
}

impl ReadNorFlash for NvsFlash<'_> {
    const READ_SIZE: usize = Storage::READ_SIZE;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        self.0.read(offset, bytes)
    }

    fn capacity(&self) -> usize {
        self.0.capacity()
    }
}

impl NorFlash for NvsFlash<'_> {
    const WRITE_SIZE: usize = Storage::WRITE_SIZE;
    const ERASE_SIZE: usize = Storage::ERASE_SIZE;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        NorFlash::erase(self.0, from, to)
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        NorFlash::write(self.0, offset, bytes)
    }
}

impl esp_nvs::platform::Crc for NvsFlash<'_> {
    fn crc32(init: u32, data: &[u8]) -> u32 {
        esp_hal::rom::crc::crc32_le(init, data)
    }
}
