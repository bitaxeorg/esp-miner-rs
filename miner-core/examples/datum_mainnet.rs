//! A DATUM job from a real node, checked by the node without being mined: takes a template
//! into `miner_core::datum::Work` sized like a board's PSRAM, asks the DATUM pool (OCEAN by
//! default) to split its value, builds the job's block and has the node validate it with
//! `getblocktemplate` in proposal mode (BIP 23: every rule but the proof of work). Nothing is
//! submitted, to the node or the pool.
//!
//! ```text
//! cargo run -p miner-core --example datum_mainnet -- <node host:port> <file with user:password> [pool host:port] [pool key]
//! ```
//! The node is spoken to in plain HTTP: put a TLS tunnel in front of an HTTPS one.

use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use datum_client::client::{Client, Event};
use datum_client::crypto::{Keys, PublicKeys};
use datum_client::work::target_byte;
use embedded_bitcoin_rpc::json::Token;
use embedded_bitcoin_rpc::{Error, Node, ResultHandler};
use embedded_io_async::{ErrorKind, Read, ReadReady, Write};
use heapless::Vec;
use miner_core::datum::{CoinbaseConfig, Work};
use miner_core::pool_config::DATUM_DEFAULT_POOL_KEY;
use miner_core::share::Share;

/// PSRAM of a board, less what the DATUM session takes besides the work.
const MEMORY: usize = 8 * 1024 * 1024 - 108 * 1024;

struct Stream(TcpStream);
impl embedded_io_async::ErrorType for Stream {
    type Error = ErrorKind;
}
impl Read for Stream {
    async fn read(&mut self, b: &mut [u8]) -> Result<usize, ErrorKind> {
        self.0.read(b).map_err(|_| ErrorKind::Other)
    }
}
impl Write for Stream {
    async fn write(&mut self, b: &[u8]) -> Result<usize, ErrorKind> {
        self.0.write(b).map_err(|_| ErrorKind::Other)
    }
    async fn flush(&mut self) -> Result<(), ErrorKind> {
        self.0.flush().map_err(|_| ErrorKind::Other)
    }
}
impl ReadReady for Stream {
    fn read_ready(&mut self) -> Result<bool, ErrorKind> {
        self.0.set_nonblocking(true).unwrap();
        let ready = match self.0.peek(&mut [0]) {
            Ok(_) => true,
            Err(e) => e.kind() != std::io::ErrorKind::WouldBlock,
        };
        self.0.set_nonblocking(false).unwrap();
        Ok(ready)
    }
}

/// The result of a proposal: null when the block is valid, else the reason.
#[derive(Default)]
struct Verdict(String, bool);

impl ResultHandler for Verdict {
    fn token(&mut self, token: Token, depth: u8) -> Result<(), Error> {
        match (token, depth) {
            (Token::Str(s), 0) => self.0.push_str(&String::from_utf8_lossy(s)),
            (Token::StrEnd, 0) => self.1 = true,
            (Token::Scalar(b"null"), 0) => {}
            _ => return Err(Error::Result),
        }
        Ok(())
    }
}

