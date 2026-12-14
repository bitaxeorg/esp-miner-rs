//! Bitcoin addresses and their output scripts: base58check (P2PKH, P2SH), bech32 (segwit
//! version 0) and bech32m (version 1 and later).

use bitcoin_hashes::sha256d;
use heapless::{String, Vec};

/// Longest address text kept (a P2WSH or P2TR address takes 62 characters, 64 on testnet).
pub const ADDRESS_LEN: usize = 90;
/// Longest output script built from an address.
pub const SCRIPT_LEN: usize = 42;

/// The chain an address belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Network {
    Main,
    Test,
    Regtest,
}

impl Network {
    fn hrp(self) -> &'static str {
        match self {
            Network::Main => "bc",
            Network::Test => "tb",
            Network::Regtest => "bcrt",
        }
    }

    fn p2pkh(self) -> u8 {
        match self {
            Network::Main => 0x00,
            _ => 0x6f,
        }
    }

    fn p2sh(self) -> u8 {
        match self {
            Network::Main => 0x05,
            _ => 0xc4,
        }
    }
}

const BASE58: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
const BECH32: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const BECH32_CONST: u32 = 1;
const BECH32M_CONST: u32 = 0x2bc8_30a3;

fn checksum4(payload: &[u8]) -> [u8; 4] {
    let h = sha256d::Hash::hash(payload).to_byte_array();
    [h[0], h[1], h[2], h[3]]
}

/// `version ‖ payload` in base58check.
fn base58check(version: u8, payload: &[u8]) -> Option<String<ADDRESS_LEN>> {
    let mut data: Vec<u8, 40> = Vec::new();
    data.push(version).ok()?;
    data.extend_from_slice(payload).ok()?;
    let sum = checksum4(&data);
    data.extend_from_slice(&sum).ok()?;
    // repeated division by 58, most significant digit last
    let mut digits: Vec<u8, 64> = Vec::new();
    for &byte in &data {
        let mut carry = u32::from(byte);
        for d in digits.iter_mut() {
            carry += u32::from(*d) << 8;
            *d = (carry % 58) as u8;
            carry /= 58;
        }
        while carry > 0 {
            digits.push((carry % 58) as u8).ok()?;
            carry /= 58;
        }
    }
    let mut out = String::new();
    for _ in data.iter().take_while(|&&b| b == 0) {
        out.push('1').ok()?;
    }
    for &d in digits.iter().rev() {
        out.push(char::from(BASE58[usize::from(d)])).ok()?;
    }
    Some(out)
}

/// The version and payload of a base58check text.
pub(crate) fn base58check_decode(text: &str) -> Option<(u8, Vec<u8, 40>)> {
    let mut bytes: Vec<u8, 40> = Vec::new();
    for c in text.bytes() {
        let mut carry = BASE58.iter().position(|&b| b == c)? as u32;
        for b in bytes.iter_mut() {
            carry += u32::from(*b) * 58;
            *b = carry as u8;
            carry >>= 8;
        }
        while carry > 0 {
            bytes.push(carry as u8).ok()?;
            carry >>= 8;
        }
    }
    for _ in text.bytes().take_while(|&c| c == b'1') {
        bytes.push(0).ok()?;
    }
    bytes.reverse();
    if bytes.len() < 5 {
        return None;
    }
    let (data, sum) = bytes.split_at(bytes.len() - 4);
    if checksum4(data) != sum {
        return None;
    }
    let (&version, payload) = data.split_first()?;
    Some((version, Vec::from_slice(payload).ok()?))
}

fn polymod(values: impl Iterator<Item = u8>) -> u32 {
    const GEN: [u32; 5] = [
        0x3b6a_57b2,
        0x2650_8e6d,
        0x1ea1_19fa,
        0x3d42_33dd,
        0x2a14_62b3,
    ];
    let mut chk = 1u32;
    for v in values {
        let top = chk >> 25;
        chk = (chk & 0x01ff_ffff) << 5 ^ u32::from(v);
        for (i, g) in GEN.iter().enumerate() {
            if (top >> i) & 1 != 0 {
                chk ^= g;
            }
        }
    }
    chk
}

fn hrp_expand(hrp: &str) -> impl Iterator<Item = u8> + '_ {
    hrp.bytes()
        .map(|c| c >> 5)
        .chain(core::iter::once(0))
        .chain(hrp.bytes().map(|c| c & 31))
}

/// Regroups `data` from `from`-bit to `to`-bit groups.
fn convert_bits<const N: usize>(data: &[u8], from: u32, to: u32, pad: bool) -> Option<Vec<u8, N>> {
    let mut acc = 0u32;
    let mut bits = 0u32;
    let mut out = Vec::new();
    let max = (1u32 << to) - 1;
    for &v in data {
        if u32::from(v) >> from != 0 {
            return None;
        }
        acc = acc << from | u32::from(v);
        bits += from;
        while bits >= to {
            bits -= to;
            out.push(((acc >> bits) & max) as u8).ok()?;
        }
    }
    if pad {
        if bits > 0 {
            out.push(((acc << (to - bits)) & max) as u8).ok()?;
        }
    } else if bits >= from || ((acc << (to - bits)) & max) != 0 {
        return None;
    }
    Some(out)
}

