//! A Stratum Local server for tests: one session at a time, on a regtest template that leaves its
//! whole reward to the miner, a new template every 30 s and a new block every 2 min; every share
//! is checked as a server checks it, and answered.
//!
//! ```text
//! cargo run -p miner-core --example sl_pool -- 127.0.0.1:3332 0.001
//! ```
//!
//! The arguments: the address to listen on, and the share difficulty.

use std::{
    env,
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use stratum_local::{
    decode_frame, encode_frame, nbits_to_target_le, parse_frame_len, target_from_difficulty,
    validate_share_protocol, MiningJob, RegisterResponse, RegisterStatus, SetTarget, ShareResponse,
    ShareStatus, StratumMessage, DIFF1_TARGET_LE, MAX_FRAME_SIZE, REGTEST_MAGIC,
};

/// The extranonce prefix of the session.
const SESSION: [u8; 2] = [0x5a, 0x01];
const NBITS: u32 = 0x207f_ffff;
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
const NEW_TEMPLATE: Duration = Duration::from_secs(30);
const NEW_BLOCK: Duration = Duration::from_secs(120);

/// A template: its block (the previous hash's first byte and the height) and its id.
struct Template {
    job_id: u32,
    block: u32,
    head: Vec<u8>,
    prev_hash: [u8; 32],
    ntime: u32,
}

impl Template {
    fn new(job_id: u32, block: u32) -> Self {
        let height = 200 + block;
        let mut head = vec![2];
        head.extend_from_slice(&(height as u16).to_le_bytes());
        Self {
            job_id,
            block,
            head,
            prev_hash: [block as u8; 32],
            ntime: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as u32),
        }
    }

    fn job(&self) -> MiningJob<'_> {
        MiningJob {
            job_id: self.job_id,
            version_rolling_mask: 0x1fff_ffe0,
            coinbase_version: 2,
            coinbase_sequence: 0xffff_ffff,
            coinbase_lock_time: 0,
            script_sig_head: &self.head,
            template_graffiti: b"/sl_pool/",
            script_sig_tail: &[],
            template_vout_count: 1,
            template_vouts: &COMMITMENT,
            merkle_path: &[],
            version: 0x2000_0000,
            prev_hash: &self.prev_hash,
            ntime: self.ntime,
            nbits: NBITS,
            height: 200 + self.block,
            total_sats: 312_500_000,
            unallocated_sats: 312_500_000,
            tx_count: 1,
            coinbase_weight_budget: 4000,
            graffiti_budget: 32,
            script_sig_len: 0,
        }
    }
}

fn send(stream: &mut TcpStream, message: &StratumMessage<'_>) -> std::io::Result<()> {
    let mut buf = vec![0u8; 64 * 1024];
    let len = encode_frame(message, &mut buf).expect("encodes");
    stream.write_all(&buf[..len])
}

/// The next frame, `Ok(None)` when none comes within the read timeout.
fn read_frame(stream: &mut TcpStream) -> std::io::Result<Option<Vec<u8>>> {
    let mut first = [0u8; 1];
    match stream.peek(&mut first) {
        Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
        Ok(_) => {}
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            return Ok(None)
        }
        Err(e) => return Err(e),
    }
    let mut header = [0u8; 8];
    stream.read_exact(&mut header)?;
    let len = parse_frame_len(&header, MAX_FRAME_SIZE)
        .map_err(|e| std::io::Error::new(ErrorKind::InvalidData, format!("{e:?}")))?;
    let mut frame = header.to_vec();
    frame.resize(len, 0);
    stream.read_exact(&mut frame[8..])?;
    Ok(Some(frame))
}

fn session(mut stream: TcpStream, target: [u8; 32]) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let frame = read_frame(&mut stream)?.ok_or(ErrorKind::TimedOut)?;
    let Ok(StratumMessage::RegisterRequest(request)) = decode_frame(&frame) else {
        return Err(ErrorKind::InvalidData.into());
    };
    println!(
        "registered: {} ({}), {} H/s",
        request.user_identity, request.user_agent, request.nominal_hash_rate
    );
    send(
        &mut stream,
        &StratumMessage::RegisterResponse(RegisterResponse {
            status: RegisterStatus::Accepted,
            network_magic: REGTEST_MAGIC,
            server_identity: "sl_pool",
            server_agent: "miner-core example",
            session_extranonce: &SESSION,
            reject_reason: "",
        }),
    )?;
    send(
        &mut stream,
        &StratumMessage::SetTarget(SetTarget {
            target: &target,
            target_id: 1,
        }),
    )?;
    let network = nbits_to_target_le(NBITS).expect("a valid nbits");
    let (mut job_id, mut block) = (1, 0);
    let mut templates = vec![Template::new(job_id, block)];
    send(&mut stream, &StratumMessage::MiningJob(templates[0].job()))?;
    let (mut last_template, mut last_block) = (Instant::now(), Instant::now());
    let (mut accepted, mut rejected) = (0u32, 0u32);
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    loop {
        if last_template.elapsed() >= NEW_TEMPLATE {
            job_id += 1;
            if last_block.elapsed() >= NEW_BLOCK {
                block += 1;
                templates.clear();
                last_block = Instant::now();
            }
            templates.push(Template::new(job_id, block));
            if templates.len() > 4 {
                templates.remove(0);
            }
            let newest = templates.last().expect("a template");
            send(&mut stream, &StratumMessage::MiningJob(newest.job()))?;
            println!("job {job_id} sent, block {block}");
            last_template = Instant::now();
        }
        let Some(frame) = read_frame(&mut stream)? else {
            continue;
        };
        match decode_frame(&frame) {
            Ok(StratumMessage::SubmitShare(share)) => {
                let (status, reason) = match templates.iter().find(|t| t.job_id == share.job_id) {
                    None => {
                        rejected += 1;
                        (ShareStatus::Stale, "stale-job")
                    }
                    Some(t) => {
                        match validate_share_protocol(
                            &t.job(),
                            &share,
                            &SESSION,
                            Some(&target),
                            &network,
                        ) {
                            Ok(_) => {
                                accepted += 1;
                                (ShareStatus::Accepted, "")
                            }
                            Err(e) => {
                                rejected += 1;
                                (ShareStatus::Rejected, e.reason_code())
                            }
                        }
                    }
                };
                println!(
                    "share {} of job {}: {status:?} {reason} ({accepted} accepted, {rejected} rejected)",
                    share.share_id, share.job_id
                );
                send(
                    &mut stream,
                    &StratumMessage::ShareResponse(ShareResponse {
                        share_id: share.share_id,
                        job_id: share.job_id,
                        status,
                        block_found: false,
                        reason,
                    }),
                )?;
            }
            Ok(other) => println!("unexpected message: {other:?}"),
            Err(e) => println!("frame not understood: {e:?}"),
        }
    }
}

fn main() {
    let mut args = env::args().skip(1);
    let address = args.next().unwrap_or_else(|| "127.0.0.1:3332".into());
    let difficulty: f64 = args.next().and_then(|d| d.parse().ok()).unwrap_or(1.0);
    let target = target_from_difficulty(difficulty, &DIFF1_TARGET_LE);
    let listener = TcpListener::bind(&address).expect("listens");
    println!("stratum local test server on {address}, share difficulty {difficulty}");
    for stream in listener.incoming().flatten() {
        println!("connection from {:?}", stream.peer_addr());
        if let Err(e) = session(stream, target) {
            println!("session ended: {e}");
        }
    }
}
