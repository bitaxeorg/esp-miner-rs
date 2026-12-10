//! The work of a Stratum Local session: the jobs the server sent, the [`MiningJob`]s rolled from
//! the newest, each with a miner extranonce of its own after the session's, and the frames that
//! submit their shares.
//!
//! Stratum Local is a binary protocol between home miners and a Bitcoin node of their network
//! (Cap'n Proto messages, `stratum-local://`, port 3332). The server sends block templates; the
//! miner builds the coinbase, with its payout output and graffiti, and rolls an extranonce after
//! the prefix the server gave its session.
//!
//! The SHA-256 of the merkle roots is `D`, any [`Digest`] with a 32-byte output: software, or a
//! chip's accelerator.

use alloc::vec::Vec as AllocVec;
use core::fmt::Write as _;

use digest::{consts::U32, Digest};
use heapless::{String, Vec};
use stratum_local::{
    build_miner_extranonce, build_txout, coinbase_weight_need, encode_frame, prepare_job_with,
    stream_legacy_coinbase, validate_template_vouts, vout_compact_size_delta, CoinbaseParts,
    JobPrepError, MiningJob as WireJob, StratumMessage, SubmitShare, MAINNET_MAGIC,
    MAX_MINER_EXTRANONCE_LEN, MAX_SCRIPTSIG_LEN, MAX_TXOUT_LEN, REGTEST_MAGIC, SIGNET_MAGIC,
    TESTNET4_MAGIC, TESTNET5_MAGIC, WITNESS_SCALE_FACTOR,
};

use crate::address::{Network, SCRIPT_LEN};
use crate::coinbase::{coinbase_info, CoinbaseInfo};
use crate::job::{MiningJob, BIP320_MASK};
use crate::share::Share;

pub use stratum_local::{
    difficulty_from_target, MAX_SESSION_EXTRANONCE_LEN, MAX_USER_IDENTITY_LEN,
};

/// Whether a server's `networkMagic` matches the chain of a payout address.
pub fn network_matches(network: Network, magic: u32) -> bool {
    match network {
        Network::Main => magic == MAINNET_MAGIC,
        Network::Test => matches!(magic, TESTNET4_MAGIC | TESTNET5_MAGIC | SIGNET_MAGIC),
        Network::Regtest => magic == REGTEST_MAGIC,
    }
}

/// Jobs kept for the shares found on them; the oldest goes first.
const JOBS_KEPT: usize = 4;
/// Bytes of the miner extranonce rolled after the session's, at most.
const ROLLED_LEN: usize = 4;
/// Longest graffiti of the miner.
pub const GRAFFITI_LEN: usize = 100;
/// Offset of the scriptSig length in the coinbase: after the version (4), the input count (1),
/// the previous output hash (32) and index (4).
const SCRIPTSIG_LEN_OFFSET: usize = 41;

/// A job from the server, its fields kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub job_id: u32,
    pub version_rolling_mask: u32,
    pub coinbase_version: u32,
    pub coinbase_sequence: u32,
    pub coinbase_lock_time: u32,
    pub script_sig_head: AllocVec<u8>,
    pub template_graffiti: AllocVec<u8>,
    pub script_sig_tail: AllocVec<u8>,
    pub template_vout_count: u16,
    pub template_vouts: AllocVec<u8>,
    pub merkle_path: AllocVec<u8>,
    pub version: u32,
    /// Previous block hash, in internal byte order.
    pub prev_hash: [u8; 32],
    pub ntime: u32,
    pub nbits: u32,
    pub height: u32,
    pub total_sats: u64,
    /// What the template leaves to the miner's payout output.
    pub unallocated_sats: u64,
    pub tx_count: u16,
    pub coinbase_weight_budget: u32,
    pub graffiti_budget: u8,
    /// The scriptSig length the server requires (closed mode), 0 when the miner chooses it.
    pub script_sig_len: u8,
}

