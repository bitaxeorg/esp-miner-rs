//! DATUM end to end on the host: templates from a regtest node, a DATUM pool (the test pool of
//! datum-client), `miner_core::datum::Work` in between, and the CPU for chips. Each round loads
//! a template, gets the pool's payout split, builds the job, mines one share that misses the
//! network target and one block, submits both to the pool, the block to the node too, and
//! answers the pool's validation requests.
//!
//! ```text
//! datum-client-rs$ cargo run --example pool -- 127.0.0.1:28915 1 1e-10
//! esp-miner-rs$ cargo run -p miner-core --example datum_regtest -- 127.0.0.1:18443 user pass 127.0.0.1:28915 <pool key>
//! ```

use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use datum_client::client::{Client, Event, Template as _};
use datum_client::crypto::{Keys, PublicKeys};
use datum_client::work::target_byte;
use embedded_bitcoin_rpc::Node;
use embedded_io_async::{ErrorKind, Read, ReadReady, Write};
use heapless::Vec;
use miner_core::datum::{meets, CoinbaseConfig, Work};
use miner_core::share::Share;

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

fn shown(mut hash: [u8; 32]) -> String {
    hash.reverse();
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

fn main() {
    let a: std::vec::Vec<String> = std::env::args().skip(1).collect();
    let (node_host, user, pass, pool_host, pool_key) = (&a[0], &a[1], &a[2], &a[3], &a[4]);
    let mut node = Node::new(node_host, user, pass).unwrap();
    let mut node_io = Stream(TcpStream::connect(node_host).unwrap());
    let mut rng = rand::thread_rng();
    let mut memory = vec![0u8; 4 << 20];
    let mut work = Work::new(&mut memory, [0x0e, 0x51, 0x4e, 0x00]).unwrap();
    let (mut rx, mut tx) = (vec![0u8; 32768], vec![0u8; 8192]);
    embassy_futures::block_on(async {
        let mut client = Client::connect(
            Stream(TcpStream::connect(pool_host).unwrap()),
            &mut rx,
            &mut tx,
            Keys::generate(&mut rng),
            PublicKeys::from_hex(pool_key).unwrap(),
            "esp-miner-rs datum_regtest",
            &mut rng,
        )
        .await
        .unwrap();
        let c = client.config();
        let config = CoinbaseConfig {
            pool_tag: Vec::from_slice(&c.coinbase_tag).unwrap(),
            pool_script: Vec::from_slice(&c.payout_script).unwrap(),
            prime_id: c.prime_id,
            miner_tag: Vec::from_slice(b"esp-miner-rs").unwrap(),
            unique_id: 0x4242,
        };
        work.set_target_byte(target_byte(c.min_difficulty));
        println!(
            "pool: prime id {:08x}, minimum difficulty {}",
            c.prime_id, c.min_difficulty
        );
        for round in 0..3 {
            let template = node
                .block_template(&mut node_io, work.next_store())
                .await
                .unwrap();
            let (value, prev) = (template.coinbase_value, template.prev_hash);
            println!(
                "round {round}: template {} with {} transactions, {} sats",
                template.height, template.txn_count, value
            );
            work.template_loaded(template);
            client
                .request_coinbaser(value, &prev, &mut rng)
                .await
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let index = loop {
                assert!(Instant::now() < deadline, "no coinbaser");
                match client.poll().await.unwrap() {
                    Some(Event::Coinbaser { value: v }) if v == value => {
                        let cb = client.coinbaser().unwrap();
                        break work.new_job(&config, cb.id, Some(cb.outputs(v))).unwrap();
                    }
                    Some(e) => println!("event {e:?}"),
                    None => std::thread::sleep(Duration::from_millis(10)),
                }
            };
            client.new_job(index);
            // one share below the network target, then one block
            for want_block in [false, true] {
                let job = work.roll_job().unwrap();
                let nonce = (0u32..)
                    .find(|&n| meets(&job.header(job.version, n).hash(), job.nbits) == want_block)
                    .unwrap();
                let share = Share {
                    job_id: job.pool_job_id.clone(),
                    extranonce2: job.extranonce2.clone(),
                    ntime: job.ntime,
                    nonce,
                    version: job.version,
                    version_bits: None,

                    found_us: 0,
                };
                let s = work.submission(&share).unwrap();
                assert_eq!(s.is_block, want_block);
                let pow = work.pow(&s, "bcrt1qdatumtestpayoutaddress");
                let (job_data, coinbase) = work.job_data(s.job).unwrap();
                client
                    .submit(&pow, &job_data, &coinbase, &mut rng)
                    .await
                    .unwrap();
                if s.is_block {
                    let block = work.block(&s).unwrap();
                    let reject = node
                        .submit_block(&mut node_io, block.parts())
                        .await
                        .unwrap();
                    assert_eq!(reject, None, "the node refused the block");
                    let tip = node.best_block_hash(&mut node_io).await.unwrap();
                    assert_eq!(tip, s.hash);
                    println!("  block {} accepted by the node", shown(s.hash));
                }
            }
            // the pool's answers and validation requests
            let mut answers = 0;
            let quiet = Duration::from_millis(500);
            let mut last = Instant::now();
            while last.elapsed() < quiet {
                match client.poll().await.unwrap() {
                    Some(Event::Share(r)) => {
                        answers += 1;
                        last = Instant::now();
                        println!(
                            "  share response {:?} (job {}, 2^{})",
                            r.status, r.job, r.target_byte
                        );
                    }
                    Some(Event::Validation(request)) => {
                        last = Instant::now();
                        let job = match request {
                            datum_client::message::ValidationRequest::ShortIds { job }
                            | datum_client::message::ValidationRequest::Txns { job, .. }
                            | datum_client::message::ValidationRequest::Block { job } => job,
                        };
                        let t = work.job_template(job);
                        println!(
                            "  validation {request:?}: {} transactions",
                            t.map_or(0, |t| t.txn_count())
                        );
                        client
                            .reply_validation(
                                request,
                                t.map(|t| t as &dyn datum_client::client::Template),
                                &mut rng,
                            )
                            .await
                            .unwrap();
                    }
                    Some(e) => println!("  event {e:?}"),
                    None => std::thread::sleep(Duration::from_millis(10)),
                }
            }
            assert_eq!(answers, 2, "both shares answered");
        }
    });
}