/// The segwit address of `program` for witness `version`.
fn segwit_encode(hrp: &str, version: u8, program: &[u8]) -> Option<String<ADDRESS_LEN>> {
    let mut data: Vec<u8, 64> = Vec::new();
    data.push(version).ok()?;
    data.extend(convert_bits::<64>(program, 8, 5, true)?);
    let constant = if version == 0 {
        BECH32_CONST
    } else {
        BECH32M_CONST
    };
    let check = polymod(hrp_expand(hrp).chain(data.iter().copied()).chain([0u8; 6])) ^ constant;
    let mut out = String::new();
    out.push_str(hrp).ok()?;
    out.push('1').ok()?;
    for &d in &data {
        out.push(char::from(BECH32[usize::from(d)])).ok()?;
    }
    for i in 0..6 {
        out.push(char::from(BECH32[((check >> (5 * (5 - i))) & 31) as usize]))
            .ok()?;
    }
    Some(out)
}

/// The witness version and program of a segwit address of `hrp`.
fn segwit_decode(hrp: &str, address: &str) -> Option<(u8, Vec<u8, 40>)> {
    let lower = lowercase(address)?;
    if address.bytes().any(|c| c.is_ascii_lowercase())
        && address.bytes().any(|c| c.is_ascii_uppercase())
    {
        return None;
    }
    let (h, rest) = lower.rsplit_once('1')?;
    if h != hrp || rest.len() < 7 {
        return None;
    }
    let mut data: Vec<u8, 90> = Vec::new();
    for c in rest.bytes() {
        data.push(BECH32.iter().position(|&b| b == c)? as u8).ok()?;
    }
    let check = polymod(hrp_expand(hrp).chain(data.iter().copied()));
    let (&version, values) = data[..data.len() - 6].split_first()?;
    let expected = if version == 0 {
        BECH32_CONST
    } else {
        BECH32M_CONST
    };
    if check != expected || version > 16 {
        return None;
    }
    let program = convert_bits::<40>(values, 5, 8, false)?;
    if !(2..=40).contains(&program.len()) || (version == 0 && ![20, 32].contains(&program.len())) {
        return None;
    }
    Some((version, program))
}

fn lowercase(text: &str) -> Option<String<ADDRESS_LEN>> {
    let mut out = String::new();
    for c in text.chars() {
        out.push(c.to_ascii_lowercase()).ok()?;
    }
    Some(out)
}

/// The network and output script of an address.
pub fn script_of(address: &str) -> Option<(Network, Vec<u8, SCRIPT_LEN>)> {
    let address = address.trim();
    for network in [Network::Regtest, Network::Main, Network::Test] {
        let Some((version, program)) = segwit_decode(network.hrp(), address) else {
            continue;
        };
        let mut script = Vec::new();
        // OP_0, or OP_1 to OP_16
        script
            .push(if version == 0 { 0 } else { 0x50 + version })
            .ok()?;
        script.push(program.len() as u8).ok()?;
        script.extend_from_slice(&program).ok()?;
        return Some((network, script));
    }
    let (version, payload) = base58check_decode(address)?;
    if payload.len() != 20 {
        return None;
    }
    let mut script = Vec::new();
    let network = match version {
        0x00 | 0x05 => Network::Main,
        0x6f | 0xc4 => Network::Test,
        _ => return None,
    };
    if version == 0x00 || version == 0x6f {
        script.extend_from_slice(&[0x76, 0xa9, 0x14]).ok()?;
        script.extend_from_slice(&payload).ok()?;
        script.extend_from_slice(&[0x88, 0xac]).ok()?;
    } else {
        script.extend_from_slice(&[0xa9, 0x14]).ok()?;
        script.extend_from_slice(&payload).ok()?;
        script.push(0x87).ok()?;
    }
    Some((network, script))
}

fn hex_into(out: &mut String<ADDRESS_LEN>, bytes: &[u8]) {
    for b in bytes {
        let _ = out.push(char::from(b"0123456789abcdef"[usize::from(b >> 4)]));
        let _ = out.push(char::from(b"0123456789abcdef"[usize::from(b & 15)]));
    }
}