impl Job {
    pub fn from_wire(job: &WireJob<'_>) -> Self {
        Self {
            job_id: job.job_id,
            version_rolling_mask: job.version_rolling_mask,
            coinbase_version: job.coinbase_version,
            coinbase_sequence: job.coinbase_sequence,
            coinbase_lock_time: job.coinbase_lock_time,
            script_sig_head: job.script_sig_head.into(),
            template_graffiti: job.template_graffiti.into(),
            script_sig_tail: job.script_sig_tail.into(),
            template_vout_count: job.template_vout_count,
            template_vouts: job.template_vouts.into(),
            merkle_path: job.merkle_path.into(),
            version: job.version,
            prev_hash: *job.prev_hash,
            ntime: job.ntime,
            nbits: job.nbits,
            height: job.height,
            total_sats: job.total_sats,
            unallocated_sats: job.unallocated_sats,
            tx_count: job.tx_count,
            coinbase_weight_budget: job.coinbase_weight_budget,
            graffiti_budget: job.graffiti_budget,
            script_sig_len: job.script_sig_len,
        }
    }

    fn wire(&self) -> WireJob<'_> {
        WireJob {
            job_id: self.job_id,
            version_rolling_mask: self.version_rolling_mask,
            coinbase_version: self.coinbase_version,
            coinbase_sequence: self.coinbase_sequence,
            coinbase_lock_time: self.coinbase_lock_time,
            script_sig_head: &self.script_sig_head,
            template_graffiti: &self.template_graffiti,
            script_sig_tail: &self.script_sig_tail,
            template_vout_count: self.template_vout_count,
            template_vouts: &self.template_vouts,
            merkle_path: &self.merkle_path,
            version: self.version,
            prev_hash: &self.prev_hash,
            ntime: self.ntime,
            nbits: self.nbits,
            height: self.height,
            total_sats: self.total_sats,
            unallocated_sats: self.unallocated_sats,
            tx_count: self.tx_count,
            coinbase_weight_budget: self.coinbase_weight_budget,
            graffiti_budget: self.graffiti_budget,
            script_sig_len: self.script_sig_len,
        }
    }

    /// The miner's graffiti this job's coinbase carries: none when the server sets the
    /// scriptSig length, or when it is over the job's budget.
    fn graffiti<'a>(&self, graffiti: &'a [u8]) -> &'a [u8] {
        if self.script_sig_len == 0 && graffiti.len() <= usize::from(self.graffiti_budget) {
            graffiti
        } else {
            &[]
        }
    }

    /// Bytes of the miner extranonce rolled after the session's `session_len`: up to
    /// [`ROLLED_LEN`], within the length the server sets (or the longest scriptSig) and, in open
    /// mode, the remaining coinbase weight budget.
    fn rolled_len(
        &self,
        session_len: usize,
        graffiti_len: usize,
        vouts_len: usize,
        vouts_count: u16,
    ) -> usize {
        let fixed = self.script_sig_head.len()
            + self.template_graffiti.len()
            + graffiti_len
            + self.script_sig_tail.len();
        let room = match self.script_sig_len {
            0 => MAX_SCRIPTSIG_LEN.saturating_sub(fixed),
            n => usize::from(n).saturating_sub(fixed),
        };
        let mut rolled = ROLLED_LEN
            .min(room.saturating_sub(session_len))
            .min(MAX_MINER_EXTRANONCE_LEN.saturating_sub(session_len));
        if self.script_sig_len == 0 {
            let delta_cs = vout_compact_size_delta(self.template_vout_count, vouts_count);
            let used_wu = (session_len + graffiti_len + vouts_len + delta_cs)
                .saturating_mul(WITNESS_SCALE_FACTOR);
            let weight_room = (self.coinbase_weight_budget as usize).saturating_sub(used_wu)
                / WITNESS_SCALE_FACTOR;
            rolled = rolled.min(weight_room);
        }
        rolled
    }

    /// Validates this job against the session's extranonce, payout script, and graffiti before
    /// accepting it for hashing (Sections 4.1 and 4.3).
    fn validate(
        &self,
        session_extranonce: &[u8],
        payout_script: Option<&[u8]>,
        graffiti: &[u8],
    ) -> Result<(), JobPrepError> {
        if self.nbits == 0 {
            return Err(JobPrepError::ZeroNbits);
        }
        let template_sats = validate_template_vouts(&self.template_vouts, self.template_vout_count)
            .ok_or(JobPrepError::MalformedTemplateVouts)?;
        if self.unallocated_sats > 0 {
            let sum_ok = self.unallocated_sats <= self.total_sats
                && self
                    .unallocated_sats
                    .checked_add(template_sats)
                    .is_some_and(|sum| sum == self.total_sats);
            if !sum_ok {
                return Err(JobPrepError::RewardBalanceMismatch);
            }
        }
        let graffiti = self.graffiti(graffiti);
        let mut vout_buf = [0u8; MAX_TXOUT_LEN];
        let vouts = self.payout(payout_script, &mut vout_buf);
        let rolled = self.rolled_len(
            session_extranonce.len(),
            graffiti.len(),
            vouts.1.len(),
            vouts.0,
        );
        let mut prefix = Vec::<u8, MAX_MINER_EXTRANONCE_LEN>::new();
        let _ = prefix.extend_from_slice(session_extranonce);
        let _ = prefix.extend_from_slice(&[0u8; ROLLED_LEN][..rolled]);
        let mut en_buf = [0u8; MAX_MINER_EXTRANONCE_LEN];
        let en_len = build_miner_extranonce(&prefix, &self.wire(), graffiti.len(), &mut en_buf)
            .ok_or(JobPrepError::ScriptSigBounds)?;
        let delta_cs = vout_compact_size_delta(self.template_vout_count, vouts.0);
        let added_wu = (en_len + graffiti.len() + vouts.1.len() + delta_cs)
            .saturating_mul(WITNESS_SCALE_FACTOR);
        if added_wu > self.coinbase_weight_budget as usize {
            return Err(JobPrepError::WeightBudgetExceeded);
        }
        self.template_vout_count
            .checked_add(vouts.0)
            .ok_or(JobPrepError::MalformedTemplateVouts)?;
        let legacy_len =
            stream_legacy_coinbase(&self.parts(&en_buf[..en_len], graffiti, vouts), |_| {});
        coinbase_weight_need(legacy_len).ok_or(JobPrepError::InvalidCoinbaseWeight)?;
        Ok(())
    }

    /// The miner's payout output, when the template leaves it sats and there is a script.
    fn payout<'a>(
        &self,
        script: Option<&[u8]>,
        buf: &'a mut [u8; MAX_TXOUT_LEN],
    ) -> (u16, &'a [u8]) {
        let len = match script {
            Some(script) if self.unallocated_sats > 0 => {
                build_txout(self.unallocated_sats, script, buf)
            }
            _ => None,
        };
        match len {
            Some(len) => (1, &buf[..len]),
            None => (0, &[]),
        }
    }

    fn parts<'a>(
        &'a self,
        miner_extranonce: &'a [u8],
        miner_graffiti: &'a [u8],
        miner_vouts: (u16, &'a [u8]),
    ) -> CoinbaseParts<'a> {
        CoinbaseParts {
            coinbase_version: self.coinbase_version,
            coinbase_sequence: self.coinbase_sequence,
            coinbase_lock_time: self.coinbase_lock_time,
            script_sig_head: &self.script_sig_head,
            miner_extranonce,
            template_graffiti: &self.template_graffiti,
            miner_graffiti,
            script_sig_tail: &self.script_sig_tail,
            miner_vout_count: miner_vouts.0,
            miner_vouts: miner_vouts.1,
            template_vout_count: self.template_vout_count,
            template_vouts: &self.template_vouts,
            merkle_path: &self.merkle_path,
        }
    }
}

