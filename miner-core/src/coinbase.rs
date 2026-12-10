//! What the coinbase of a job tells: block height, miner tag, and who it pays.

use heapless::{String, Vec};

use crate::address::{self, Network, ADDRESS_LEN};

/// Longest scriptsig text kept.
pub const SCRIPTSIG_LEN: usize = 99;

/// Offset of the scriptsig length in the coinbase: after the version (4), the input count (1),
/// the previous output hash (32) and index (4).
const SCRIPTSIG_LEN_OFFSET: usize = 41;

/// The script opcodes pushing the numbers 1 and 16.
const OP_1: u8 = 0x51;
const OP_16: u8 = 0x60;

/// Outputs listed at most: the miner's and the largest; the others are only counted.
pub const MAX_OUTPUTS: usize = 6;

/// An output of the coinbase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub value: u64,
    /// The address it pays, or a description of its script.
    pub address: String<ADDRESS_LEN>,
    /// It pays the miner (the address in the pool user name).
    pub is_user: bool,
}

/// Whether the coinbase pays the miner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayoutStatus {
    /// An output pays the address of the pool user name.
    Verified,
    /// None does.
    NotFound,
    /// The user name holds no address (the pool keeps accounts).
    NotApplicable,
    /// The outputs could not be read.
    Unknown,
}

impl PayoutStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            PayoutStatus::Verified => "verified",
            PayoutStatus::NotFound => "not_found",
            PayoutStatus::NotApplicable => "not_applicable",
            PayoutStatus::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoinbaseInfo {
    /// Block height (BIP 34), at the start of the scriptsig.
    pub block_height: u32,
    /// The rest of the scriptsig as text, non-printable bytes shown as `.`, cut at
    /// [`SCRIPTSIG_LEN`]. Empty when the scriptsig runs past the extranonces in `coinb2` further
    /// than `coinb2` goes.
    pub scriptsig: String<SCRIPTSIG_LEN>,
    /// The outputs kept: the miner's, and the largest.
    pub outputs: Vec<Output, MAX_OUTPUTS>,
    /// The paying outputs not kept, and their value.
    pub others_count: u32,
    pub others_value: u64,
    /// Value of all outputs, and of those paying the miner.
    pub total_value: u64,
    pub user_value: u64,
    pub payout: PayoutStatus,
}

impl CoinbaseInfo {
    /// The miner's part of the coinbase's value, in percent; `None` unless the outputs were read
    /// against the address of the pool user name.
    pub fn user_share_percent(&self) -> Option<f64> {
        let read = matches!(self.payout, PayoutStatus::Verified | PayoutStatus::NotFound);
        (read && self.total_value > 0)
            .then(|| self.user_value as f64 / self.total_value as f64 * 100.0)
    }
}

fn varint(bytes: &[u8], at: &mut usize) -> Option<u64> {
    let first = *bytes.get(*at)?;
    *at += 1;
    let n = match first {
        0xfd => 2,
        0xfe => 4,
        0xff => 8,
        n => return Some(u64::from(n)),
    };
    let v = bytes
        .get(*at..*at + n)?
        .iter()
        .rev()
        .fold(0u64, |v, &b| v << 8 | u64::from(b));
    *at += n;
    Some(v)
}

impl CoinbaseInfo {
    /// Keeps an output: when the list is full, the smallest paying output not the miner's makes
    /// room for a larger one or the miner's; outputs of no value go when it is full.
    fn store(&mut self, output: Output) {
        if !self.outputs.is_full() {
            let _ = self.outputs.push(output);
            return;
        }
        if output.value == 0 {
            return;
        }
        let smallest = self
            .outputs
            .iter()
            .enumerate()
            .filter(|(_, o)| !o.is_user && o.value > 0)
            .min_by_key(|(_, o)| o.value)
            .map(|(i, o)| (i, o.value));
        match smallest {
            Some((i, value)) if output.is_user || output.value > value => {
                self.others_count += 1;
                self.others_value += value;
                self.outputs[i] = output;
            }
            _ => {
                self.others_count += 1;
                self.others_value += output.value;
            }
        }
    }

