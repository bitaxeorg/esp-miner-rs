//! SHA-256 on the chip's SHA accelerator. `bitcoin_hashes` and libsecp256k1, built with their
//! `sha256-extern` features, compress every 64-byte block through
//! [`bitcoin_hashes_sha256_compress`] and [`secp256k1_sha256_compress`], so that their SHA-256
//! runs on the accelerator, without a software compression in the image.

use core::ptr::{read_volatile, write_volatile};

use esp_hal::{peripherals::SHA, sha::Sha};
use static_cell::StaticCell;

const BASE: usize = 0x6003_B000;
const MODE: *mut u32 = BASE as *mut u32;
const CONTINUE: *mut u32 = (BASE + 0x14) as *mut u32;
const BUSY: *const u32 = (BASE + 0x18) as *const u32;
const H_MEM: usize = BASE + 0x40;
const M_MEM: usize = BASE + 0x80;
const MODE_SHA256: u32 = 2;

static DRIVER: StaticCell<Sha<'static>> = StaticCell::new();

/// Turns the accelerator's clock on for good. Before it, the accelerator hashes nothing: call it
/// before any SHA-256.
pub fn init(sha: SHA<'static>) {
    DRIVER.init(Sha::new(sha));
}

/// Compresses the 64-byte block at `block` into the SHA-256 state at `state`, for
/// `bitcoin_hashes`.
///
/// # Safety
///
/// `state` and `block` point to a state and a block.
#[no_mangle]
pub unsafe extern "C" fn bitcoin_hashes_sha256_compress(
    state: *mut [u32; 8],
    block: *const [u8; 64],
) {
    // SAFETY: the caller's pointers
    compress(unsafe { &mut *state }, unsafe { &*block });
}

/// Compresses the 64-byte block at `block` into the SHA-256 state at `state`, for libsecp256k1.
///
/// # Safety
///
/// `state` and `block` point to a state and a block.
#[no_mangle]
pub unsafe extern "C" fn secp256k1_sha256_compress(state: *mut [u32; 8], block: *const [u8; 64]) {
    // SAFETY: the caller's pointers
    compress(unsafe { &mut *state }, unsafe { &*block });
}

fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    // SAFETY: the accelerator's registers, its clock on since `init`. The critical section keeps
    // any other hashing out until the state is read back.
    critical_section::with(|_| unsafe {
        write_volatile(MODE, MODE_SHA256);
        // the state as the accelerator holds it: each word's bytes in the digest's order
        for (i, word) in state.iter().enumerate() {
            write_volatile((H_MEM + 4 * i) as *mut u32, word.swap_bytes());
        }
        for (i, bytes) in block.chunks_exact(4).enumerate() {
            let word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            write_volatile((M_MEM + 4 * i) as *mut u32, word);
        }
        write_volatile(CONTINUE, 1);
        while read_volatile(BUSY) != 0 {}
        for (i, word) in state.iter_mut().enumerate() {
            *word = read_volatile((H_MEM + 4 * i) as *const u32).swap_bytes();
        }
    })
}
