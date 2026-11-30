//! DATUM: the miner builds its blocks from the templates of its own Bitcoin node and mines them
//! for a DATUM pool, which splits the coinbase value into payouts and counts the shares.
//!
//! [`Work`] keeps two templates (the newest and the one before, whose jobs may still get shares
//! or validation requests), the jobs built from them and their coinbases, all in one memory
//! region handed in (megabytes: PSRAM on the board). A template larger than its store is cut
//! to the longest prefix that fits, which stays valid (a template lists parents before their
//! children); the fees left out are taken off the coinbase value, and the witness commitment is
//! computed again for the transactions kept.

use core::fmt::Write as _;

use bitcoin_hashes::{sha256d, HashEngine};
use datum_client::client::Template as PoolTemplate;
use datum_client::message::{CoinbaseData, JobData, Output, Pow, EXTRANONCE_LEN, JOBS};
use datum_client::work::{
    merkle_branches, merkle_root, Coinbase, CoinbaseSpec, Variant, MAX_BRANCHES,
};
use embedded_bitcoin_rpc::template::{Full, Template, TemplateSink, TxInfo};
use heapless::{String, Vec};

use crate::job::MiningJob;
use crate::share::Share;

/// Bytes of a transaction's index entry: offset, length, txid, wtxid.
const ENTRY_LEN: usize = 72;
/// Transactions a template keeps at most.
pub const MAX_TXNS: usize = datum_client::client::MAX_TXNS;
/// Memory taken per transaction of capacity besides its data: two index entries (one per
/// template) and a merkle scratch hash.
const PER_TXN: usize = 2 * ENTRY_LEN + 32;
/// Average transaction size the memory is shared out for.
const AVERAGE_TXN: usize = 260;

/// A template's transactions: their data and an index, in two slices of the caller.
pub struct TemplateStore<'a> {
    data: &'a mut [u8],
    index: &'a mut [u8],
    data_len: usize,
    count: usize,
    /// A transaction did not fit: it and every later one are left out.
    cut: bool,
    /// Where the data of the transaction being read starts.
    tx_start: usize,
    dropped: u32,
    dropped_fees: u64,
    weight: u32,
    sigops: u32,
    template: Option<Template>,
}

impl<'a> TemplateStore<'a> {
    pub fn new(data: &'a mut [u8], index: &'a mut [u8]) -> Self {
        Self {
            data,
            index,
            data_len: 0,
            count: 0,
            cut: false,
            tx_start: 0,
            dropped: 0,
            dropped_fees: 0,
            weight: 0,
            sigops: 0,
            template: None,
        }
    }

    /// Empties the store for a new template.
    pub fn clear(&mut self) {
        self.data_len = 0;
        self.count = 0;
        self.cut = false;
        self.tx_start = 0;
        self.dropped = 0;
        self.dropped_fees = 0;
        self.weight = 0;
        self.sigops = 0;
        self.template = None;
    }

    /// The template, once complete.
    pub fn template(&self) -> Option<&Template> {
        self.template.as_ref()
    }

    /// Transactions kept.
    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Transactions left out for lack of room, and their fees.
    pub fn dropped(&self) -> (u32, u64) {
        (self.dropped, self.dropped_fees)
    }

    pub fn capacity(&self) -> (usize, usize) {
        (self.index.len() / ENTRY_LEN, self.data.len())
    }

    fn entry(&self, i: usize) -> &[u8] {
        &self.index[i * ENTRY_LEN..(i + 1) * ENTRY_LEN]
    }

    pub fn txid(&self, i: usize) -> [u8; 32] {
        self.entry(i)[8..40].try_into().unwrap()
    }

    /// The template's transactions kept: count, size, weight, signature operations.
    fn totals(&self) -> (u32, u32, u32, u32) {
        (
            self.count as u32,
            self.data_len as u32,
            self.weight,
            self.sigops,
        )
    }

