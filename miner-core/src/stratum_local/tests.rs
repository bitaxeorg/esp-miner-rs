extern crate std;

use stratum_local::{
    build_block_header, decode_frame, validate_share_protocol, MiningJob as WireJob, StratumMessage,
};

use super::*;

const SESSION: [u8; 2] = [0xab, 0xcd];
/// A P2WPKH output script.
const PAYOUT: [u8; 22] = [
    0x00, 0x14, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
];
/// The template's output: a witness commitment, 0 sat.
const COMMITMENT: [u8; 47] = {
    let mut out = [0u8; 47];
    out[8] = 38;
    out[9] = 0x6a;
    out[10] = 0x24;
    out[11] = 0xaa;
    out[12] = 0x21;
    out[13] = 0xa9;
    out[14] = 0xed;
    out
};
const PATH: [u8; 64] = {
    let mut path = [0x11u8; 64];
    let mut i = 32;
    while i < 64 {
        path[i] = 0x22;
        i += 1;
    }
    path
};

/// A template at height 100 that leaves its whole reward to the miner, as it comes off the wire.
fn wire_job(job_id: u32, prev: u8, script_sig_len: u8) -> WireJob<'static> {
    WireJob {
        job_id,
        version_rolling_mask: 0x1fff_ffe0,
        coinbase_version: 2,
        coinbase_sequence: 0xffff_ffff,
        coinbase_lock_time: 0,
        script_sig_head: &[0x01, 0x64],
        template_graffiti: b"/sl/",
        script_sig_tail: &[],
        template_vout_count: 1,
        template_vouts: &COMMITMENT,
        merkle_path: &PATH,
        version: 0x2000_0000,
        prev_hash: if prev == 0x33 {
            &[0x33; 32]
        } else {
            &[0x44; 32]
        },
        ntime: 1_700_000_000,
        nbits: 0x207f_ffff,
        height: 100,
        total_sats: 5_000_000_000,
        unallocated_sats: 5_000_000_000,
        tx_count: 3,
        coinbase_weight_budget: 4000,
        graffiti_budget: if script_sig_len > 0 { 0 } else { 20 },
        script_sig_len,
    }
}

/// The job as the session keeps it, after a trip through a frame.
fn job(job_id: u32, prev: u8, script_sig_len: u8) -> Job {
    let mut buf = [0u8; 1024];
    let len = encode_frame(
        &StratumMessage::MiningJob(wire_job(job_id, prev, script_sig_len)),
        &mut buf,
    )
    .unwrap();
    match decode_frame(&buf[..len]).unwrap() {
        StratumMessage::MiningJob(job) => Job::from_wire(&job),
        other => panic!("{other:?}"),
    }
}

fn work() -> Work {
    let mut work = Work::new(&SESSION, Some(&PAYOUT), b"esp-miner-rs");
    work.set_target(512.0, 2);
    assert!(work.new_job(job(7, 0x33, 0)).unwrap());
    work
}

fn share_of(job: &MiningJob, nonce: u32) -> Share {
    Share {
        job_id: job.pool_job_id.clone(),
        extranonce2: job.extranonce2.clone(),
        ntime: job.ntime + 1,
        nonce,
        version: job.version | 0x0000_6000,
        version_bits: Some(0x0000_6000),
        found_us: 0,
    }
}

#[test]
fn each_roll_has_its_own_extranonce_and_merkle_root() {
    let mut work = work();
    let a = work.roll::<Sha256>().unwrap().unwrap();
    let b = work.roll::<Sha256>().unwrap().unwrap();
    assert_eq!(a.pool_job_id, "7:2");
    assert_eq!(a.extranonce2, [0xab, 0xcd, 0, 0, 0, 0]);
    assert_eq!(b.extranonce2, [0xab, 0xcd, 1, 0, 0, 0]);
    assert_ne!(a.merkle_root, b.merkle_root);
    assert_eq!(a.prev_blockhash, [0x33; 32]);
    // the chips roll BIP 320's bits within the server's mask
    assert_eq!(a.version_mask, 0x1fff_e000);
    assert_eq!(a.difficulty, 512.0);
}