/// The work of a session: its jobs, and what the miner adds to their coinbases.
#[derive(Debug)]
pub struct Work {
    jobs: AllocVec<Job>,
    session_extranonce: Vec<u8, MAX_SESSION_EXTRANONCE_LEN>,
    payout_script: Option<Vec<u8, SCRIPT_LEN>>,
    graffiti: Vec<u8, GRAFFITI_LEN>,
    difficulty: f64,
    target_id: u8,
    /// Next value rolled into the newest job's miner extranonce.
    extranonce: u32,
}

/// Parses a rolled Stratum Local `pool_job_id` (`"<job_id>:<target_id>"`).
pub fn parse_job_id(id: &str) -> Option<(u32, u8)> {
    let (job_s, target_s) = id.split_once(':')?;
    Some((job_s.parse().ok()?, target_s.parse().ok()?))
}

impl Work {
    /// The work of a session whose miner extranonces start with `session_extranonce`, paying
    /// what the templates leave to `payout_script`, with `graffiti` (cut to
    /// [`GRAFFITI_LEN`] bytes) in the coinbases that have room for it.
    pub fn new(session_extranonce: &[u8], payout_script: Option<&[u8]>, graffiti: &[u8]) -> Self {
        Self {
            jobs: AllocVec::new(),
            session_extranonce: cut(session_extranonce),
            payout_script: payout_script.map(cut),
            graffiti: cut(graffiti),
            difficulty: 0.0,
            target_id: 0,
            extranonce: 0,
        }
    }