    /// Reads the outputs from `coinb2` past `offset` (where the scriptsig ends), checking them
    /// against the scripts of the miner's addresses.
    fn read_outputs(
        &mut self,
        coinb2: &[u8],
        offset: usize,
        user: &[(Network, Vec<u8, { address::SCRIPT_LEN }>)],
    ) -> Option<()> {
        let network = user.first().map_or(Network::Main, |u| u.0);
        // past the sequence
        let mut at = offset + 4;
        let count = varint(coinb2, &mut at)?;
        if count == 0 {
            return None;
        }
        for _ in 0..count {
            let value = u64::from_le_bytes(coinb2.get(at..at + 8)?.try_into().ok()?);
            at += 8;
            let len = usize::try_from(varint(coinb2, &mut at)?).ok()?;
            let script = coinb2.get(at..at + len)?;
            at += len;
            self.total_value = self.total_value.checked_add(value)?;
            let is_user = value > 0 && user.iter().any(|(_, s)| s.as_slice() == script);
            if is_user {
                self.user_value += value;
            }
            self.store(Output {
                value,
                address: address::address_of(script, network),
                is_user,
            });
        }
        // then only the lock time
        (coinb2.len() == at + 4).then_some(())
    }
}

/// Block height, scriptsig and outputs of the coinbase made of `coinb1`, the extranonces (of
/// `extranonce1_len` and `extranonce2_len` bytes) and `coinb2`, its outputs checked against the
/// addresses in the pool user name `user` (`None`: not checked). `None` when `coinb1` is too
/// short or the height doesn't take 1 to 4 bytes.
pub fn coinbase_info(
    coinb1: &[u8],
    coinb2: &[u8],
    extranonce1_len: usize,
    extranonce2_len: usize,
    user: Option<&str>,
) -> Option<CoinbaseInfo> {
    let scriptsig_len = usize::from(*coinb1.get(SCRIPTSIG_LEN_OFFSET)?);
    let opcode = *coinb1.get(SCRIPTSIG_LEN_OFFSET + 1)?;
    let height_start = SCRIPTSIG_LEN_OFFSET + 2;
    // the height pushed as BIP 34 wants it, minimally: heights 1 to 16 as `OP_1` to `OP_16`,
    // larger ones as 1 to 4 bytes, little endian; `height_len` counts the bytes after the opcode
    let (block_height, height_len) = match opcode {
        OP_1..=OP_16 => (u32::from(opcode - OP_1 + 1), 0),
        1..=4 => {
            let len = usize::from(opcode);
            let bytes = coinb1.get(height_start..height_start + len)?;
            let height = bytes
                .iter()
                .rev()
                .fold(0u32, |height, &b| height << 8 | u32::from(b));
            (height, len)
        }
        _ => return None,
    };

    let tag_start = height_start + height_len;
    let mut tag_len = scriptsig_len as isize - 1 - height_len as isize;
    let in_coinb1 = coinb1.len() - tag_start;
    if (in_coinb1 as isize) < tag_len {
        // the scriptsig covers the extranonces, which carry no text
        tag_len -= (extranonce1_len + extranonce2_len) as isize;
    }
    let mut scriptsig = String::new();
    if tag_len > 0 {
        let tag_len = (tag_len as usize).min(SCRIPTSIG_LEN);
        let from_coinb1 = in_coinb1.min(tag_len);
        let from_coinb2 = tag_len - from_coinb1;
        if coinb2.len() >= from_coinb2 {
            let bytes = coinb1[tag_start..tag_start + from_coinb1]
                .iter()
                .chain(&coinb2[..from_coinb2]);
            for &b in bytes {
                let c = if (0x20..0x7f).contains(&b) {
                    char::from(b)
                } else {
                    '.'
                };
                let _ = scriptsig.push(c);
            }
        }
    }
    let mut info = CoinbaseInfo {
        block_height,
        scriptsig,
        outputs: Vec::new(),
        others_count: 0,
        others_value: 0,
        total_value: 0,
        user_value: 0,
        payout: PayoutStatus::Unknown,
    };
    // where the scriptsig ends in coinb2, past the extranonces
    let rest = scriptsig_len as isize - 1 - height_len as isize - in_coinb1 as isize;
    let offset = (rest - (extranonce1_len + extranonce2_len) as isize).max(0) as usize;
    let scripts = user.map(address::user_scripts).unwrap_or_default();
    let read = info.read_outputs(coinb2, offset, &scripts);
    info.payout = match (read, user) {
        (None, _) | (_, None) => PayoutStatus::Unknown,
        _ if scripts.is_empty() => PayoutStatus::NotApplicable,
        _ if info.user_value > 0 => PayoutStatus::Verified,
        _ => PayoutStatus::NotFound,
    };
    if read.is_none() {
        info.outputs.clear();
        info.others_count = 0;
        info.others_value = 0;
        info.total_value = 0;
        info.user_value = 0;
    }
    Some(info)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    /// A coinbase start up to the scriptsig: version, one input, null previous output.
    fn coinb1_with(scriptsig_len: u8, scriptsig_start: &[u8]) -> Vec<u8> {
        let mut c = Vec::from([1, 0, 0, 0, 1]);
        c.extend([0; 32]);
        c.extend([0xff; 4]);
        c.push(scriptsig_len);
        c.extend(scriptsig_start);
        c
    }

    #[test]
    fn height_and_tag_across_the_extranonces() {
        // height 870000 (3 bytes), "ab" in coinb1, 4 + 8 bytes of extranonces, "cd" in coinb2
        let coinb1 = coinb1_with(1 + 3 + 2 + 12 + 2, &[3, 0x70, 0x46, 0x0d, b'a', b'b']);
        let coinb2 = [b'c', b'd', 0xff, 0xff, 0xff, 0xff];
        let info = coinbase_info(&coinb1, &coinb2, 4, 8, None).unwrap();
        assert_eq!(info.block_height, 870_000);
        assert_eq!(info.scriptsig, "abcd");
    }

    #[test]
    fn non_printable_bytes_show_as_dots() {
        let coinb1 = coinb1_with(1 + 1 + 3, &[1, 42, b'x', 0x00, b'y']);
        let info = coinbase_info(&coinb1, &[], 4, 8, None).unwrap();
        assert_eq!(info.block_height, 42);
        assert_eq!(info.scriptsig, "x.y");
    }

    #[test]
    fn heights_up_to_16_are_opcodes() {
        let coinb1 = coinb1_with(1 + 2, &[0x51, b'a', b'b']);
        let info = coinbase_info(&coinb1, &[], 4, 8, None).unwrap();
        assert_eq!(info.block_height, 1);
        assert_eq!(info.scriptsig, "ab");
        let coinb1 = coinb1_with(1 + 2 + 12 + 2, &[0x60, b'a', b'b']);
        let coinb2 = [b'c', b'd', 0xff, 0xff, 0xff, 0xff];
        let info = coinbase_info(&coinb1, &coinb2, 4, 8, None).unwrap();
        assert_eq!(info.block_height, 16);
        assert_eq!(info.scriptsig, "abcd");
        // OP_0, a push of more than 4 bytes, OP_RESERVED (0x50) and OP_NOP (0x61) are no height
        for opcode in [0x00, 0x05, 0x50, 0x61] {
            let coinb1 = coinb1_with(1 + 6, &[opcode, 1, 2, 3, 4, 5, 6]);
            assert_eq!(coinbase_info(&coinb1, &[], 4, 8, None), None);
        }
    }

    #[test]
    fn short_coinbases_tell_nothing() {
        assert_eq!(coinbase_info(&[0; 41], &[], 4, 8, None), None);
        let coinb1 = coinb1_with(5, &[5, 1, 2, 3, 4, 5]);
        assert_eq!(coinbase_info(&coinb1, &[], 4, 8, None), None);
    }

    const USER: &str = "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4";
    const USER_SCRIPT: [u8; 22] = hex_literal::hex!("0014751e76e8199196d454941c45d1b3a323f1433bd6");

    /// coinb2 with "cd" ending the scriptsig, then the sequence and `outputs`, then the lock
    /// time.
    fn coinb2_with(outputs: &[(u64, &[u8])]) -> Vec<u8> {
        let mut c = Vec::from([b'c', b'd', 0xff, 0xff, 0xff, 0xff, outputs.len() as u8]);
        for (value, script) in outputs {
            c.extend(value.to_le_bytes());
            c.push(script.len() as u8);
            c.extend(*script);
        }
        c.extend([0; 4]);
        c
    }

    fn info(outputs: &[(u64, &[u8])], user: Option<&str>) -> CoinbaseInfo {
        let coinb1 = coinb1_with(1 + 3 + 2 + 12 + 2, &[3, 0x70, 0x46, 0x0d, b'a', b'b']);
        coinbase_info(&coinb1, &coinb2_with(outputs), 4, 8, user).unwrap()
    }

    #[test]
    fn outputs_and_the_payout() {
        let pool = [
            0xa9, 0x14, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 0x87,
        ];
        let commitment = hex_literal::hex!(
            "6a24aa21a9ed0000000000000000000000000000000000000000000000000000000000000000"
        );
        let outputs: [(u64, &[u8]); 3] = [
            (300_000_000, &USER_SCRIPT),
            (12_500_000, &pool),
            (0, &commitment),
        ];
        let i = info(&outputs, Some(&std::format!("{USER}.worker")));
        assert_eq!(i.scriptsig, "abcd");
        assert_eq!(i.payout, PayoutStatus::Verified);
        assert_eq!((i.total_value, i.user_value), (312_500_000, 300_000_000));
        assert_eq!(i.user_share_percent(), Some(96.0));
        assert_eq!(i.outputs.len(), 3);
        assert_eq!(i.outputs[0].address, USER);
        assert!(i.outputs[0].is_user && !i.outputs[1].is_user);
        assert!(i.outputs[1].address.starts_with('3'));
        assert!(i.outputs[2].address.starts_with("OP_RETURN: "));
        // another address, an account, no user
        let other = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
        assert_eq!(info(&outputs, Some(other)).payout, PayoutStatus::NotFound);
        assert_eq!(info(&outputs, Some(other)).user_share_percent(), Some(0.0));
        assert_eq!(
            info(&outputs, Some("account.rig")).payout,
            PayoutStatus::NotApplicable
        );
        assert_eq!(
            info(&outputs, Some("account.rig")).user_share_percent(),
            None
        );
        assert_eq!(info(&outputs, None).payout, PayoutStatus::Unknown);
    }

    #[test]
    fn many_outputs_keep_the_miner_and_the_largest() {
        let small = [
            0x00, 0x14, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
        ];
        let mut outputs: Vec<(u64, &[u8])> = (1..=9u64).map(|v| (v * 1000, &small[..])).collect();
        outputs.push((500, &USER_SCRIPT));
        let i = info(&outputs, Some(USER));
        assert_eq!(i.outputs.len(), MAX_OUTPUTS);
        assert!(i.outputs.iter().any(|o| o.is_user && o.value == 500));
        let kept: u64 = i.outputs.iter().map(|o| o.value).sum();
        assert_eq!(kept + i.others_value, i.total_value);
        assert_eq!(i.others_count, 10 - MAX_OUTPUTS as u32);
        // the largest five paying outputs and the miner's
        assert!(i
            .outputs
            .iter()
            .filter(|o| !o.is_user)
            .all(|o| o.value >= 5000));
        assert_eq!(i.payout, PayoutStatus::Verified);
    }

    #[test]
    fn unreadable_outputs_are_unknown() {
        let coinb1 = coinb1_with(1 + 3 + 2 + 12 + 2, &[3, 0x70, 0x46, 0x0d, b'a', b'b']);
        let mut coinb2 = coinb2_with(&[(5, &USER_SCRIPT)]);
        coinb2.push(0);
        let i = coinbase_info(&coinb1, &coinb2, 4, 8, Some(USER)).unwrap();
        assert_eq!(i.payout, PayoutStatus::Unknown);
        assert!(i.outputs.is_empty() && i.total_value == 0);
        assert_eq!(i.scriptsig, "abcd");
    }
}
