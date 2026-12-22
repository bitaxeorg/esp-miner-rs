//! Jobs for chips without hardware version rolling (the BM1397): the SHA-256 state after the
//! header's first 64 bytes (its midstate) for each of up to four versions, the chips hashing the
//! header's second block, from the last 4 bytes of the merkle root to the nonce, from each.

use bitcoin_hashes::{sha256, HashEngine as _};
use heapless::Vec;

use crate::job::MiningJob;

/// The most midstates a job carries: one per small core of a core.
pub const MAX_MIDSTATES: usize = 4;

/// The version after `version` in the bits of `mask`, a carry crossing the gaps in the mask; the
/// bits outside it kept.
pub fn next_version(version: u32, mask: u32) -> u32 {
    (version & !mask) | ((version | !mask).wrapping_add(1) & mask)
}

/// The version of midstate `index` of a job of `version`: the version moved on `index` times
/// under `mask`.
pub fn version_of(version: u32, mask: u32, index: usize) -> u32 {
    (0..index).fold(version, |v, _| next_version(v, mask))
}

/// The midstate of `job` with `version`, for the chips: the SHA-256 state after the header's
/// first 64 bytes, its last word first, each word big endian.
pub fn midstate(job: &MiningJob, version: u32) -> [u8; 32] {
    let header = job.header(version, 0).to_bytes();
    let mut engine = sha256::HashEngine::new();
    engine.input(&header[..64]);
    let state = match engine.midstate() {
        Ok(midstate) => midstate.to_parts().0,
        // 64 bytes are a whole block
        Err(_) => [0; 32],
    };
    let mut out = [0; 32];
    for (i, word) in state.as_chunks::<4>().0.iter().enumerate() {
        out[(7 - i) * 4..(8 - i) * 4].copy_from_slice(word);
    }
    out
}

/// How many midstates a job of `mask` gets, up to `count`: as many as the mask gives distinct
/// versions (one without a mask).
pub fn count(mask: u32, count: usize) -> usize {
    let distinct = 1usize << mask.count_ones().min(MAX_MIDSTATES.ilog2());
    count.clamp(1, MAX_MIDSTATES).min(distinct)
}

/// The midstates of `job`: [`count`] versions from its own under `mask`.
pub fn midstates(job: &MiningJob, mask: u32, count: usize) -> Vec<[u8; 32], MAX_MIDSTATES> {
    (0..self::count(mask, count))
        .map(|i| midstate(job, version_of(job.version, mask, i)))
        .collect()
}

/// The last 4 bytes of the merkle root, which start the header's second block, as the job frame
/// takes them: a little-endian value.
pub fn merkle_root_end(job: &MiningJob) -> u32 {
    let m = &job.merkle_root;
    u32::from_le_bytes([m[28], m[29], m[30], m[31]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::tests::genesis_job;
    use bitcoin_hashes::sha256d;
    use heapless::String;
    use hex_literal::hex;

    #[test]
    fn versions_under_a_mask() {
        assert_eq!(next_version(0x207d_8000, 0x1fff_e000), 0x207d_a000);
        // the carry crosses a gap in the mask, the bits outside it stay
        assert_eq!(next_version(0x2000_e000, 0x0001_6000), 0x2001_8000);
        assert_eq!(next_version(0x3fff_e000, 0x1fff_e000), 0x2000_0000);
        assert_eq!(version_of(0x2000_0000, 0x1fff_e000, 3), 0x2000_6000);
        assert_eq!(version_of(0x2000_0000, 0x1fff_e000, 0), 0x2000_0000);
    }

    /// A job whose midstate is known.
    #[test]
    fn a_known_midstate() {
        let job = MiningJob {
            pool_job_id: String::new(),
            extranonce2: Vec::new(),
            version: 0x2000_0004,
            prev_blockhash: hex!(
                "35fd44bf837bdc13c6e5607db472b528a804d248490700000000000000000000"
            ),
            merkle_root: hex!("cd1be82132ef0d12053dcece1fa0247fcfdb61d4dbd3eb32ea9ef9b4c604a846"),
            ntime: 0x6465_8bd8,
            nbits: 0x1705_dd01,
            version_mask: 0x1fff_e000,
            difficulty: 0.0,
        };
        // the state 52eadf91 68739f8a 5d490d3d 1574ddd6 cb21cae1 e3591741 5f7d5de0 4d3185f2,
        // last word first
        assert_eq!(
            midstate(&job, job.version),
            hex!("4d3185f25f7d5de0e3591741cb21cae11574ddd65d490d3d68739f8a52eadf91")
        );
        assert_eq!(merkle_root_end(&job).to_le_bytes(), hex!("c604a846"));
        assert_eq!(midstates(&job, 0, 4).len(), 1);
        // a mask of one bit gives two versions
        assert_eq!(midstates(&job, 0x0000_2000, 4).len(), 2);
        let four = midstates(&job, 0x1fff_e000, 4);
        assert_eq!(four.len(), 4);
        assert_eq!(four[0], midstate(&job, 0x2000_0004));
        assert_eq!(four[2], midstate(&job, 0x2000_4004));
    }

    /// A nonce from the third small core of a core: its midstate's version rebuilds the block.
    #[test]
    fn a_nonce_of_another_midstate() {
        let mask = 0x1fff_e000;
        let mut job = genesis_job();
        // two steps under the mask before the block's version 1
        job.version = 0x1fff_c001;
        assert_eq!(version_of(job.version, mask, 2), 1);
        let nonce: u32 = 2_083_236_893;
        let chip = midstates(&job, mask, MAX_MIDSTATES)[2];
        let mut state = [0u8; 32];
        for (i, word) in chip.as_chunks::<4>().0.iter().enumerate() {
            state[(7 - i) * 4..(8 - i) * 4].copy_from_slice(word);
        }
        let mut engine = sha256::Midstate::new(state, 64).to_engine();
        engine.input(&merkle_root_end(&job).to_le_bytes());
        engine.input(&job.ntime.to_le_bytes());
        engine.input(&job.nbits.to_le_bytes());
        engine.input(&nonce.to_le_bytes());
        let first = sha256::Hash::from_engine(engine);
        let hash = sha256::Hash::hash(first.as_byte_array()).to_byte_array();
        // as the firmware reads the nonce: the version of the small core's midstate
        let checked =
            crate::share::check_nonce(&job, nonce, Some(version_of(job.version, mask, 2)), mask);
        assert_eq!(checked.version, 1);
        assert_eq!(checked.hash, hash);
        assert!(checked.difficulty >= 1.0);
    }

    /// The midstate and the header's second block hash to the block's hash.
    #[test]
    fn the_second_block_finishes_the_hash() {
        let job = genesis_job();
        let nonce: u32 = 2_083_236_893;
        let chip = midstate(&job, job.version);
        let mut state = [0u8; 32];
        for (i, word) in chip.as_chunks::<4>().0.iter().enumerate() {
            state[(7 - i) * 4..(8 - i) * 4].copy_from_slice(word);
        }
        let mut engine = sha256::Midstate::new(state, 64).to_engine();
        engine.input(&merkle_root_end(&job).to_le_bytes());
        engine.input(&job.ntime.to_le_bytes());
        engine.input(&job.nbits.to_le_bytes());
        engine.input(&nonce.to_le_bytes());
        let first = sha256::Hash::from_engine(engine);
        let hash = sha256::Hash::hash(first.as_byte_array()).to_byte_array();
        let expected = sha256d::Hash::hash(&job.header(job.version, nonce).to_bytes());
        assert_eq!(hash, expected.to_byte_array());
        assert_eq!(hash, job.header(job.version, nonce).hash());
    }
}
