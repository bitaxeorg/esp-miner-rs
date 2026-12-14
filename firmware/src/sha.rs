//! SHA-256 and SHA-512 on the chip's SHA accelerator. `bitcoin_hashes`, libsecp256k1 and `sha2`,
//! built with their `sha256-extern` (and `sha512-extern`) features, compress every block through
//! the functions here, so that their hashes run on the accelerator, without a software compression
//! in the image.

use core::ptr::{read_volatile, write_volatile};

use esp_hal::{peripherals::SHA, sha::Sha};
use static_cell::StaticCell;

const BASE: usize = 0x6003_B000;
const MODE: *mut u32 = BASE as *mut u32;
const CONTINUE: *mut u32 = (BASE + 0x14) as *mut u32;
const BUSY: *const u32 = (BASE + 0x18) as *const u32;
const H_MEM: *mut u32 = (BASE + 0x40) as *mut u32;
const M_MEM: *mut u32 = (BASE + 0x80) as *mut u32;
const MODE_SHA256: u32 = 2;
const MODE_SHA512: u32 = 4;

static DRIVER: StaticCell<Sha<'static>> = StaticCell::new();

/// Turns the accelerator's clock on for good. Before it, the accelerator hashes nothing: call it
/// before any hashing.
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
    sha256(unsafe { &mut *state }, unsafe { &*block });
}

/// Compresses the 64-byte block at `block` into the SHA-256 state at `state`, for libsecp256k1.
///
/// # Safety
///
/// `state` and `block` point to a state and a block.
#[no_mangle]
pub unsafe extern "C" fn secp256k1_sha256_compress(state: *mut [u32; 8], block: *const [u8; 64]) {
    // SAFETY: the caller's pointers
    sha256(unsafe { &mut *state }, unsafe { &*block });
}

/// Compresses the 64-byte block at `block` into the SHA-256 state at `state`, for `sha2`.
///
/// # Safety
///
/// `state` and `block` point to a state and a block.
#[no_mangle]
pub unsafe extern "C" fn sha2_sha256_compress(state: *mut [u32; 8], block: *const [u8; 64]) {
    // SAFETY: the caller's pointers
    sha256(unsafe { &mut *state }, unsafe { &*block });
}

/// Compresses the 128-byte block at `block` into the SHA-512 state at `state`, for `sha2`
/// (SHA-384 and SHA-512).
///
/// # Safety
///
/// `state` and `block` point to a state and a block.
#[no_mangle]
pub unsafe extern "C" fn sha2_sha512_compress(state: *mut [u64; 8], block: *const [u8; 128]) {
    // SAFETY: the caller's pointers
    sha512(unsafe { &mut *state }, unsafe { &*block });
}

fn sha256(state: &mut [u32; 8], block: &[u8; 64]) {
    // the state as the accelerator holds it: the digest's bytes, read as little-endian words
    let mut h = state.map(u32::swap_bytes);
    compress(MODE_SHA256, &mut h, block);
    *state = h.map(u32::swap_bytes);
}

fn sha512(state: &mut [u64; 8], block: &[u8; 128]) {
    // the state as the accelerator holds it: the digest's bytes, read as little-endian words
    let mut h = [0u32; 16];
    for (pair, word) in h.chunks_exact_mut(2).zip(state.iter()) {
        pair[0] = ((word >> 32) as u32).swap_bytes();
        pair[1] = (*word as u32).swap_bytes();
    }
    compress(MODE_SHA512, &mut h, block);
    for (word, pair) in state.iter_mut().zip(h.chunks_exact(2)) {
        *word = (u64::from(pair[0].swap_bytes()) << 32) | u64::from(pair[1].swap_bytes());
    }
}

/// Runs the accelerator in `mode` on one block, from the state `h` as its registers hold it.
#[inline(never)]
fn compress(mode: u32, h: &mut [u32], block: &[u8]) {
    // SAFETY: the accelerator's registers, its clock on since `init`. The critical section keeps
    // any other hashing out until the state is read back.
    critical_section::with(|_| unsafe {
        write_volatile(MODE, mode);
        for (i, word) in h.iter().enumerate() {
            write_volatile(H_MEM.add(i), *word);
        }
        for (i, bytes) in block.chunks_exact(4).enumerate() {
            let word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            write_volatile(M_MEM.add(i), word);
        }
        write_volatile(CONTINUE, 1);
        while read_volatile(BUSY) != 0 {}
        for (i, word) in h.iter_mut().enumerate() {
            *word = read_volatile(H_MEM.add(i));
        }
    })
}