    /// The witness commitment output's script of the transactions kept, computed in `scratch`
    /// (32 bytes per transaction and one more).
    pub fn witness_commitment(&self, scratch: &mut [u8]) -> Option<[u8; 38]> {
        let hashes = scratch.as_chunks_mut::<32>().0.get_mut(..self.count + 1)?;
        // the coinbase's wtxid is zero
        hashes[0] = [0; 32];
        for (i, h) in hashes[1..].iter_mut().enumerate() {
            *h = PoolTemplate::wtxid(self, i);
        }
        let mut n = hashes.len();
        while n > 1 {
            for i in 0..n.div_ceil(2) {
                let a = hashes[2 * i];
                let b = if 2 * i + 1 < n { hashes[2 * i + 1] } else { a };
                hashes[i] = hash_pair(&a, &b);
            }
            n = n.div_ceil(2);
        }
        // committed with a reserved value of zero
        let commitment = hash_pair(&hashes[0], &[0; 32]);
        let mut script = [0u8; 38];
        script[..6].copy_from_slice(&[0x6a, 0x24, 0xaa, 0x21, 0xa9, 0xed]);
        script[6..].copy_from_slice(&commitment);
        Some(script)
    }
}

fn hash_pair(a: &[u8; 32], b: &[u8; 32]) -> [u8; 32] {
    let mut e = sha256d::Hash::engine();
    e.input(a);
    e.input(b);
    sha256d::Hash::from_engine(e).to_byte_array()
}

impl TemplateSink for TemplateStore<'_> {
    fn start(&mut self, index: usize) -> Result<(), Full> {
        if self.cut {
            return Ok(());
        }
        self.tx_start = self.data_len;
        if index < self.index.len() / ENTRY_LEN && index < MAX_TXNS {
            let offset = self.data_len as u32;
            self.index[index * ENTRY_LEN..][..4].copy_from_slice(&offset.to_le_bytes());
        } else {
            self.cut = true;
        }
        Ok(())
    }

    fn data(&mut self, bytes: &[u8]) -> Result<(), Full> {
        if self.cut {
            return Ok(());
        }
        let end = self.data_len + bytes.len();
        if end > self.data.len() {
            self.cut = true;
            return Ok(());
        }
        self.data[self.data_len..end].copy_from_slice(bytes);
        self.data_len = end;
        Ok(())
    }

    fn end(&mut self, tx: &TxInfo) -> Result<(), Full> {
        if self.cut {
            // the data of a transaction cut halfway goes too
            if self.dropped == 0 {
                self.data_len = self.tx_start;
            }
            self.dropped += 1;
            self.dropped_fees += tx.fee;
            return Ok(());
        }
        let i = self.count;
        let offset = u32::from_le_bytes(self.entry(i)[..4].try_into().unwrap());
        let e = &mut self.index[i * ENTRY_LEN..(i + 1) * ENTRY_LEN];
        e[4..8].copy_from_slice(&(self.data_len as u32 - offset).to_le_bytes());
        e[8..40].copy_from_slice(&tx.txid);
        e[40..72].copy_from_slice(&tx.wtxid);
        self.count += 1;
        self.weight += tx.weight;
        self.sigops += tx.sigops;
        Ok(())
    }
}

impl PoolTemplate for TemplateStore<'_> {
    fn txn_count(&self) -> usize {
        self.count
    }

    fn wtxid(&self, i: usize) -> [u8; 32] {
        self.entry(i)[40..72].try_into().unwrap()
    }

    fn raw_tx(&self, i: usize) -> &[u8] {
        let e = self.entry(i);
        let offset = u32::from_le_bytes(e[..4].try_into().unwrap()) as usize;
        let len = u32::from_le_bytes(e[4..8].try_into().unwrap()) as usize;
        &self.data[offset..offset + len]
    }
}

/// What the coinbase needs besides the template: the pool's settings and the miner's.
#[derive(Clone, Debug, Default)]
pub struct CoinbaseConfig {
    pub pool_tag: Vec<u8, 64>,
    pub pool_script: Vec<u8, 64>,
    pub prime_id: u32,
    pub miner_tag: Vec<u8, 64>,
    /// Tells apart the miners with the same tags.
    pub unique_id: u16,
}