fn shown(mut hash: [u8; 32]) -> String {
    hash.reverse();
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

fn main() {
    let a: std::vec::Vec<String> = std::env::args().skip(1).collect();
    let node_host = &a[0];
    let credentials = std::fs::read_to_string(&a[1]).expect("credentials file");
    let (user, pass) = credentials.trim().split_once(':').expect("user:password");
    let pool_host = a
        .get(2)
        .map_or("datum-beta1.mine.ocean.xyz:28915", String::as_str);
    let pool_key = a.get(3).map_or(DATUM_DEFAULT_POOL_KEY, String::as_str);
    let mut node = Node::new(node_host, user, pass).unwrap();
    let mut io = Stream(TcpStream::connect(node_host).expect("node"));
    let mut rng = rand::thread_rng();
    let mut memory = vec![0u8; MEMORY];
    let mut work = Work::new(&mut memory, [0x0e, 0x51, 0x4e, 0x00]).unwrap();
    embassy_futures::block_on(async {
        let tip = node
            .best_block_hash(&mut io)
            .await
            .unwrap_or_else(|e| panic!("{e:?} {}", node.error_message()));
        println!("tip {}", shown(tip));
        let started = Instant::now();
        let template = node
            .block_template(&mut io, work.next_store())
            .await
            .unwrap_or_else(|e| panic!("{e:?} {}", node.error_message()));
        let elapsed = started.elapsed();
        work.template_loaded(template.clone());
        let (_, store) = work.latest().unwrap();
        let (dropped, dropped_fees) = store.dropped();
        let (capacity_txns, capacity_bytes) = store.capacity();
        println!(
            "template {}: {} transactions, {} bytes, weight {}, fees {} sats, in {} ms",
            template.height,
            template.txn_count,
            template.txn_size,
            template.txn_weight,
            template.txn_fees,
            elapsed.as_millis()
        );
        println!(
            "store: {} transactions kept, room for {} and {} bytes; {} left out ({} sats)",
            store.len(),
            capacity_txns,
            capacity_bytes,
            dropped,
            dropped_fees
        );
        let mut scratch = vec![0u8; (store.len() + 1) * 32];
        let commitment = store.witness_commitment(&mut scratch).unwrap();
        if dropped == 0 {
            assert_eq!(&commitment[..], template.witness_commitment.as_slice());
            println!("witness commitment computed from the wtxids: the node's");
        }

        // the pool's split of the value
        let mut rx = vec![0u8; 32768];
        let mut tx = vec![0u8; 8192];
        let mut client = Client::connect(
            Stream(TcpStream::connect(pool_host).expect("pool")),
            &mut rx,
            &mut tx,
            Keys::generate(&mut rng),
            PublicKeys::from_hex(pool_key).unwrap(),
            "esp-miner-rs datum_mainnet",
            &mut rng,
        )
        .await
        .unwrap();
        let c = client.config();
        let config = CoinbaseConfig {
            pool_tag: Vec::from_slice(&c.coinbase_tag).unwrap(),
            pool_script: Vec::from_slice(&c.payout_script).unwrap(),
            prime_id: c.prime_id,
            miner_tag: Vec::from_slice(b"DATUM Bitaxe").unwrap(),
            unique_id: 0x4242,
        };
        work.set_target_byte(target_byte(c.min_difficulty));
        let value = template.coinbase_value - dropped_fees;
        client
            .request_coinbaser(value, &template.prev_hash, &mut rng)
            .await
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let index = loop {
            assert!(Instant::now() < deadline, "no coinbase split");
            match client.poll().await.unwrap() {
                Some(Event::Coinbaser { value: v }) if v == value => {
                    let cb = client.coinbaser().unwrap();
                    println!(
                        "pool split {} sats into {} outputs",
                        v,
                        cb.outputs(v).count()
                    );
                    break work.new_job(&config, cb.id, Some(cb.outputs(v))).unwrap();
                }
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        let (job, coinbase) = work.job_data(index).unwrap();
        println!(
            "job {index}: coinbase {} + 12 + {} bytes, value {} sats, {} merkle branches",
            coinbase.coinb1.len(),
            coinbase.coinb2.len(),
            job.coinbase_value,
            job.merkle_branches.len()
        );

        // the block of the job, nonce 0, checked by the node
        let mining = work.roll_job().unwrap();
        let share = Share {
            job_id: mining.pool_job_id.clone(),
            extranonce2: mining.extranonce2.clone(),
            ntime: mining.ntime,
            nonce: 0,
            version: mining.version,
            version_bits: None,

            found_us: 0,
        };
        let s = work.submission(&share).unwrap();
        let block = work.block(&s).unwrap();
        let mut hex = String::new();
        for part in block.parts() {
            for b in part {
                hex.push_str(&format!("{b:02x}"));
            }
        }
        println!("block of {} bytes, proposed to the node", hex.len() / 2);
        let params =
            format!("[{{\"mode\":\"proposal\",\"data\":\"{hex}\",\"rules\":[\"segwit\"]}}]");
        let mut verdict = Verdict::default();
        node.call(&mut io, "getblocktemplate", &params, &mut verdict)
            .await
            .unwrap_or_else(|e| panic!("{e:?} {}", node.error_message()));
        if verdict.1 {
            println!("the node refuses the block: {}", verdict.0);
            std::process::exit(1);
        }
        println!("the node finds the block valid (all but its proof of work)");
    });
}
