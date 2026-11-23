use std::vec::Vec as StdVec;

use datum_client::client::Template as _;
use embedded_bitcoin_rpc::Node;

use super::*;
use crate::header::reversed;

/// A regtest `getblocktemplate` result with seven transactions, legacy and segwit.
const TEMPLATE: &str = include_str!("regtest_template.json");

/// A stream that answers any request with one HTTP response.
struct Response {
    bytes: StdVec<u8>,
    at: usize,
}

impl Response {
    fn template() -> Self {
        let body = std::format!("{{\"result\":{TEMPLATE},\"error\":null,\"id\":1}}");
        let mut bytes = std::format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        bytes.extend_from_slice(body.as_bytes());
        Self { bytes, at: 0 }
    }
}

impl embedded_io_async::ErrorType for Response {
    type Error = embedded_io_async::ErrorKind;
}

impl embedded_io_async::Read for Response {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        // a few bytes at a time, as a network would
        let n = buf.len().min(self.bytes.len() - self.at).min(700);
        buf[..n].copy_from_slice(&self.bytes[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl embedded_io_async::Write for Response {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        Ok(buf.len())
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

fn load(store: &mut TemplateStore) -> Template {
    let mut node = Node::new("node:18443", "user", "pass").unwrap();
    embassy_futures::block_on(node.block_template(&mut Response::template(), store)).unwrap()
}

fn config() -> CoinbaseConfig {
    CoinbaseConfig {
        pool_tag: Vec::from_slice(b"< test pool >").unwrap(),
        pool_script: Vec::from_slice(&[
            0x00, 0x14, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11,
            0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11,
        ])
        .unwrap(),
        prime_id: 0x7e57_0001,
        miner_tag: Vec::from_slice(b"esp-miner-rs").unwrap(),
        unique_id: 0x1234,
    }
}

const PAYOUT: [u8; 22] = [
    0x00, 0x14, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22, 0x22,
    0x22, 0x22, 0x22, 0x22, 0x22, 0x22,
];

#[test]
fn the_witness_commitment_is_the_nodes() {
    let (mut data, mut index) = (std::vec![0u8; 100_000], std::vec![0u8; 100 * ENTRY_LEN]);
    let mut store = TemplateStore::new(&mut data, &mut index);
    let t = load(&mut store);
    store.template = Some(t.clone());
    assert_eq!(store.len(), 7);
    assert_eq!(store.dropped(), (0, 0));
    assert_eq!(
        store.totals(),
        (t.txn_count, t.txn_size, t.txn_weight, t.txn_sigops)
    );
    let mut scratch = [0u8; 32 * 8];
    let commitment = store.witness_commitment(&mut scratch).unwrap();
    assert_eq!(&commitment[..], t.witness_commitment.as_slice());
}

#[test]
fn a_full_store_keeps_a_prefix() {
    let (mut data, mut index) = (std::vec![0u8; 100_000], std::vec![0u8; 100 * ENTRY_LEN]);
    let mut all = TemplateStore::new(&mut data, &mut index);
    let t = load(&mut all);
    let sizes: StdVec<usize> = (0..all.len()).map(|i| all.raw_tx(i).len()).collect();
    // room for three transactions and half of the fourth
    let room = sizes[..3].iter().sum::<usize>() + sizes[3] / 2;
    let (mut data, mut index) = (std::vec![0u8; room], std::vec![0u8; 100 * ENTRY_LEN]);
    let mut cut = TemplateStore::new(&mut data, &mut index);
    load(&mut cut);
    assert_eq!(cut.len(), 3);
    assert_eq!(cut.dropped().0, 4);
    assert!(cut.dropped().1 > 0 && cut.dropped().1 < t.txn_fees);
    assert_eq!(cut.totals().1 as usize, sizes[..3].iter().sum::<usize>());
    for i in 0..3 {
        assert_eq!(cut.raw_tx(i), all.raw_tx(i));
        assert_eq!(cut.txid(i), all.txid(i));
    }
    // index room for two
    let (mut data, mut index) = (std::vec![0u8; 100_000], std::vec![0u8; 2 * ENTRY_LEN]);
    let mut cut = TemplateStore::new(&mut data, &mut index);
    load(&mut cut);
    assert_eq!((cut.len(), cut.dropped().0), (2, 5));
    assert_eq!(cut.totals().1 as usize, sizes[..2].iter().sum::<usize>());
    // the commitment of a cut template differs from the node's
    let mut scratch = [0u8; 32 * 8];
    assert_ne!(
        &cut.witness_commitment(&mut scratch).unwrap()[..],
        t.witness_commitment.as_slice()
    );
}

fn work(memory: &mut [u8]) -> Work<'_> {
    let mut w = Work::new(memory, [0xe1, 0xe2, 0xe3, 0xe4]).unwrap();
    let t = load(w.next_store());
    w.template_loaded(t);
    w
}

#[test]
fn jobs_roll_and_a_regtest_share_makes_the_block() {
    let mut memory = std::vec![0u8; 1 << 21];
    let mut w = work(&mut memory);
    w.set_target_byte(17);
    let outputs = [Output {
        value: 1_000_000,
        script: &PAYOUT,
    }];
    let index = w
        .new_job(&config(), 7, Some(outputs.iter().copied()))
        .unwrap();
    assert_eq!(index, 0);
    let (bits, value, txids, txs) = {
        let (template, store) = w.latest().unwrap();
        let txids: StdVec<[u8; 32]> = (0..store.len()).map(|i| store.txid(i)).collect();
        let txs: usize = (0..store.len()).map(|i| store.raw_tx(i).len()).sum();
        (template.bits, template.coinbase_value, txids, txs)
    };

    let a = w.roll_job().unwrap();
    let b = w.roll_job().unwrap();
    assert_eq!(a.pool_job_id.as_str(), "0");
    assert_eq!(&a.extranonce2[..4], &[0xe1, 0xe2, 0xe3, 0xe4]);
    assert_ne!(a.extranonce2, b.extranonce2);
    assert_ne!(a.merkle_root, b.merkle_root);

    // the merkle root, computed from the coinbase the pool gets
    let (job, coinbase) = w.job_data(0).unwrap();
    assert_eq!(job.coinbase_value, value);
    assert_eq!(job.coinbaser_id, 7);
    assert_eq!(coinbase.id, 3);
    let mut c1 = coinbase.coinb1.to_vec();
    assert_eq!(c1[usize::from(job.target_byte_index)], 0xff);
    c1[usize::from(job.target_byte_index)] = 17;
    let full = [&c1[..], &a.extranonce2, coinbase.coinb2].concat();
    let mut level: StdVec<[u8; 32]> = core::iter::once(sha256d_bytes(&full))
        .chain(txids.iter().copied())
        .collect();
    while level.len() > 1 {
        if level.len() % 2 == 1 {
            level.push(*level.last().unwrap());
        }
        level = level.chunks(2).map(|p| hash_pair(&p[0], &p[1])).collect();
    }
    assert_eq!(a.merkle_root, level[0]);

    // a share of the first job at the regtest target, the chips having rolled the version
    let version = a.version | 0x0004_0000;
    let nonce = (0u32..)
        .find(|&n| meets(&a.header(version, n).hash(), bits))
        .unwrap();
    let share = Share {
        job_id: a.pool_job_id.clone(),
        extranonce2: a.extranonce2.clone(),
        ntime: a.ntime,
        nonce,
        version,
        version_bits: Some(0x0004_0000),

        found_us: 0,
    };
    let s = w.submission(&share).unwrap();
    assert!(s.is_block);
    assert_eq!(s.hash, a.header(version, nonce).hash());
    let pow = w.pow(&s, "bcrt1qpayout");
    assert_eq!(
        (pow.job, pow.coinbase_id, pow.target_byte, pow.version),
        (0, 3, 17, version)
    );
    assert!(pow.is_block);

    let block = w.block(&s).unwrap();
    let bytes: StdVec<u8> = block.parts().flatten().copied().collect();
    assert_eq!(sha256d_bytes(&bytes[..80]), s.hash);
    assert_eq!(bytes[80], 8);
    // the coinbase with its witness: marker and flag after the version, the reserved value
    // before the lock time
    let n = full.len();
    let with_witness = [
        &full[..4],
        &[0x00, 0x01],
        &full[4..n - 4],
        &[0x01, 0x20],
        &[0; 32],
        &full[n - 4..],
    ]
    .concat();
    assert_eq!(&bytes[81..81 + with_witness.len()], &with_witness[..]);
    assert_eq!(bytes.len(), 81 + with_witness.len() + txs);
    assert!(reversed(s.hash) <= target(bits));
}

#[test]
fn shares_of_unknown_or_dropped_jobs_are_refused() {
    let mut memory = std::vec![0u8; 1 << 21];
    let mut w = work(&mut memory);
    w.new_job(&config(), 0, None::<core::iter::Empty<Output>>)
        .unwrap();
    let job = w.roll_job().unwrap();
    let share = Share {
        job_id: job.pool_job_id.clone(),
        extranonce2: job.extranonce2.clone(),
        ntime: job.ntime,
        nonce: 1,
        version: job.version,
        version_bits: None,

        found_us: 0,
    };
    assert!(w.submission(&share).is_some());
    let mut other = share.clone();
    other.job_id = String::try_from("5").unwrap();
    assert!(w.submission(&other).is_none());
    // an empty coinbase: the whole value to the pool
    let (data, coinbase) = w.job_data(0).unwrap();
    assert_eq!(coinbase.id, 0);
    assert!(data.coinbase_value > 0);
    // a second template keeps the first's jobs, a third replaces them
    let t = load(w.next_store());
    w.template_loaded(t);
    assert!(w.submission(&share).is_some());
    let t = load(w.next_store());
    w.template_loaded(t);
    assert!(w.submission(&share).is_none());
    assert!(w.roll_job().is_none(), "no job until a new one is built");
}

#[test]
fn targets_from_nbits() {
    let t = target(0x1d00_ffff);
    assert_eq!(&t[..6], &[0, 0, 0, 0, 0xff, 0xff]);
    assert!(t[6..].iter().all(|&b| b == 0));
    let t = target(0x207f_ffff);
    assert_eq!(&t[..3], &[0x7f, 0xff, 0xff]);
}
