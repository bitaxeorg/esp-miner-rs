use alloc::{string::String, vec, vec::Vec};

use super::*;

fn document(activity: &Activity) -> String {
    let mut out = String::new();
    let mut pieces = activity.pieces();
    while pieces.next_into(&mut out) {}
    out
}

fn window(chips: usize, small_cores: usize) -> Activity {
    Activity::new(
        vec![0; Activity::buffer_len(chips)].into_boxed_slice(),
        chips,
        small_cores,
    )
}

#[test]
fn the_core_is_the_first_response_byte_without_its_low_bit() {
    // response bytes 2 to 5: 0xF3 first, so core 0x79
    assert_eq!(core_of(u32::from_le_bytes([0xF3, 0x12, 0x34, 0x56])), 0x79);
    assert_eq!(core_of(0), 0);
}

#[test]
fn difficulty_1_is_the_top_32_bits_clear() {
    let mut hash = [0xFF; 32];
    hash[28..].copy_from_slice(&[0; 4]);
    assert!(meets_difficulty_1(&hash));
    hash[31] = 1;
    assert!(!meets_difficulty_1(&hash));
}

#[test]
fn nonces_are_counted_by_chip_core_and_small_core() {
    let mut a = window(2, 16);
    a.record(Some(0), 5, 3, true);
    a.record(Some(0), 5, 3, true);
    a.record(Some(1), 127, 15, false);
    a.record(None, 0, 0, true);
    // a chip beyond those counted is unknown
    a.record(Some(7), 0, 0, true);
    assert_eq!(a.nonces(), (4, 1));
    assert_eq!(a.count(true, 0, 5, 3), 2);
    assert_eq!(a.count(false, 1, 127, 15), 1);
    assert_eq!(a.count(true, 1, 127, 15), 0);
    assert_eq!(a.count(true, 2, 0, 0), 2);
}

#[test]
fn a_window_is_written_as_its_member() {
    let mut a = window(1, 8);
    a.status.push_str("done").unwrap();
    a.duration_ms = 60_000;
    a.frequency = 485.0;
    a.version_mask = 0x1FFF_E000;
    a.jobs = 300;
    a.reading(
        0,
        vec![ChipCounters {
            total: Some(10),
            domains: Some(heapless::Vec::from_slice(&[1, 2, 3, 4]).unwrap()),
            errors: Some(0),
        }],
    );
    a.reading(30_000, vec![ChipCounters::default()]);
    a.reading(60_000, vec![ChipCounters::default()]);
    a.record(Some(0), 1, 2, true);
    a.record(None, 3, 4, false);
    let out = document(&a);
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["status"], "done");
    assert_eq!(parsed["duration"], 60_000);
    assert_eq!(parsed["versionMask"], "1fffe000");
    assert_eq!(parsed["smallCores"], 8);
    assert_eq!(
        (parsed["valid"].clone(), parsed["invalid"].clone()),
        (1.into(), 1.into())
    );
    // the first reading and the last
    let readings = parsed["readings"].as_array().unwrap();
    assert_eq!(readings.len(), 2);
    assert_eq!(readings[0]["chips"][0]["domains"][3], 4);
    assert_eq!(readings[1]["time"], 60_000);
    assert_eq!(readings[1]["chips"][0]["total"], serde_json::Value::Null);
    // a row per chip and one for no known chip, 4 hex digits a count
    let valid: Vec<&str> = parsed["validCounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap())
        .collect();
    assert_eq!(valid.len(), 2);
    assert!(valid.iter().all(|r| r.len() == 4 * 128 * 8));
    let at = 4 * (8 + 2);
    assert_eq!(&valid[0][at..at + 4], "0001");
    let invalid = parsed["invalidCounts"][1].as_str().unwrap();
    let at = 4 * (3 * 8 + 4);
    assert_eq!(&invalid[at..at + 4], "0001");
    assert_eq!(parsed["rx"], "");
}

#[test]
fn counts_saturate_and_the_first_bytes_received_are_kept() {
    let mut a = window(1, 16);
    for _ in 0..70_000 {
        a.record(Some(0), 0, 0, true);
    }
    assert_eq!(a.count(true, 0, 0, 0), u16::MAX);
    a.set_rx(&[0xAA, 0x55, 0x01]);
    let parsed: serde_json::Value = serde_json::from_str(&document(&a)).unwrap();
    assert_eq!(parsed["rx"], "aa5501");
    a.set_rx(&vec![0x5A; RX_HEAD + 10]);
    let parsed: serde_json::Value = serde_json::from_str(&document(&a)).unwrap();
    assert_eq!(parsed["rx"].as_str().unwrap().len(), 2 * RX_HEAD);
}

#[test]
fn a_small_buffer_keeps_fewer_chips() {
    let a = Activity::new(vec![0; Activity::buffer_len(2)].into_boxed_slice(), 6, 16);
    assert_eq!(a.chips(), 2);
    let none = Activity::new(vec![0; 10].into_boxed_slice(), 1, 16);
    assert_eq!(none.chips(), 0);
}

#[test]
fn a_window_without_memory_writes_zero_counts() {
    let mut a = Activity::new(Box::new([]), 0, 1);
    a.record(Some(0), 3, 0, true);
    a.set_rx(&[0xAA, 0x55]);
    assert_eq!(a.count(true, 0, 3, 0), 0);
    let parsed: serde_json::Value = serde_json::from_str(&document(&a)).unwrap();
    assert_eq!(parsed["chips"], 0);
    let rows = parsed["validCounts"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0], "0000".repeat(CORE_IDS));
    assert_eq!(parsed["invalidCounts"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["rx"], "");
}
