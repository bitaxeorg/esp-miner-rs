//! Job scheduling.

/// Shortest interval between two jobs, so a fast chain doesn't flood the serial link.
pub const MIN_JOB_INTERVAL_MS: u32 = 10;
/// Longest interval between two jobs, so pool work changes reach the chips quickly.
pub const MAX_JOB_INTERVAL_MS: u32 = 2_000;

/// How often to send a new job so the chips never run out of work.
///
/// A job lasts as long as the chain takes to roll the full 32-bit nonce space times
/// `rolled_versions`: the versions it rolls with hardware version rolling, or
/// [`midstate_job_versions`] for a job of midstates. The result is clamped to
/// [`MIN_JOB_INTERVAL_MS`]..=[`MAX_JOB_INTERVAL_MS`].
pub fn job_interval_ms(hashrate_ghs: f32, rolled_versions: f32) -> u32 {
    let hashes = 4_294_967_296.0 * rolled_versions;
    let ms = hashes / (hashrate_ghs * 1_000_000.0);
    if ms.is_nan() || ms >= MAX_JOB_INTERVAL_MS as f32 {
        MAX_JOB_INTERVAL_MS
    } else {
        (ms as u32).max(MIN_JOB_INTERVAL_MS)
    }
}

/// The part of a job's sweep a midstate job is given before the next one replaces it: the next
/// job reaches the chips a frame and a polling period later, before the cores start over.
pub const MIDSTATE_JOB_MARGIN: f32 = 0.9;

/// The versions to give [`job_interval_ms`] for a job of `midstates` midstates on a chain of
/// `asic_cnt` chips of `cores` cores, `addr_interval` apart: each core sweeps
/// `2^32 / 2^⌈log2(cores)⌉` nonces of its chip's share of the nonce range, `addr_interval / 256`,
/// then starts over and finds the same nonces again. So the chain sweeps
/// `cores / 2^⌈log2(cores)⌉ × addr_interval × asic_cnt / 256` of the range for each midstate, of
/// which a job is given [`MIDSTATE_JOB_MARGIN`].
pub fn midstate_job_versions(midstates: u32, cores: u32, asic_cnt: u32, addr_interval: u32) -> f32 {
    let cores_up = cores.max(1).next_power_of_two();
    let sweep = cores as f32 / cores_up as f32 * (addr_interval * asic_cnt) as f32 / 256.0;
    midstates as f32 * sweep * MIDSTATE_JOB_MARGIN
}

/// The chips' difficulty for a chain of `expected_ghs`: the power of two that has it report a
/// nonce every 1.5 to 3 seconds, `2^(⌊log2(r / 1.5)⌋ + 1)` with `r` its hashrate in nonces of
/// difficulty 1 per second; 1 when `r` is under 1.5.
pub fn asic_difficulty(expected_ghs: f64) -> u32 {
    let rate = expected_ghs * 1e9 / 4_294_967_296.0;
    if rate.is_nan() || rate < 1.5 {
        return 1;
    }
    let mut x = rate / 1.5;
    let mut power = 1;
    while x >= 2.0 && power < 31 {
        x /= 2.0;
        power += 1;
    }
    1 << power
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asic_difficulties() {
        // a Gamma at 525 MHz, a Max at 425 MHz, a GammaHex at 690 MHz
        assert_eq!(asic_difficulty(1071.0), 256);
        assert_eq!(asic_difficulty(285.6), 64);
        assert_eq!(asic_difficulty(6.0 * 1408.0), 2048);
        // the edges: 1.5 and 3 nonces a second
        assert_eq!(asic_difficulty(1.5 * 4.294_967_296 - 0.01), 1);
        assert_eq!(asic_difficulty(1.5 * 4.294_967_296), 2);
        assert_eq!(asic_difficulty(3.0 * 4.294_967_296), 4);
        assert_eq!(asic_difficulty(0.0), 1);
        assert_eq!(asic_difficulty(f64::NAN), 1);
    }

    #[test]
    fn bm1397_with_4_midstates() {
        // 425 MHz * 672 small cores: each of the 168 cores sweeps 2^24 nonces in 39.5 ms
        let versions = midstate_job_versions(4, 168, 1, 256);
        assert!((versions - 4.0 * 168.0 / 256.0 * 0.9).abs() < 1e-6);
        assert_eq!(job_interval_ms(285.6, versions), 35);
        // eight chips 32 apart: each core sweeps 2^21 nonces in 4.9 ms
        let versions = midstate_job_versions(4, 168, 8, 32);
        assert!((versions - 4.0 * 168.0 / 256.0 * 0.9).abs() < 1e-6);
        assert_eq!(job_interval_ms(8.0 * 285.6, versions), MIN_JOB_INTERVAL_MS);
        // one midstate
        assert!((midstate_job_versions(1, 168, 1, 256) - 168.0 / 256.0 * 0.9).abs() < 1e-6);
    }

    #[test]
    fn bm1366_with_hardware_version_rolling() {
        // 485 MHz * 894 small cores, 16 rolled version bits
        assert_eq!(job_interval_ms(433.6, 65_536.0), MAX_JOB_INTERVAL_MS);
    }

    #[test]
    fn clamped() {
        assert_eq!(job_interval_ms(1_000_000.0, 1.0), MIN_JOB_INTERVAL_MS);
        assert_eq!(job_interval_ms(0.0, 1.0), MAX_JOB_INTERVAL_MS);
        assert_eq!(job_interval_ms(0.0, 0.0), MAX_JOB_INTERVAL_MS);
    }
}