    /// A job from the server, validated before becoming the newest. Returns whether it builds on
    /// another block than the job before: the jobs rolled before are stale then.
    pub fn new_job(&mut self, job: Job) -> Result<bool, JobPrepError> {
        job.validate(
            &self.session_extranonce,
            self.payout_script.as_deref(),
            &self.graffiti,
        )?;
        let clean = self
            .jobs
            .last()
            .is_none_or(|j| j.prev_hash != job.prev_hash);
        if clean {
            self.jobs.clear();
        }
        if self.jobs.len() == JOBS_KEPT {
            self.jobs.remove(0);
        }
        self.jobs.push(job);
        self.extranonce = 0;
        Ok(clean)
    }

    /// The session's share difficulty and target identifier, from the server's `SetTarget`.
    pub fn set_target(&mut self, difficulty: f64, target_id: u8) {
        self.difficulty = difficulty;
        self.target_id = target_id;
    }

    /// The newest job.
    pub fn newest(&self) -> Option<&Job> {
        self.jobs.last()
    }

    /// Whether the newest job leaves sats to the miner while there is no payout script: its
    /// blocks would leave them unclaimed.
    pub fn unpaid(&self) -> bool {
        self.payout_script.is_none() && self.newest().is_some_and(|j| j.unallocated_sats > 0)
    }

    /// The next job for the chips, from the newest job with a new miner extranonce, its merkle
    /// root hashed with `D`; `None` without a job.
    pub fn roll<D: Digest<OutputSize = U32>>(&mut self) -> Result<Option<MiningJob>, JobPrepError> {
        let Some(job) = self.jobs.last() else {
            return Ok(None);
        };
        let graffiti = job.graffiti(&self.graffiti);
        let mut vout_buf = [0u8; MAX_TXOUT_LEN];
        let vouts = job.payout(self.payout_script.as_deref(), &mut vout_buf);
        let rolled = job.rolled_len(
            self.session_extranonce.len(),
            graffiti.len(),
            vouts.1.len(),
            vouts.0,
        );
        let counter = self.extranonce.to_le_bytes();
        self.extranonce = self.extranonce.wrapping_add(1);
        let mut prefix = Vec::<u8, MAX_MINER_EXTRANONCE_LEN>::new();
        let _ = prefix.extend_from_slice(&self.session_extranonce);
        let _ = prefix.extend_from_slice(&counter[..rolled]);
        let prepared = prepare_job_with::<D>(
            &job.wire(),
            &prefix,
            self.payout_script.as_deref(),
            graffiti,
        )?;
        let mut pool_job_id = String::new();
        let _ = write!(pool_job_id, "{}:{}", job.job_id, self.target_id);
        Ok(Some(MiningJob {
            pool_job_id,
            extranonce2: Vec::from_slice(prepared.miner_extranonce()).unwrap_or_default(),
            version: prepared.version,
            prev_blockhash: prepared.prev_hash,
            merkle_root: prepared.merkle_root,
            ntime: prepared.ntime,
            nbits: prepared.nbits,
            version_mask: prepared.version_rolling_mask & BIP320_MASK,
            difficulty: self.difficulty,
        }))
    }