/// The address an output script pays, as text: an address for the standard scripts,
/// `OP_RETURN: ` and its printable data, else `UNKNOWN:` and the script's first bytes in hex.
pub fn address_of(script: &[u8], network: Network) -> String<ADDRESS_LEN> {
    let address = match script {
        [0x76, 0xa9, 0x14, hash @ .., 0x88, 0xac] if hash.len() == 20 => {
            base58check(network.p2pkh(), hash)
        }
        [0xa9, 0x14, hash @ .., 0x87] if hash.len() == 20 => base58check(network.p2sh(), hash),
        [0x00, len, program @ ..]
            if usize::from(*len) == program.len() && matches!(len, 20 | 32) =>
        {
            segwit_encode(network.hrp(), 0, program)
        }
        [v @ 0x51..=0x60, len, program @ ..]
            if usize::from(*len) == program.len() && (2..=40).contains(len) =>
        {
            segwit_encode(network.hrp(), v - 0x50, program)
        }
        _ => None,
    };
    if let Some(address) = address {
        return address;
    }
    let mut out = String::new();
    if let [0x6a, rest @ ..] = script {
        let _ = out.push_str("OP_RETURN: ");
        // one small push of the rest: its data
        let data = match rest {
            [n, data @ ..] if (1..=0x4b).contains(n) && usize::from(*n) == data.len() => data,
            _ => rest,
        };
        for &b in data {
            let c = if (0x20..0x7f).contains(&b) {
                char::from(b)
            } else {
                '.'
            };
            if out.push(c).is_err() {
                break;
            }
        }
        return out;
    }
    let _ = out.push_str("UNKNOWN:");
    hex_into(&mut out, &script[..script.len().min(32)]);
    out
}

/// The addresses in a pool user name (an address, `address.worker`, ...): their network and
/// output scripts.
pub fn user_scripts(user: &str) -> Vec<(Network, Vec<u8, SCRIPT_LEN>), 2> {
    let mut scripts = Vec::new();
    for word in user.split(|c: char| !c.is_ascii_alphanumeric()) {
        if (26..=90).contains(&word.len()) {
            if let Some(script) = script_of(word) {
                if scripts.push(script).is_err() {
                    break;
                }
            }
        }
    }
    scripts
}

#[cfg(test)]
mod tests {
    use super::*;
    use hex_literal::hex;

    #[test]
    fn base58check_addresses() {
        // the genesis block's output
        let hash = hex!("62e907b15cbf27d5425399ebf6f0fb50ebb88f18");
        let address = base58check(0x00, &hash).unwrap();
        assert_eq!(address, "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa");
        let (network, script) = script_of(&address).unwrap();
        assert_eq!(network, Network::Main);
        assert_eq!(
            script.as_slice(),
            [&[0x76, 0xa9, 0x14][..], &hash, &[0x88, 0xac]].concat()
        );
        assert_eq!(address_of(&script, Network::Main), address);
        // a P2SH, and a corrupted checksum
        let p2sh = base58check(0x05, &[0x11; 20]).unwrap();
        assert!(p2sh.starts_with('3'));
        assert_eq!(
            address_of(&script_of(&p2sh).unwrap().1, Network::Main),
            p2sh
        );
        assert!(script_of("1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNb").is_none());
    }

    #[test]
    fn bech32_and_bech32m_addresses() {
        // BIP 173 and BIP 350
        let cases: [(&str, &[u8]); 3] = [
            (
                "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4",
                &hex!("0014751e76e8199196d454941c45d1b3a323f1433bd6"),
            ),
            (
                "bc1qrp33g0q5c5txsp9arysrx4k6zdkfs4nce4xj0gdcccefvpysxf3qccfmv3",
                &hex!("00201863143c14c5166804bd19203356da136c985678cd4d27a1b8c6329604903262"),
            ),
            (
                "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqzk5jj0",
                &hex!("512079be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"),
            ),
        ];
        for (address, script) in cases {
            let (network, decoded) = script_of(address).unwrap_or_else(|| panic!("{address}"));
            assert_eq!((network, decoded.as_slice()), (Network::Main, script));
            assert_eq!(address_of(script, Network::Main), address);
        }
        // upper case is fine, mixed case is not; a version 1 address with the bech32 checksum
        assert!(script_of("BC1QW508D6QEJXTDG4Y5R3ZARVARY0C5XW7KV8F3T4").is_some());
        assert!(script_of("bc1Qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4").is_none());
        assert!(
            script_of("bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqh2y7hd").is_none()
        );
        // regtest
        let (network, _) = script_of(&segwit_encode("bcrt", 0, &[7; 20]).unwrap()).unwrap();
        assert_eq!(network, Network::Regtest);
    }

    #[test]
    fn other_scripts_as_text() {
        assert_eq!(
            address_of(&hex!("6a0548656c6c6f"), Network::Main),
            "OP_RETURN: Hello"
        );
        assert_eq!(
            address_of(&hex!("6a24aa21a9ed00ff"), Network::Main),
            "OP_RETURN: $.!...."
        );
        assert_eq!(address_of(&[0x51], Network::Main), "UNKNOWN:51");
    }

    #[test]
    fn addresses_in_user_names() {
        let s = user_scripts("bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4.rig1");
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].0, Network::Main);
        assert!(user_scripts("my-account.worker").is_empty());
    }
}
