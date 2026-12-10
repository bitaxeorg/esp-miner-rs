use alloc::{string::String, vec, vec::Vec};

use super::*;

fn document(scan: &CoreScan) -> String {
    let mut out = String::new();
    let mut pieces = scan.pieces();
    while pieces.next_into(&mut out) {}
    out
}

#[test]
fn the_plan_reads_every_register_then_each_core() {
    let plan: Vec<CoreRead> = plan(128).collect();
    assert_eq!(plan.len(), plan_len(128));
    assert_eq!(plan.len(), 35 + 128 * 3);
    // every register on all the cores, in order
    for (i, read) in plan[..32].iter().enumerate() {
        assert_eq!(read.reg as usize, i);
        assert_eq!(read.core, None);
    }
    assert_eq!(plan[0].control(), 0x8000_0000);
    assert_eq!(plan[13].control(), 0x8000_0D00);
    // the hash clock counter once its clock runs
    let counter = plan[4];
    assert_eq!(counter.control(), 0x8000_0400);
    let measure = counter.measure.unwrap();
    assert_eq!(measure.control(measure.value), 0x8000_8301);
    assert_eq!(measure.control(measure.undo), 0x8000_8300);
    // the four process monitors
    let monitors: Vec<u32> = [plan[16], plan[32], plan[33], plan[34]]
        .iter()
        .map(|r| {
            let m = r.measure.unwrap();
            assert_eq!(m.value, r.data);
            assert_eq!(m.control(m.value), 0x8000_8F00 | u32::from(r.data));
            r.control()
        })
        .collect();
    assert_eq!(
        monitors,
        [0x8000_1004, 0x8000_1005, 0x8000_1006, 0x8000_1007]
    );
    // then on each core: its two counters and its monitor
    let core_5 = &plan[35 + 5 * 3..35 + 6 * 3];
    assert_eq!(core_5[0].control(), 0x0005_0900);
    assert_eq!(core_5[1].control(), 0x0005_0A00);
    assert_eq!(core_5[2].control(), 0x0005_1006);
    assert_eq!(core_5[2].measure.unwrap().value, 6);
    assert_eq!(plan.last().unwrap().core, Some(127));
}

#[test]
fn one_core_reads_stop_at_the_core_field() {
    assert_eq!(plan_len(432), 35 + 256 * 3);
    assert_eq!(plan(432).last().unwrap().core, Some(255));
    assert_eq!(plan_len(0), 35);
}

#[test]
fn the_buffer_holds_a_frame_from_each_core_of_each_chip() {
    let one = buffer_len(1, 128, 128, usize::MAX);
    assert_eq!(one, 35 * (16 + 11 * 130) + 384 * (16 + 33));
    assert_eq!(buffer_len(6, 128, 128, 64 * 1024), 64 * 1024);
    // the reads on all the cores alone
    assert_eq!(buffer_len(1, 128, 0, usize::MAX), 35 * (16 + 11 * 130));
    assert_eq!(reset_buffer_len(1, 128, usize::MAX), 50 * (16 + 11 * 130));
}

#[test]
fn a_scan_is_written_as_its_member() {
    let mut scan = CoreScan::new(vec![0; 256].into_boxed_slice());
    scan.status.push_str("done").unwrap();
    scan.set_chain(1_000_000, 525.0);
    scan.set_misc_control(0xF000_C100, 0xFF0F_C100);
    scan.set_ticket_mask(0xFFFF_FFFF);
    scan.set_before(&[0xAA, 0x55, 0x01]);
    let mut reads = plan(2);
    let first = reads.next().unwrap();
    assert!(scan.record(&first, &[], &[0xAA, 0x55, 0x00, 0x48]));
    let counter = reads.nth(3).unwrap();
    assert!(scan.record(&counter, &[1, 2, 3], &[4]));
    let one = plan(2).nth(35 + 3 + 2).unwrap();
    assert!(scan.record(&one, &[], &[]));
    assert_eq!(scan.count(), 3);
    let out = document(&scan);
    assert_eq!(
        out,
        "{\"status\":\"done\",\"baud\":1000000,\"frequency\":525,\"miscControl\":\"f000c100\"\
         ,\"miscControlWritten\":\"ff0fc100\",\"ticketMask\":\"ffffffff\",\"responseBefore\":\"aa5501\"\
         ,\"dropped\":0,\"reads\":[\
         {\"reg\":0,\"data\":0,\"core\":null,\"measure\":null,\"rx\":\"\",\"rxDropped\":0,\"latched\":\"aa550048\"},\
         {\"reg\":4,\"data\":0,\"core\":null,\"measure\":{\"reg\":3,\"value\":1,\"undo\":0},\"rx\":\"010203\",\"rxDropped\":0,\"latched\":\"04\"},\
         {\"reg\":16,\"data\":6,\"core\":1,\"measure\":{\"reg\":15,\"value\":6,\"undo\":0},\"rx\":\"\",\"rxDropped\":0,\"latched\":\"\"}]}"
    );
    let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["reads"].as_array().unwrap().len(), 3);
}