#[derive(Clone, Debug)]
struct Job {
    slot: usize,
    coinbase: Coinbase,
    branches: Vec<[u8; 32], MAX_BRANCHES>,
    version: u32,
    prev_hash: [u8; 32],
    nbits: u32,
    ntime: u32,
    height: u32,
    value: u64,
    coinbaser_id: u8,
    /// Transactions: count, size, weight, signature operations.
    totals: (u32, u32, u32, u32),
}

/// Why a job could not be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum JobError {
    NoTemplate,
    /// More transactions than a merkle path covers, or no room to compute it.
    Merkle,
    Coinbase,
}

/// A share of a DATUM job, ready for the pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Submission {
    pub job: u8,
    pub extranonce: [u8; EXTRANONCE_LEN],
    pub ntime: u32,
    pub nonce: u32,
    pub version: u32,
    /// The header meets the network target: a block.
    pub is_block: bool,
    /// The header hash, internal byte order.
    pub hash: [u8; 32],
}

/// A block, in the pieces `submitblock` takes.
pub struct Block<'w> {
    header: [u8; 80],
    count: Vec<u8, 5>,
    target_byte: u8,
    extranonce: [u8; EXTRANONCE_LEN],
    coinbase: Coinbase,
    coinbase_buf: &'w [u8],
    store: &'w TemplateStore<'w>,
}

/// Marker and flag of a transaction serialized with its witness.
const SEGWIT_MARKER: [u8; 2] = [0x00, 0x01];
/// The coinbase's witness: one item, the 32-byte reserved value, zero.
const COINBASE_WITNESS: [u8; 34] = {
    let mut w = [0u8; 34];
    w[0] = 0x01;
    w[1] = 0x20;
    w
};

impl<'w> Block<'w> {
    /// The block's bytes in order: header, transaction count, coinbase, transactions. The
    /// coinbase is serialized with its witness (the reserved value its witness commitment
    /// needs), around the extranonce.
    pub fn parts(&self) -> impl Iterator<Item = &[u8]> + Clone {
        let [before, target, after, extranonce, coinb2] =
            self.coinbase
                .pieces(self.coinbase_buf, &self.extranonce, &self.target_byte);
        // version, marker and flag, the rest; the witness before the lock time
        let (version, before) = before.split_at(4);
        let (outputs, lock_time) = coinb2.split_at(coinb2.len() - 4);
        [&self.header[..], &self.count[..]]
            .into_iter()
            .chain([
                version,
                &SEGWIT_MARKER[..],
                before,
                target,
                after,
                extranonce,
                outputs,
                &COINBASE_WITNESS[..],
                lock_time,
            ])
            .chain((0..self.store.len()).map(|i| self.store.raw_tx(i)))
    }

    pub fn header(&self) -> &[u8; 80] {
        &self.header
    }
}

fn varint(n: usize) -> Vec<u8, 5> {
    let mut v = Vec::new();
    match n {
        0..0xfd => v.push(n as u8).ok(),
        0xfd..=0xffff => {
            let _ = v.push(0xfd);
            v.extend_from_slice(&(n as u16).to_le_bytes()).ok()
        }
        _ => {
            let _ = v.push(0xfe);
            v.extend_from_slice(&(n as u32).to_le_bytes()).ok()
        }
    };
    v
}

/// The compact target `nbits` as a 256-bit number, big-endian.
fn target(nbits: u32) -> [u8; 32] {
    let mut t = [0u8; 32];
    let exp = (nbits >> 24) as usize;
    let mantissa = (nbits & 0x7f_ffff).to_be_bytes();
    for (k, &b) in mantissa[1..].iter().enumerate() {
        if let Some(i) = (32 + k).checked_sub(exp) {
            if i < 32 {
                t[i] = b;
            }
        }
    }
    t
}