    /// The frame that submits `share`, a nonce found on a job rolled from this work, as share
    /// `share_id` against the target the job was rolled with, written to `buf`; `None` when its
    /// job is no longer kept or the frame does not fit.
    pub fn submission(&self, share: &Share, share_id: u8, buf: &mut [u8]) -> Option<usize> {
        let (job_id, target_id) = parse_job_id(&share.job_id)?;
        let job = self.jobs.iter().find(|j| j.job_id == job_id)?;
        let graffiti = job.graffiti(&self.graffiti);
        let mut vout_buf = [0u8; MAX_TXOUT_LEN];
        let vouts = job.payout(self.payout_script.as_deref(), &mut vout_buf);
        let len = stream_legacy_coinbase(&job.parts(&share.extranonce2, graffiti, vouts), |_| {});
        let submit = SubmitShare {
            share_id,
            target_id,
            job_id,
            nonce: share.nonce,
            ntime: share.ntime,
            version: share.version,
            miner_extranonce: &share.extranonce2,
            miner_graffiti: graffiti,
            miner_vout_count: vouts.0,
            miner_vouts: vouts.1,
            coinbase_weight_need: coinbase_weight_need(len)?,
        };
        encode_frame(&StratumMessage::SubmitShare(submit), buf).ok()
    }

    /// What the newest job's coinbase tells (height, tag, outputs), checked against
    /// `payout_user`.
    pub fn coinbase_info(&self, payout_user: Option<&str>) -> Option<CoinbaseInfo> {
        let job = self.newest()?;
        let graffiti = job.graffiti(&self.graffiti);
        let mut vout_buf = [0u8; MAX_TXOUT_LEN];
        let vouts = job.payout(self.payout_script.as_deref(), &mut vout_buf);
        let rolled = job.rolled_len(
            self.session_extranonce.len(),
            graffiti.len(),
            vouts.1.len(),
            vouts.0,
        );
        let mut prefix = Vec::<u8, MAX_MINER_EXTRANONCE_LEN>::new();
        let _ = prefix.extend_from_slice(&self.session_extranonce);
        let _ = prefix.extend_from_slice(&[0u8; ROLLED_LEN][..rolled]);
        let mut extranonce = [0u8; MAX_MINER_EXTRANONCE_LEN];
        let extranonce_len =
            build_miner_extranonce(&prefix, &job.wire(), graffiti.len(), &mut extranonce)?;
        let mut coinbase = AllocVec::new();
        stream_legacy_coinbase(
            &job.parts(&extranonce[..extranonce_len], graffiti, vouts),
            |b| coinbase.extend_from_slice(b),
        );
        // the coinbase around the extranonce, after the scriptSig length (one byte up to 100)
        let start = SCRIPTSIG_LEN_OFFSET + 1 + job.script_sig_head.len();
        let end = start + extranonce_len;
        coinbase_info(
            coinbase.get(..start)?,
            coinbase.get(end..)?,
            0,
            extranonce_len,
            payout_user,
        )
    }
}

/// The first `N` bytes of `bytes`.
fn cut<const N: usize>(bytes: &[u8]) -> Vec<u8, N> {
    Vec::from_slice(&bytes[..bytes.len().min(N)]).unwrap_or_default()
}

#[cfg(test)]
mod tests;