#[test]
fn a_share_passes_the_servers_checks() {
    let mut work = work();
    work.roll::<Sha256>().unwrap();
    let job = work.roll::<Sha256>().unwrap().unwrap();
    let share = share_of(&job, 42);
    let mut buf = [0u8; 1024];
    let len = work.submission(&share, 5, &mut buf).unwrap();
    let StratumMessage::SubmitShare(submit) = decode_frame(&buf[..len]).unwrap() else {
        panic!("not a share");
    };
    assert_eq!(
        (submit.share_id, submit.target_id, submit.job_id),
        (5, 2, 7)
    );
    assert_eq!(submit.miner_graffiti, b"esp-miner-rs");
    assert_eq!(submit.miner_vout_count, 1);
    // the server rebuilds the coinbase from the share: the same merkle root, the same header
    let checked = validate_share_protocol(
        &wire_job(7, 0x33, 0),
        &submit,
        &SESSION,
        Some(&[0xff; 32]),
        &[0; 32],
    )
    .unwrap();
    assert_eq!(checked.merkle_root, job.merkle_root);
    let header = build_block_header(
        share.version,
        &job.prev_blockhash,
        &job.merkle_root,
        share.ntime,
        job.nbits,
        share.nonce,
    );
    assert_eq!(checked.header, header);
}

#[test]
fn a_new_block_makes_the_jobs_stale() {
    let mut work = work();
    let first = work.roll::<Sha256>().unwrap().unwrap();
    // a new template of the same block: the job before stays, for its shares
    assert!(!work.new_job(job(8, 0x33, 0)).unwrap());
    let mut buf = [0u8; 1024];
    assert!(work.submission(&share_of(&first, 1), 1, &mut buf).is_some());
    // the extranonce starts again on the new job
    assert_eq!(work.roll::<Sha256>().unwrap().unwrap().extranonce2[2], 0);
    // a new block: the jobs before are gone
    assert!(work.new_job(job(9, 0x44, 0)).unwrap());
    assert!(work.submission(&share_of(&first, 1), 2, &mut buf).is_none());
}

#[test]
fn a_scriptsig_length_set_by_the_server_leaves_out_the_graffiti() {
    let mut work = Work::new(&SESSION, Some(&PAYOUT), b"esp-miner-rs");
    // head 2, template graffiti 4, then 4 bytes of extranonce: 2 for the session, 2 rolled
    work.new_job(job(1, 0x33, 10)).unwrap();
    let a = work.roll::<Sha256>().unwrap().unwrap();
    let b = work.roll::<Sha256>().unwrap().unwrap();
    assert_eq!(a.extranonce2, [0xab, 0xcd, 0, 0]);
    assert_eq!(b.extranonce2, [0xab, 0xcd, 1, 0]);
    let mut buf = [0u8; 1024];
    let len = work.submission(&share_of(&b, 3), 1, &mut buf).unwrap();
    let StratumMessage::SubmitShare(submit) = decode_frame(&buf[..len]).unwrap() else {
        panic!("not a share");
    };
    assert!(submit.miner_graffiti.is_empty());
    validate_share_protocol(
        &wire_job(1, 0x33, 10),
        &submit,
        &SESSION,
        Some(&[0xff; 32]),
        &[0; 32],
    )
    .unwrap();
}

#[test]
fn the_coinbase_tells_its_height_and_payout() {
    let work = work();
    let info = work.coinbase_info(None).unwrap();
    assert_eq!(info.block_height, 100);
    assert_eq!(info.total_value, 5_000_000_000);
    assert!(!work.unpaid());
    let mut unpaid = Work::new(&SESSION, None, b"");
    unpaid.new_job(job(1, 0x33, 0)).unwrap();
    assert!(unpaid.unpaid());
}

#[test]
fn in_flight_share_keeps_original_target_id_after_retarget() {
    let mut work = work(); // rolled under target_id = 2
    let old_job = work.roll::<Sha256>().unwrap().unwrap();
    // Server retargets to target_id = 3 before old_job's share is submitted.
    work.set_target(2048.0, 3);
    let new_job = work.roll::<Sha256>().unwrap().unwrap();

    let mut buf = [0u8; 1024];
    let len = work
        .submission(&share_of(&old_job, 11), 1, &mut buf)
        .unwrap();
    let StratumMessage::SubmitShare(old_submit) = decode_frame(&buf[..len]).unwrap() else {
        panic!("not a share");
    };
    assert_eq!((old_submit.job_id, old_submit.target_id), (7, 2));

    let len = work
        .submission(&share_of(&new_job, 22), 2, &mut buf)
        .unwrap();
    let StratumMessage::SubmitShare(new_submit) = decode_frame(&buf[..len]).unwrap() else {
        panic!("not a share");
    };
    assert_eq!((new_submit.job_id, new_submit.target_id), (7, 3));
}