/// The hash meets the compact target `nbits`.
pub fn meets(hash: &[u8; 32], nbits: u32) -> bool {
    let mut h = *hash;
    h.reverse();
    h <= target(nbits)
}

/// The jobs mined for a DATUM pool and the templates they come from.
pub struct Work<'a> {
    slots: [TemplateStore<'a>; 2],
    /// The slot of the newest template.
    latest: Option<usize>,
    scratch: &'a mut [u8],
    coinbases: &'a mut [u8],
    jobs: [Option<Job>; JOBS],
    next: u8,
    current: Option<u8>,
    extranonce1: [u8; 4],
    counter: u64,
    target_byte: u8,
}

impl<'a> Work<'a> {
    /// Work in `memory` (a few megabytes for the templates of the main chain), with the
    /// extranonce prefix of this miner. `None` if it is too small for anything.
    pub fn new(memory: &'a mut [u8], extranonce1: [u8; 4]) -> Option<Self> {
        let coinbases_len = JOBS * Coinbase::MAX_LEN;
        let (coinbases, rest) = memory.split_at_mut_checked(coinbases_len)?;
        let txns = (rest.len() / (PER_TXN + 2 * AVERAGE_TXN)).min(MAX_TXNS);
        if txns == 0 {
            return None;
        }
        let (index0, rest) = rest.split_at_mut(txns * ENTRY_LEN);
        let (index1, rest) = rest.split_at_mut(txns * ENTRY_LEN);
        let (scratch, rest) = rest.split_at_mut((txns + 1) * 32);
        let (data0, data1) = rest.split_at_mut(rest.len() / 2);
        Some(Self {
            slots: [
                TemplateStore::new(data0, index0),
                TemplateStore::new(data1, index1),
            ],
            latest: None,
            scratch,
            coinbases,
            jobs: [const { None }; JOBS],
            next: 0,
            current: None,
            extranonce1,
            counter: 0,
            target_byte: 0,
        })
    }

