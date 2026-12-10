use alloc::{string::String, vec};

use hex_literal::hex;

use super::*;

#[test]
fn the_read_command_carries_its_crc() {
    assert_eq!(read_command(0x00), hex!("55aa520500000a"));
    // a write the chips were sent: its last byte is the CRC of the bytes after the preamble
    let write = hex!("55aa510900a49000ffff1c");
    assert_eq!(crc5(&write[2..10]), write[10]);
}

#[test]
fn answers_are_whole_frames_of_9_or_11_bytes() {
    // a BM1366 at reset, two BM1372 at reset and once brought up
    assert_eq!(frame_length(&hex!("aa551366000000000c")), 9);
    assert_eq!(
        frame_length(&hex!("aa5513720000000017aa5513720000000017")),
        9
    );
    assert_eq!(
        frame_length(&hex!("aa55137200000000000007aa5513720010100000001e")),
        11
    );
    // a damaged byte, a cut frame, nothing
    assert_eq!(frame_length(&hex!("aa551366000000010c")), 0);
    assert_eq!(frame_length(&hex!("aa551366000000000caa55")), 0);
    assert_eq!(frame_length(&[]), 0);
}

fn header() -> Header {
    Header {
        firmware: "esp-miner-rs 0.2.0".try_into().unwrap(),
        board_version: "204",
        family: "Ultra",
        asic_model: "BM1366",
        asic_count: 1,
        voltage_domains: 1,
        core_voltage: 1200,
        frequency: 485.5,
    }
}

/// A dump with room for one 11-byte frame a register.
fn small(start_ms: u64) -> Dump {
    Dump::new(
        header(),
        vec![0; SCANS * REGISTERS * 11].into_boxed_slice(),
        TxLog::new(start_ms, vec![0; 256].into_boxed_slice()),
    )
}

/// A dump without scans, for the report's tests.
pub(crate) fn dump() -> Dump {
    small(0)
}

fn document(dump: &Dump) -> String {
    let mut out = String::new();
    let mut pieces = dump.pieces();
    while pieces.next_into(&mut out) {}
    out
}

#[test]
fn a_dump_is_written_as_the_register_dump_document() {
    let mut dump = small(1_000);
    assert!(dump.begin_scan("reset", 0, 115_200, 1180, 0.0));
    dump.record(0, &hex!("aa551366000000000c"));
    assert_eq!(dump.expected(), 9);
    for reg in 1..=255u8 {
        if reg == 8 {
            dump.record(reg, &hex!("aa55c0540161000805"));
        } else {
            dump.record(reg, &[]);
        }
    }
    assert_eq!(
        dump.summary(),
        Some(ScanSummary {
            baud: 115_200,
            chip_count: 1,
            chip_id: 0x1366,
            frame_length: 9,
            answered: 2
        })
    );
    let mut tx = dump.take_tx().unwrap();
    tx.record(1_250, 115_200, &hex!("55aa520500000a"));
    tx.record(1_300, 1_000_000, &hex!("55aa510900a49000ffff1c"));
    dump.put_tx(tx);
    dump.set_init("ok", 1);
    dump.state = State::Done;

    let text = document(&dump);
    let mut rx = String::from("\"aa551366000000000c\"");
    for reg in 1..=255 {
        rx.push(',');
        rx.push_str(if reg == 8 {
            "\"aa55c0540161000805\""
        } else {
            "\"\""
        });
    }
    let expected = String::from(
        "{\"format\":1,\"status\":\"done\",\"error\":\"\",\"firmware\":\"esp-miner-rs 0.2.0\",\
         \"boardVersion\":\"204\",\"family\":\"Ultra\",\"asicModel\":\"BM1366\",\"asicCount\":1,\"voltageDomains\":1,\
         \"coreVoltage\":1200,\"frequency\":485.5,\"initStatus\":\"ok\",\"initChipCount\":1,\"scans\":[\
         {\"stage\":\"reset\",\"pass\":0,\"baud\":115200,\"coreVoltageActual\":1180,\"frequencyActual\":0,\
         \"frameLength\":9,\"chipCount\":1,\"chipId\":\"1366\",\"rx\":[",
    ) + &rx
        + "]}],\"txDropped\":0,\"tx\":[{\"time\":250,\"scan\":1,\"baud\":115200,\"data\":\"55aa520500000a\"},\
           {\"time\":300,\"scan\":1,\"baud\":1000000,\"data\":\"55aa510900a49000ffff1c\"}]}";
    assert_eq!(text, expected);
    assert_eq!(dump.document_length(), expected.len());
}

#[test]
fn a_dump_without_scans_or_frames_is_still_a_document() {
    let mut dump = small(0);
    dump.state = State::Error;
    dump.error = "ASIC reset failed";
    assert!(document(&dump).ends_with(
        "\"initStatus\":\"\",\"initChipCount\":0,\"scans\":[],\"txDropped\":0,\"tx\":[]}"
    ));
    assert!(document(&dump).contains("\"status\":\"error\",\"error\":\"ASIC reset failed\""));
}

#[test]
fn each_register_keeps_its_share_of_the_buffer() {
    // room for 11 bytes a register: a longer answer is cut, the next ones still fit
    let mut dump = small(0);
    for pass in 0..SCANS as u8 {
        assert!(dump.begin_scan("reset", pass, 115_200, 0, 0.0));
        for reg in 0..=255u8 {
            dump.record(reg, &[0xAB; RX_MAX]);
        }
        assert_eq!(dump.summary().unwrap().answered, REGISTERS);
    }
    assert!(!dump.begin_scan("init", 0, 1_000_000, 0, 0.0));
    let text = document(&dump);
    let long = String::from("\"") + &"ab".repeat(11) + "\"";
    assert_eq!(text.matches(long.as_str()).count(), SCANS * REGISTERS);
}

#[test]
fn frames_beyond_the_log_are_counted_as_dropped() {
    let mut tx = TxLog::new(0, vec![0; 32].into_boxed_slice());
    tx.record(1, 115_200, &[1; 20]);
    tx.record(2, 115_200, &[2; 20]);
    tx.record(3, 115_200, &[3; RX_MAX + 1]);
    tx.record(4, 115_200, &[]);
    assert_eq!((tx.count(), tx.dropped()), (1, 2));
}

#[test]
fn text_is_kept_inside_its_json_string() {
    let mut dump = small(0);
    dump.set_init("Chain error: \"Io\"\\\n", 0);
    assert!(document(&dump).contains("\"initStatus\":\"Chain error: Io\""));
}