#[test]
fn what_does_not_fit_is_counted() {
    let mut scan = CoreScan::new(vec![0; 40].into_boxed_slice());
    let read = plan(1).next().unwrap();
    // the latched answer first, then what is left of the chain's
    assert!(scan.record(&read, &[7; 30], &[9; 4]));
    assert!(!scan.record(&read, &[], &[]));
    assert_eq!((scan.count(), scan.dropped()), (1, 1));
    let parsed: serde_json::Value = serde_json::from_str(&document(&scan)).unwrap();
    let kept = &parsed["reads"][0];
    assert_eq!(kept["rx"].as_str().unwrap().len(), 2 * 20);
    assert_eq!(kept["rxDropped"], 10);
    assert_eq!(kept["latched"], "09090909");
    assert_eq!(parsed["dropped"], 1);
}

#[test]
fn an_empty_scan_is_still_a_member() {
    let scan = CoreScan::new(vec![0; 0].into_boxed_slice());
    let parsed: serde_json::Value = serde_json::from_str(&document(&scan)).unwrap();
    assert_eq!(parsed["miscControl"], serde_json::Value::Null);
    assert_eq!(parsed["reads"].as_array().unwrap().len(), 0);
}

#[test]
fn the_reset_plan_tests_the_writes_after_the_reads() {
    let reads: Vec<CoreRead> = plan_reset().collect();
    assert_eq!(reads.len(), plan_reset_len());
    assert_eq!(reads.len(), 35 + 12 + 1 + 2);
    // every register first, nothing written before
    assert_eq!(reads[..35], plan(0).collect::<Vec<_>>()[..]);
    // 0xFF written to register 0 on every core, read; then read again after the undo to 0
    let (write, read_back) = (reads[35], reads[36]);
    let m = write.measure.unwrap();
    assert_eq!(
        (write.reg, m.reg, m.value, m.undo, m.core),
        (0, 0, 0xFF, 0, None)
    );
    assert_eq!(m.control(m.value), 0x8000_80FF);
    assert_eq!((read_back.reg, read_back.measure), (0, None));
    // CORE_EN written on core 5 alone, read on every core
    let one = reads[47];
    let m = one.measure.unwrap();
    assert_eq!((one.reg, one.core, m.core), (2, None, Some(5)));
    assert_eq!(m.control(m.value), 0x0005_82AA);
    assert_eq!(m.control(m.undo), 0x0005_8200);
    // then registers 0 and 2 read with 0xFF in the value field
    assert_eq!(reads[48].control(), 0x8000_00FF);
    assert_eq!(reads[49].control(), 0x8000_02FF);
}

#[test]
fn a_write_to_one_core_is_written_with_its_core() {
    let mut scan = CoreScan::new(vec![0; 128].into_boxed_slice());
    let one = plan_reset().nth(47).unwrap();
    assert!(scan.record(&one, &[1], &[]));
    let parsed: serde_json::Value = serde_json::from_str(&document(&scan)).unwrap();
    assert_eq!(
        parsed["reads"][0]["measure"],
        serde_json::json!({"reg": 2, "value": 170, "undo": 0, "core": 5})
    );
}