    /// The store for the next template, emptied: the slot that does not hold the newest
    /// template. The jobs built on it are dropped.
    pub fn next_store(&mut self) -> &mut TemplateStore<'a> {
        let slot = match self.latest {
            Some(s) => 1 - s,
            None => 0,
        };
        for j in self.jobs.iter_mut() {
            if j.as_ref().is_some_and(|j| j.slot == slot) {
                *j = None;
            }
        }
        if self
            .current
            .is_some_and(|c| self.jobs[usize::from(c)].is_none())
        {
            self.current = None;
        }
        self.slots[slot].clear();
        &mut self.slots[slot]
    }

    /// The template fetched into [`Work::next_store`] is complete: it becomes the newest.
    pub fn template_loaded(&mut self, template: Template) {
        let slot = match self.latest {
            Some(s) => 1 - s,
            None => 0,
        };
        self.slots[slot].template = Some(template);
        self.latest = Some(slot);
    }

    /// The newest template and its store.
    pub fn latest(&self) -> Option<(&Template, &TemplateStore<'a>)> {
        let store = &self.slots[self.latest?];
        Some((store.template()?, store))
    }

    /// The share difficulty exponent the jobs are mined at.
    pub fn set_target_byte(&mut self, target_byte: u8) {
        self.target_byte = target_byte;
    }

    pub fn target_byte(&self) -> u8 {
        self.target_byte
    }

    /// Builds a job from the newest template with the pool's payout `outputs` (none: the pool
    /// gets the whole value), and makes it the job rolled. Its DATUM job index: the job that
    /// had it is gone, tell the client.
    pub fn new_job<'o>(
        &mut self,
        config: &CoinbaseConfig,
        coinbaser_id: u8,
        outputs: Option<impl Iterator<Item = Output<'o>> + Clone>,
    ) -> Result<u8, JobError> {
        let slot = self.latest.ok_or(JobError::NoTemplate)?;
        let store = &self.slots[slot];
        let template = store.template().ok_or(JobError::NoTemplate)?;
        let (_, dropped_fees) = store.dropped();
        let value = template.coinbase_value.saturating_sub(dropped_fees);
        let commitment = store
            .witness_commitment(self.scratch)
            .ok_or(JobError::Merkle)?;
        let totals = store.totals();
        let index = self.next;
        let spec = CoinbaseSpec {
            height: template.height,
            value,
            pool_tag: &config.pool_tag,
            miner_tag: &config.miner_tag,
            unique_id: config.unique_id,
            prime_id: config.prime_id,
            extranonce_prefix: u16::from(index) ^ 0xb10c,
            pool_script: &config.pool_script,
            witness_commitment: &commitment,
            txn_size: totals.1,
            txn_weight: totals.2,
            size_limit: template.size_limit,
            weight_limit: template.weight_limit,
        };
        let buf =
            &mut self.coinbases[usize::from(index) * Coinbase::MAX_LEN..][..Coinbase::MAX_LEN];
        let coinbase = match outputs {
            Some(o) => Coinbase::build(&spec, Variant::Respectable, o, buf),
            None => Coinbase::build(&spec, Variant::Empty, core::iter::empty(), buf),
        }
        .ok_or(JobError::Coinbase)?;
        let txids = self
            .scratch
            .as_chunks_mut::<32>()
            .0
            .get_mut(..store.len())
            .ok_or(JobError::Merkle)?;
        for (i, t) in txids.iter_mut().enumerate() {
            *t = store.txid(i);
        }
        let branches = merkle_branches(txids).ok_or(JobError::Merkle)?;
        self.jobs[usize::from(index)] = Some(Job {
            slot,
            coinbase,
            branches,
            version: template.version,
            prev_hash: template.prev_hash,
            nbits: template.bits,
            ntime: template.cur_time,
            height: template.height,
            value,
            coinbaser_id,
            totals,
        });
        self.current = Some(index);
        self.next = (index + 1) % JOBS as u8;
        Ok(index)
    }

    fn coinbase_buf(&self, index: u8) -> &[u8] {
        &self.coinbases[usize::from(index) * Coinbase::MAX_LEN..][..Coinbase::MAX_LEN]
    }

    fn root(&self, index: u8, job: &Job, extranonce: &[u8; EXTRANONCE_LEN]) -> [u8; 32] {
        let txid = job
            .coinbase
            .txid(self.coinbase_buf(index), extranonce, self.target_byte);
        merkle_root(txid, &job.branches)
    }

    /// The next job for the chips: the current DATUM job with a new extranonce.
    pub fn roll_job(&mut self) -> Option<MiningJob> {
        let index = self.current?;
        let job = self.jobs[usize::from(index)].as_ref()?;
        let mut extranonce = [0u8; EXTRANONCE_LEN];
        extranonce[..4].copy_from_slice(&self.extranonce1);
        extranonce[4..].copy_from_slice(&self.counter.to_le_bytes());
        let merkle_root = self.root(index, job, &extranonce);
        let mut pool_job_id = String::new();
        let _ = write!(pool_job_id, "{index}");
        let mining = MiningJob {
            pool_job_id,
            extranonce2: Vec::from_slice(&extranonce).ok()?,
            version: job.version,
            prev_blockhash: job.prev_hash,
            merkle_root,
            ntime: job.ntime,
            nbits: job.nbits,
            version_mask: crate::job::BIP320_MASK,
            // the share target its coinbase was built with
            difficulty: (1u64 << self.target_byte.min(63)) as f64,
        };
        self.counter = self.counter.wrapping_add(1);
        Some(mining)
    }

    /// The job a share is for, and its header: `None` when the job is gone.
    pub fn submission(&self, share: &Share) -> Option<Submission> {
        let index: u8 = share.job_id.parse().ok()?;
        let job = self.jobs.get(usize::from(index))?.as_ref()?;
        let extranonce: [u8; EXTRANONCE_LEN] = share.extranonce2.as_slice().try_into().ok()?;
        let root = self.root(index, job, &extranonce);
        let header = header_bytes(
            share.version,
            &job.prev_hash,
            &root,
            share.ntime,
            job.nbits,
            share.nonce,
        );
        let hash = sha256d_bytes(&header);
        Some(Submission {
            job: index,
            extranonce,
            ntime: share.ntime,
            nonce: share.nonce,
            version: share.version,
            is_block: meets(&hash, job.nbits),
            hash,
        })
    }

    /// The proof of work of `submission`, for `username` (the payout address).
    pub fn pow<'u>(&self, s: &Submission, username: &'u str) -> Pow<'u> {
        let id = self.jobs[usize::from(s.job)]
            .as_ref()
            .map_or(0, |j| j.coinbase.id);
        Pow {
            job: s.job,
            coinbase_id: id,
            is_block: s.is_block,
            subsidy_only: false,
            quickdiff: false,
            target_byte: self.target_byte,
            ntime: s.ntime,
            nonce: s.nonce,
            version: s.version,
            extranonce: s.extranonce,
            username,
        }
    }

    /// What the pool needs of job `index` with its first share: the job and its coinbase.
    pub fn job_data(&self, index: u8) -> Option<(JobData<'_>, CoinbaseData<'_>)> {
        let job = self.jobs.get(usize::from(index))?.as_ref()?;
        let buf = self.coinbase_buf(index);
        Some((
            JobData {
                prev_hash: job.prev_hash,
                target_byte_index: job.coinbase.target_byte_index as u16,
                nbits: job.nbits,
                coinbaser_id: job.coinbaser_id,
                height: job.height,
                coinbase_value: job.value,
                txn_count: job.totals.0,
                txn_weight: job.totals.2,
                txn_size: job.totals.1,
                txn_sigops: job.totals.3,
                merkle_branches: &job.branches,
            },
            CoinbaseData {
                id: job.coinbase.id,
                coinb1: job.coinbase.coinb1(buf),
                coinb2: job.coinbase.coinb2(buf),
            },
        ))
    }

    /// The template of job `index`, for the pool's validation requests.
    pub fn job_template(&self, index: u8) -> Option<&TemplateStore<'a>> {
        let job = self.jobs.get(usize::from(index))?.as_ref()?;
        Some(&self.slots[job.slot])
    }

    /// Height of the current job.
    pub fn height(&self) -> Option<u32> {
        Some(self.jobs[usize::from(self.current?)].as_ref()?.height)
    }

    /// The block of a submission that meets the network target.
    pub fn block(&self, s: &Submission) -> Option<Block<'_>> {
        let job = self.jobs.get(usize::from(s.job))?.as_ref()?;
        let store = &self.slots[job.slot];
        let root = self.root(s.job, job, &s.extranonce);
        Some(Block {
            header: header_bytes(
                s.version,
                &job.prev_hash,
                &root,
                s.ntime,
                job.nbits,
                s.nonce,
            ),
            count: varint(store.len() + 1),
            target_byte: self.target_byte,
            extranonce: s.extranonce,
            coinbase: job.coinbase,
            coinbase_buf: self.coinbase_buf(s.job),
            store,
        })
    }
}

fn header_bytes(
    version: u32,
    prev_hash: &[u8; 32],
    root: &[u8; 32],
    ntime: u32,
    nbits: u32,
    nonce: u32,
) -> [u8; 80] {
    let mut h = [0u8; 80];
    h[..4].copy_from_slice(&version.to_le_bytes());
    h[4..36].copy_from_slice(prev_hash);
    h[36..68].copy_from_slice(root);
    h[68..72].copy_from_slice(&ntime.to_le_bytes());
    h[72..76].copy_from_slice(&nbits.to_le_bytes());
    h[76..].copy_from_slice(&nonce.to_le_bytes());
    h
}

fn sha256d_bytes(data: &[u8]) -> [u8; 32] {
    let mut e = sha256d::Hash::engine();
    e.input(data);
    sha256d::Hash::from_engine(e).to_byte_array()
}

#[cfg(test)]
mod tests;
