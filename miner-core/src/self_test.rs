//! The factory self-test: the work it gives the chips, and its verdicts on what they do with it.
//!
//! The chips mine a fixed job, at an eighth of their usual difficulty, for 30 seconds. The total
//! hashrate comes from their nonces; each hash domain's from its counter, which must stay within
//! a third of its share of the expected hashrate.

use heapless::String;

use crate::{job::MiningJob, sv2::work::merkle_root};

/// The job: a `mining.notify` of a mainnet block, with its extranonces.
const PREV_HASH: [u8; 32] = hex("0c859545a3498373a57452fac22eb7113df2a465000543520000000000000000");
const COINB1: [u8; 74] = hex(concat!(
    "01000000010000000000000000000000000000000000000000000000000000000000000000ffffffff4b03",
    "89130cfabe6d6d5cbab26a2599e92916edec5657a94a0708ddb970f5c45b5d"
));
const COINB2: [u8; 170] = hex(concat!(
    "31650707758de07b010000000000001cfd7038212f736c7573682f000000000379ad0c2a000000001976a914",
    "7c154ed1dc59609e3d26abb2df2ea3d587cd8c4188ac00000000000000002c6a4c2952534b424c4f434b3ae7",
    "25d3994b811572c1f345deb98b56b465ef8e153ecbbd27fa37bf1b005161380000000000000000266a24aa21",
    "a9ed63b06a7946b190a3fda1d76165b25c9b883bcc6621b040773050ee2a1bb18f1800000000"
));
const MERKLE_BRANCH: [[u8; 32]; 13] = [
    hex("2b77d9e413e8121cd7a17ff46029591051d0922bd90b2b2a38811af1cb57a2b2"),
    hex("5c8874cef00f3a233939516950e160949ef327891c9090467cead995441d22c5"),
    hex("2d91ff8e19ac5fa69a40081f26c5852d366d608b04d2efe0d5b65d111d0d8074"),
    hex("0ae96f609ad2264112a0b2dfb65624bedbcea3b036a59c0173394bba3a74e887"),
    hex("e62172e63973d69574a82828aeb5711fc5ff97946db10fc7ec32830b24df7bde"),
    hex("adb49456453aab49549a9eb46bb26787fb538e0a5f656992275194c04651ec97"),
    hex("a7bc56d04d2672a8683892d6c8d376c73d250a4871fdf6f57019bcc737d6d2c2"),
    hex("d94eceb8182b4f418cd071e93ec2a8993a0898d4c93bc33d9302f60dbbd0ed10"),
    hex("5ad7788b8c66f8f50d332b88a80077ce10e54281ca472b4ed9bbbbcb6cf99083"),
    hex("9f9d784b33df1b3ed3edb4211afc0dc1909af9758c6f8267e469f5148ed04809"),
    hex("48fd17affa76b23e6fb2257df30374da839d6cb264656a82e34b350722b05123"),
    hex("c4f5ab01913fc186d550c1a28f3f3e9ffaca2016b961a6a751f8cca0089df924"),
    hex("cff737e1d00176dd6bbfa73071adbb370f227cfb5fba186562e4060fcec877e1"),
];
const VERSION: u32 = 0x2000_0004;
const NBITS: u32 = 0x1705_ae3a;
const NTIME: u32 = 0x6470_25b5;
const EXTRANONCE1: [u8; 8] = hex("12905085617eff8e");

/// How long the chips mine (s).
pub const HASHRATE_TEST_S: u64 = 30;
/// How far a hash domain may be from its share of the expected hashrate.
pub const DOMAIN_TOLERANCE: f32 = 0.33;
/// The share of set-aside measurements from which a domain's counter is unreliable.
pub const DOMAIN_REJECTED_RATIO: f32 = 0.25;
/// How far the core voltage may be from the chip's default.
pub const CORE_VOLTAGE_TOLERANCE: f32 = 0.10;
/// How far the input voltage may be from the board's nominal one.
pub const INPUT_VOLTAGE_TOLERANCE: f32 = 0.10;
/// The fan duty range of the self-test (%).
pub const MIN_FAN_PERCENT: f32 = 10.0;
pub const MAX_FAN_PERCENT: f32 = 100.0;
/// The least current each phase of a multiphase regulator carries while mining (A).
pub const MIN_PHASE_CURRENT_A: f32 = 1.0;

