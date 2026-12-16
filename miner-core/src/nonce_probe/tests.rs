use alloc::{string::String, vec};

use super::*;

fn document(probe: &Probe) -> String {
    let mut out = String::new();
    let mut pieces = probe.pieces();
    while pieces.next_into(&mut out) {
        assert!(out.len() < 1 << 20);
    }
    out
}

fn probe(measurements: usize) -> Probe {
    Probe::new(vec![0; buffer_len(measurements)].into_boxed_slice())
}

#[test]
fn the_word_is_the_nonce_bytes_in_wire_order() {
    // response bytes 2 to 5 are 12 34 56 78
    let nonce = u32::from_le_bytes([0x12, 0x34, 0x56, 0x78]);
    assert_eq!(word(nonce), 0x1234_5678);
}

#[test]
fn the_other_chips_never_take_a_walked_address() {
    let others: alloc::vec::Vec<u8> = other_addresses().take(7).collect();
    assert_eq!(others, [0x03, 0x05, 0x06, 0x07, 0x09, 0x0A, 0x0B]);
    assert!(other_addresses().all(|a| !ADDRESSES.contains(&a)));
}

#[test]
fn the_offset_walk_sets_bit_31_then_each_low_bit() {
    assert_eq!(offset(0), 0x8000_0000);
    assert_eq!(offset(1), 0x8000_0001);
    assert_eq!(offset(16), 0x8000_8000);
    assert_eq!(measurements(1, true), 1 + 9 + 17);
    assert_eq!(measurements(6, false), 6 + 9);
}

#[test]
fn valid_nonces_give_the_bits_kept_and_the_top_values() {
    let mut p = probe(2);
    assert!(p.begin(Phase::Chip, 0, 0, None, None));
    p.job_sent(3);
    p.record(u32::from_le_bytes([0xF2, 0x10, 0x00, 0x01]), true);
    p.record(u32::from_le_bytes([0x02, 0x10, 0x80, 0x00]), true);
    p.record(0xFFFF_FFFF, false);
    p.record_other_job();
    p.finish(5000);
    let m = &p.measurements()[0];
    assert_eq!((m.valid, m.invalid, m.other_jobs), (2, 1, 1));
    assert_eq!(m.and, 0x0210_0000);
    assert_eq!(m.or, 0xF210_8001);
    assert_eq!(m.job_ids.as_slice(), [3]);
    assert_eq!(p.values(0), 2);
    assert!(p.seen(0, (0xF210_0001u32 >> 17) as u16));
    assert!(p.seen(0, (0x0210_8000u32 >> 17) as u16));
    assert!(!p.seen(0, 0));
    assert!(!p.seen(1, 0));
}

#[test]
fn the_buffer_bounds_the_measurements() {
    let mut p = probe(1);
    assert!(p.begin(Phase::Chip, 0, 0, None, None));
    assert!(!p.begin(Phase::Address, 0, 1, Some(0), Some(true)));
    assert_eq!(p.measurements().len(), 1);
}

#[test]
fn the_member_gives_back_every_measurement() {
    let mut p = probe(3);
    let _ = p.status.push_str("done");
    p.frequency = 525.0;
    p.job = Some(Job {
        version: 0x2000_0000,
        version_mask: 0x1fff_e000,
        prev_blockhash: [0xAB; 32],
        merkle_root: [0xCD; 32],
        ntime: 0x6512_3456,
        nbits: 0x1703_4567,
    });
    p.begin(Phase::Chip, 0, 0, None, None);
    p.job_sent(8);
    p.job_sent(16);
    let first = u32::from_le_bytes([0x80, 0x02, 0x00, 0x00]);
    p.record(first, true);
    p.set_rx(&[0xAA, 0x55, 1, 2, 3]);
    p.finish(4321);
    p.begin(Phase::Address, 0, 0x10, Some(0), Some(false));
    p.finish(0);
    p.begin(Phase::Offset, 0, 0, Some(offset(3)), Some(true));
    p.record(0xFFFF_FFFF, true);
    p.finish(5000);
    let text = document(&p);
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["status"], "done");
    assert_eq!(doc["topBits"], 15);
    assert_eq!(doc["job"]["versionMask"], "1fffe000");
    assert_eq!(doc["job"]["prevHash"], "ab".repeat(32));
    assert_eq!(doc["job"]["ntime"], "65123456");
    let ms = doc["measurements"].as_array().unwrap();
    assert_eq!(ms.len(), 3);
    assert_eq!(ms[0]["phase"], "chip");
    assert_eq!(ms[0]["offset"], serde_json::Value::Null);
    assert_eq!(ms[0]["taken"], serde_json::Value::Null);
    assert_eq!(ms[0]["jobIds"], serde_json::json!([8, 16]));
    assert_eq!(ms[0]["duration"], 4321);
    assert_eq!(ms[0]["and"], "80020000");
    assert_eq!(ms[0]["rx"], "aa55010203");
    let set = crate::pem::base64(ms[0]["set"].as_str().unwrap()).unwrap();
    assert_eq!(set.len(), SET_BYTES);
    let top = 0x8002_0000u32 >> 17;
    for (v, byte) in set.iter().enumerate() {
        for bit in 0..8 {
            assert_eq!(byte >> bit & 1 == 1, v * 8 + bit == top as usize);
        }
    }
    assert_eq!(ms[1]["taken"], false);
    assert_eq!(ms[1]["set"], serde_json::Value::Null);
    assert_eq!(ms[1]["and"], serde_json::Value::Null);
    assert_eq!(ms[2]["offset"], "80000004");
    assert_eq!(ms[2]["or"], "ffffffff");
    let set = crate::pem::base64(ms[2]["set"].as_str().unwrap()).unwrap();
    assert_eq!(set[SET_BYTES - 1], 0x80);
}

#[test]
fn base64_pads_the_last_group() {
    let mut out = String::new();
    write_base64(&mut out, b"Man");
    write_base64(&mut out, b"Ma");
    write_base64(&mut out, b"M");
    assert_eq!(out, "TWFuTWE=TQ==");
}