#[test]
fn invalid_job_is_rejected_without_replacing_active_job() {
    let mut work = work();
    let mut bad = job(8, 0x33, 0);
    bad.nbits = 0;
    assert_eq!(work.new_job(bad), Err(JobPrepError::ZeroNbits));
    assert_eq!(work.newest().unwrap().job_id, 7);

    let mut bad_budget = job(9, 0x33, 0);
    bad_budget.coinbase_weight_budget = 4;
    assert_eq!(
        work.new_job(bad_budget),
        Err(JobPrepError::WeightBudgetExceeded)
    );
    assert_eq!(work.newest().unwrap().job_id, 7);
}

#[test]
fn tight_weight_budget_clamps_rolled_extranonce() {
    let mut work = Work::new(&SESSION, Some(&PAYOUT), b"");
    work.set_target(512.0, 1);
    let mut tight = job(10, 0x33, 0);
    // session (2) + payout txout (8 + 1 + 22 = 31) = 33 bytes = 132 WU.
    // 140 WU leaves room for 2 rolled counter bytes instead of 4.
    tight.coinbase_weight_budget = 140;
    assert!(work.new_job(tight).unwrap());
    let rolled = work.roll::<Sha256>().unwrap().unwrap();
    assert_eq!(rolled.extranonce2, [0xab, 0xcd, 0, 0]);
}

#[test]
fn network_magic_matches_address_network() {
    assert!(network_matches(Network::Main, MAINNET_MAGIC));
    assert!(!network_matches(Network::Main, REGTEST_MAGIC));
    assert!(!network_matches(Network::Main, TESTNET4_MAGIC));
    assert!(network_matches(Network::Test, TESTNET4_MAGIC));
    assert!(network_matches(Network::Test, TESTNET5_MAGIC));
    assert!(network_matches(Network::Test, SIGNET_MAGIC));
    assert!(!network_matches(Network::Test, MAINNET_MAGIC));
    assert!(network_matches(Network::Regtest, REGTEST_MAGIC));
    assert!(!network_matches(Network::Regtest, MAINNET_MAGIC));
}

#[test]
fn sha256_digest_matches_sha2() {
    use digest::Digest as _;
    for len in [0usize, 1, 55, 56, 63, 64, 65, 119, 128, 1000] {
        let data: AllocVec<u8> = (0..len).map(|i| (i * 7 + 3) as u8).collect();
        let ours = Sha256::digest(&data);
        let theirs = sha2::Sha256::digest(&data);
        assert_eq!(ours.as_slice(), theirs.as_slice(), "{len} bytes");
    }
}

#[test]
fn older_or_duplicate_same_tip_job_id_is_ignored() {
    let mut work = work(); // job 7 on prev 0x33
    assert!(!work.new_job(job(10, 0x33, 0)).unwrap());
    assert_eq!(work.newest().unwrap().job_id, 10);

    // Duplicate and older same-tip IDs do not replace job 10.
    assert!(!work.new_job(job(10, 0x33, 0)).unwrap());
    assert!(!work.new_job(job(9, 0x33, 0)).unwrap());
    assert_eq!(work.newest().unwrap().job_id, 10);

    // Wrapping past u32::MAX on the same tip still advances.
    let mut wrap = Work::new(&SESSION, Some(&PAYOUT), b"");
    assert!(wrap.new_job(job(u32::MAX - 1, 0x33, 0)).unwrap());
    assert!(!wrap.new_job(job(u32::MAX, 0x33, 0)).unwrap());
    assert_eq!(wrap.newest().unwrap().job_id, u32::MAX);
    assert!(!wrap.new_job(job(1, 0x33, 0)).unwrap());
    assert_eq!(wrap.newest().unwrap().job_id, 1);

    // A new tip is always accepted regardless of job_id.
    assert!(wrap.new_job(job(1, 0x44, 0)).unwrap());
    assert_eq!(wrap.newest().unwrap().prev_hash, [0x44; 32]);
}