/// The bytes of the hex digits `s`, at compile time.
const fn hex<const N: usize>(s: &str) -> [u8; N] {
    const fn digit(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            _ => panic!("not a lowercase hex digit"),
        }
    }
    let s = s.as_bytes();
    assert!(s.len() == 2 * N);
    let mut out = [0; N];
    let mut i = 0;
    while i < N {
        out[i] = digit(s[2 * i]) << 4 | digit(s[2 * i + 1]);
        i += 1;
    }
    out
}

/// The self-test job with extranonce2 `counter`.
pub fn job(counter: u64) -> MiningJob {
    let extranonce2 = counter.to_le_bytes();
    let merkle_root = merkle_root(&COINB1, &EXTRANONCE1, &extranonce2, &COINB2, &MERKLE_BRANCH);
    // a Stratum V1 previous hash: its 32-bit words in reverse order give the display order
    let mut prev_display = [0u8; 32];
    for (i, word) in PREV_HASH.as_chunks::<4>().0.iter().enumerate() {
        prev_display[32 - 4 * (i + 1)..32 - 4 * i].copy_from_slice(word);
    }
    MiningJob::from_stratum_v1(
        String::try_from("0").unwrap_or_default(),
        &extranonce2,
        VERSION as i32,
        prev_display,
        merkle_root,
        NTIME,
        NBITS,
        crate::job::BIP320_MASK,
        // the self-test makes no shares
        0.0,
    )
}

/// The chips' difficulty during the self-test: an eighth of `usual`, for about eight nonces a
/// second.
pub fn difficulty(usual: u32) -> u32 {
    (usual >> 3).max(1)
}

/// The total hashrate the self-test expects (GH/s): the share `target` of the chips' theoretical
/// hashrate.
pub fn expected_ghs(frequency_mhz: f32, small_cores: u16, asics: u8, target: f32) -> f32 {
    frequency_mhz * f32::from(small_cores) * f32::from(asics) / 1000.0 * target
}

/// Whether `value` is within `tolerance` (a fraction) of `target`.
pub fn within(value: f32, target: f32, tolerance: f32) -> bool {
    let margin = target * tolerance;
    value >= target - margin && value <= target + margin
}

/// What a hash domain's counter tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DomainStatus {
    Ok,
    /// Its hashrate is off its share of the expected hashrate.
    Fail,
    /// Its counter gives implausible values: the nonces tell the total hashrate.
    Unreliable,
}

/// The measurements of a hash domain's hashrate during the self-test.
#[derive(Clone, Copy, Debug, Default)]
pub struct DomainAverage {
    sum: f32,
    samples: u32,
    rejected: u32,
}

impl DomainAverage {
    /// Adds a measurement (GH/s). One above three times `expected`, or not a number, is set
    /// aside.
    pub fn sample(&mut self, ghs: f32, expected: f32) {
        if !ghs.is_finite() || ghs > expected * 3.0 {
            self.rejected += 1;
        } else {
            self.sum += ghs;
            self.samples += 1;
        }
    }

    /// The average of the measurements kept (GH/s).
    pub fn average(&self) -> f32 {
        if self.samples > 0 {
            self.sum / self.samples as f32
        } else {
            0.0
        }
    }

    pub fn samples(&self) -> u32 {
        self.samples
    }

    pub fn rejected(&self) -> u32 {
        self.rejected
    }

    /// The verdict, against `expected` (GH/s), the domain's share of the expected hashrate.
    pub fn verdict(&self, expected: f32) -> DomainStatus {
        let total = self.samples + self.rejected;
        // a counter whose values were all set aside is unreliable too
        if total > 0 && self.rejected as f32 / total as f32 >= DOMAIN_REJECTED_RATIO {
            DomainStatus::Unreliable
        } else if self.samples == 0 || !within(self.average(), expected, DOMAIN_TOLERANCE) {
            DomainStatus::Fail
        } else {
            DomainStatus::Ok
        }
    }
}

/// The message of failed hash domains, from whether each chip has one.
pub fn domain_failure(failed: &[bool]) -> String<24> {
    let mut message = String::new();
    if failed.len() == 2 && failed.iter().all(|f| *f) {
        let _ = message.push_str("BOTH ASICS DOMAIN:FAIL");
    } else if let Some(chip) = failed.iter().position(|f| *f) {
        let _ = core::fmt::write(&mut message, format_args!("ASIC {chip} DOMAIN:FAIL"));
    } else {
        let _ = message.push_str("DOMAIN:FAIL");
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_job_is_the_notify_of_the_stratum_reference() {
        let job = job(0);
        assert_eq!(job.version, VERSION);
        assert_eq!((job.nbits, job.ntime), (NBITS, NTIME));
        assert_eq!(job.extranonce2.as_slice(), &[0; 8]);
        // the previous block, in display order, ends with the zeros of its proof of work
        assert_eq!(
            &job.prev_blockhash_display()[..8],
            &[0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_ne!(job.merkle_root, self::job(1).merkle_root);
    }

    #[test]
    fn the_difficulty_is_an_eighth() {
        assert_eq!(difficulty(256), 32);
        assert_eq!(difficulty(4), 1);
        assert_eq!(difficulty(1), 1);
    }

    #[test]
    fn expected_hashrate_of_a_gamma() {
        let ghs = expected_ghs(525.0, 2040, 1, 0.85);
        assert!((ghs - 910.35).abs() < 0.01, "{ghs}");
    }

    #[test]
    fn domain_verdicts() {
        let expected = 250.0;
        let mut ok = DomainAverage::default();
        for ghs in [240.0, 260.0, 250.0] {
            ok.sample(ghs, expected);
        }
        assert_eq!(ok.verdict(expected), DomainStatus::Ok);

        let mut low = DomainAverage::default();
        low.sample(100.0, expected);
        assert_eq!(low.verdict(expected), DomainStatus::Fail);
        // no measurement at all fails too
        assert_eq!(
            DomainAverage::default().verdict(expected),
            DomainStatus::Fail
        );

        let mut wild = DomainAverage::default();
        wild.sample(250.0, expected);
        wild.sample(250.0, expected);
        wild.sample(5_000.0, expected);
        assert_eq!(wild.rejected(), 1);
        assert_eq!(wild.verdict(expected), DomainStatus::Unreliable);

        let mut nan = DomainAverage::default();
        nan.sample(f32::NAN, expected);
        assert_eq!(nan.verdict(expected), DomainStatus::Unreliable);
    }

    #[test]
    fn domain_failure_messages() {
        assert_eq!(domain_failure(&[true, true]), "BOTH ASICS DOMAIN:FAIL");
        assert_eq!(domain_failure(&[false, true]), "ASIC 1 DOMAIN:FAIL");
        assert_eq!(
            domain_failure(&[false, false, true, true, false, false]),
            "ASIC 2 DOMAIN:FAIL"
        );
        assert_eq!(domain_failure(&[]), "DOMAIN:FAIL");
    }

    #[test]
    fn tolerances() {
        assert!(within(1150.0, 1150.0, CORE_VOLTAGE_TOLERANCE));
        assert!(within(1265.0, 1150.0, CORE_VOLTAGE_TOLERANCE));
        assert!(!within(1266.0, 1150.0, CORE_VOLTAGE_TOLERANCE));
        assert!(!within(1000.0, 1150.0, CORE_VOLTAGE_TOLERANCE));
    }
}
