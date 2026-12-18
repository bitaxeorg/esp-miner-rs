//! Weak cores on a slower clock. A core diagnosis (`core_diag`) names the cores in error of each
//! chip; where each core picks its own hash clock (BM1368, BM1370: PLL0, PLL1 or PLL2), those cores
//! go on PLL1, a step below the chip's PLL0. A chip's hash domains are tiers of its core supply in
//! series: a slower core draws less, so its domain takes voltage from the others, enough to stop a
//! domain at its edge. Every domain of a chip therefore gets as many slower cores: its cores in
//! error, then its healthiest cores. A second diagnosis keeps the plan when the chips' errors fall
//! and their nonces do not, and undoes it otherwise.

use alloc::vec::Vec;
use core::fmt::Write;

use crate::core_diag::{Diagnosis, End, Verdict};
use crate::json::JsonWriter;

/// How far below the chip's clock the slowed cores run, in MHz.
pub const STEP_MHZ: f32 = 12.5;
/// At most a quarter of a hash domain's cores are slowed.
pub const MAX_SHARE_DIVISOR: usize = 4;
/// A plan is kept when the trial's error rate is at most this share of the baseline's, in %,
pub const KEEP_ERRORS_PERCENT: f64 = 75.0;
/// and its nonces a second are no fewer than the baseline's less this many standard deviations of
/// the two counts.
pub const KEEP_SIGMAS: f64 = 2.0;
/// The trial diagnosis lasts as long as the baseline's, at least this, in s.
pub const MIN_TRIAL_S: u32 = 120;
/// A diagnosis shorter than this makes no plan, in s.
pub const MIN_BASELINE_S: u32 = 60;

/// Why a core is slowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// It is in error at the chip's clock.
    Weak = 1,
    /// A healthy core slowed so that its domain draws as the others do.
    Balance = 2,
}

impl Role {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Role::Weak),
            2 => Some(Role::Balance),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Weak => "weak",
            Role::Balance => "balance",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slowed {
    pub core: u16,
    pub role: Role,
}

/// A diagnosis's totals over every core of every chip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Figures {
    pub hits: u32,
    pub errors: u32,
    pub nonces: u32,
    pub duration_ms: u32,
}

impl Figures {
    pub fn of(d: &Diagnosis) -> Self {
        let mut f = Figures {
            nonces: d.nonces(),
            duration_ms: d.duration_ms.min(u64::from(u32::MAX)) as u32,
            ..Default::default()
        };
        for chip in 0..d.chips() {
            for core in 0..d.cores() {
                f.hits = f.hits.saturating_add(d.hits(chip, core).unwrap_or(0));
                f.errors = f.errors.saturating_add(d.errors(chip, core).unwrap_or(0));
            }
        }
        f
    }

    /// The share of the hits that were errors.
    pub fn error_rate(&self) -> Option<f64> {
        (self.hits > 0).then(|| f64::from(self.errors) / f64::from(self.hits))
    }

    /// Nonces a second.
    pub fn nonce_rate(&self) -> Option<f64> {
        (self.duration_ms > 0)
            .then(|| f64::from(self.nonces) * 1000.0 / f64::from(self.duration_ms))
    }
}

/// The cores to slow, chip by chip, and the diagnosis they come from.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// The chips' clock of the diagnosis: the plan holds at that clock only.
    pub frequency_mhz: f32,
    pub step_mhz: f32,
    /// Each chip's slowed cores, in core order.
    pub chips: Vec<Vec<Slowed>>,
    pub baseline: Figures,
    /// The baseline diagnosis's window, in s, which the trial's follows.
    pub baseline_s: u32,
}

impl Plan {
    /// The slowed cores' clock, in MHz.
    pub fn clock_mhz(&self) -> f32 {
        self.frequency_mhz - self.step_mhz
    }

    /// Whether the plan holds at the chips' `frequency_mhz`.
    pub fn holds_at(&self, frequency_mhz: f32) -> bool {
        (frequency_mhz - self.frequency_mhz).abs() < 0.5
    }

    pub fn count(&self, role: Role) -> usize {
        self.chips
            .iter()
            .flatten()
            .filter(|s| s.role == role)
            .count()
    }

    /// The trial diagnosis's window, in s.
    pub fn trial_s(&self) -> u32 {
        self.baseline_s.max(MIN_TRIAL_S)
    }
}

/// The plan of diagnosis `d`, or why it makes none.
pub fn plan(d: &Diagnosis) -> Result<Plan, &'static str> {
    if d.end != Some(End::Completed) {
        return Err("The last diagnosis did not complete");
    }
    if d.duration_ms < u64::from(MIN_BASELINE_S) * 1000 {
        return Err("The last diagnosis is shorter than a minute");
    }
    if d.slowed_cores > 0 {
        return Err("The last diagnosis ran with cores slowed: run a new one");
    }
    if !d.core_counts {
        return Err("The last diagnosis could not count each core's errors");
    }
    let domains = d.domains().max(1);
    let per_domain = d.cores() / domains;
    let cap = (per_domain / MAX_SHARE_DIVISOR).max(1);
    let small = d.small_cores();
    let mut chips = Vec::with_capacity(d.chips());
    for chip in 0..d.chips() {
        let stats = d.stats(chip);
        let verdicts: Vec<Verdict> = (0..d.cores())
            .map(|core| d.verdict(chip, core, &stats))
            .collect();
        let errors = |core: usize| d.errors(chip, core).unwrap_or(0);
        // each domain's cores in error, the worst first, at most `cap`
        let mut weak: Vec<Vec<usize>> = alloc::vec![Vec::new(); domains];
        for (core, verdict) in verdicts.iter().enumerate() {
            if *verdict == Verdict::Errors {
                weak[d.domain_of(core).min(domains - 1)].push(core);
            }
        }
        for cores in weak.iter_mut() {
            cores.sort_by_key(|&core| (core::cmp::Reverse(errors(core)), core));
            cores.truncate(cap);
        }
        let k = weak.iter().map(Vec::len).max().unwrap_or(0);
        let mut slowed = Vec::new();
        if k > 0 {
            for (domain, weak) in weak.iter().enumerate() {
                slowed.extend(weak.iter().map(|&core| Slowed {
                    core: core as u16,
                    role: Role::Weak,
                }));
                // the healthiest full cores of the domain: no error, then the most hits
                let mut healthy: Vec<usize> = (0..d.cores())
                    .filter(|&core| {
                        d.domain_of(core) == domain
                            && verdicts[core] == Verdict::Ok
                            && small.of(core) == small.per_core
                    })
                    .collect();
                healthy.sort_by_key(|&core| {
                    let hits = d.hits(chip, core).unwrap_or(0);
                    (errors(core), core::cmp::Reverse(hits), core)
                });
                let need = k - weak.len();
                if healthy.len() < need {
                    return Err("A hash domain has too few healthy cores to balance the others");
                }
                slowed.extend(healthy[..need].iter().map(|&core| Slowed {
                    core: core as u16,
                    role: Role::Balance,
                }));
            }
            slowed.sort_by_key(|s| s.core);
        }
        chips.push(slowed);
    }
    if chips.iter().all(Vec::is_empty) {
        return Err("No core is in error");
    }
    Ok(Plan {
        frequency_mhz: d.frequency_mhz,
        step_mhz: STEP_MHZ,
        chips,
        baseline: Figures::of(d),
        baseline_s: (d.duration_ms / 1000) as u32,
    })
}

/// Why a plan was undone or dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The trial's error rate did not fall enough.
    ErrorsNotLower,
    /// The trial counted fewer nonces a second.
    FewerNonces,
    /// The trial diagnosis did not complete.
    TrialIncomplete,
    /// A chip's PLL1 did not lock.
    PllNotLocked,
    /// A hash domain stopped while the plan held.
    DomainStopped { chip: u8, domain: u8 },
}

impl Reason {
    fn code(self) -> (u8, u8, u8) {
        match self {
            Reason::ErrorsNotLower => (1, 0, 0),
            Reason::FewerNonces => (2, 0, 0),
            Reason::TrialIncomplete => (3, 0, 0),
            Reason::PllNotLocked => (4, 0, 0),
            Reason::DomainStopped { chip, domain } => (5, chip, domain),
        }
    }

    fn from_code(code: u8, a: u8, b: u8) -> Option<Self> {
        Some(match code {
            1 => Reason::ErrorsNotLower,
            2 => Reason::FewerNonces,
            3 => Reason::TrialIncomplete,
            4 => Reason::PllNotLocked,
            5 => Reason::DomainStopped { chip: a, domain: b },
            _ => return None,
        })
    }

    /// The reason as the API says it.
    pub fn write(self, out: &mut impl Write) {
        let _ = match self {
            Reason::ErrorsNotLower => out.write_str("the chips' errors did not fall enough"),
            Reason::FewerNonces => out.write_str("the chips returned fewer nonces"),
            Reason::TrialIncomplete => out.write_str("the trial diagnosis did not complete"),
            Reason::PllNotLocked => out.write_str("the slower clock (PLL1) did not lock"),
            Reason::DomainStopped { chip, domain } => {
                write!(out, "chip {chip} hash domain {domain} stopped")
            }
        };
    }
}

/// Whether the trial's figures keep the plan of `baseline`.
pub fn judge(baseline: &Figures, trial: &Figures) -> Result<(), Reason> {
    let (Some(eb), Some(et), Some(rb), Some(rt)) = (
        baseline.error_rate(),
        trial.error_rate(),
        baseline.nonce_rate(),
        trial.nonce_rate(),
    ) else {
        return Err(Reason::TrialIncomplete);
    };
    if et * 100.0 > eb * KEEP_ERRORS_PERCENT {
        return Err(Reason::ErrorsNotLower);
    }
    // the relative standard deviation of the ratio of two Poisson counts
    let (nb, nt) = (f64::from(baseline.nonces), f64::from(trial.nonces));
    if nb == 0.0 || nt == 0.0 {
        return Err(Reason::TrialIncomplete);
    }
    let variance = 1.0 / nb + 1.0 / nt;
    let drop = 1.0 - rt / rb;
    if drop > 0.0 && drop * drop > KEEP_SIGMAS * KEEP_SIGMAS * variance {
        return Err(Reason::FewerNonces);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Applied, waiting for the trial diagnosis.
    Trial,
    /// Kept by its trial: applied whenever the chips run at its clock.
    Kept,
    /// Undone by its trial.
    Undone(Reason),
    /// Dropped while it held.
    Dropped(Reason),
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Trial => "trial",
            State::Kept => "kept",
            State::Undone(_) => "undone",
            State::Dropped(_) => "dropped",
        }
    }

    pub fn reason(self) -> Option<Reason> {
        match self {
            State::Undone(r) | State::Dropped(r) => Some(r),
            _ => None,
        }
    }
}

/// A plan and where it stands.
#[derive(Clone, Debug, PartialEq)]
pub struct Tuning {
    pub plan: Plan,
    pub state: State,
    /// The trial diagnosis's figures, once it ended.
    pub trial: Option<Figures>,
}

impl Tuning {
    pub fn new(plan: Plan) -> Self {
        Self {
            plan,
            state: State::Trial,
            trial: None,
        }
    }

    /// Whether the plan goes on the chips (at its clock).
    pub fn active(&self) -> bool {
        matches!(self.state, State::Trial | State::Kept)
    }

    /// Ends the trial with its diagnosis's figures, `None` when it did not complete or ran at
    /// another clock. True when the plan is kept.
    pub fn end_trial(&mut self, trial: Option<Figures>) -> bool {
        if self.state != State::Trial {
            return false;
        }
        self.trial = trial;
        self.state = match trial.map(|t| judge(&self.plan.baseline, &t)) {
            Some(Ok(())) => State::Kept,
            Some(Err(reason)) => State::Undone(reason),
            None => State::Undone(Reason::TrialIncomplete),
        };
        self.state == State::Kept
    }

    /// Drops an active plan for `reason`.
    pub fn drop_for(&mut self, reason: Reason) {
        if self.active() {
            self.state = State::Dropped(reason);
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.plan.count(Role::Weak) * 6);
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        let (state, reason) = match self.state {
            State::Trial => (1, None),
            State::Kept => (2, None),
            State::Undone(r) => (3, Some(r)),
            State::Dropped(r) => (4, Some(r)),
        };
        out.push(state);
        let (code, a, b) = reason.map_or((0, 0, 0), Reason::code);
        out.extend_from_slice(&[code, a, b]);
        put32(&mut out, self.plan.frequency_mhz.to_bits());
        put32(&mut out, self.plan.step_mhz.to_bits());
        put32(&mut out, self.plan.baseline_s);
        put_figures(&mut out, &self.plan.baseline);
        match &self.trial {
            Some(t) => {
                out.push(1);
                put_figures(&mut out, t);
            }
            None => out.push(0),
        }
        out.push(self.plan.chips.len().min(255) as u8);
        for chip in self.plan.chips.iter().take(255) {
            out.extend_from_slice(&(chip.len().min(usize::from(u16::MAX)) as u16).to_le_bytes());
            for s in chip.iter().take(usize::from(u16::MAX)) {
                out.extend_from_slice(&s.core.to_le_bytes());
                out.push(s.role as u8);
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        if r.take(2)? != MAGIC || r.u8()? != VERSION {
            return None;
        }
        let state = r.u8()?;
        let (code, a, b) = (r.u8()?, r.u8()?, r.u8()?);
        let reason = Reason::from_code(code, a, b);
        let state = match state {
            1 => State::Trial,
            2 => State::Kept,
            3 => State::Undone(reason?),
            4 => State::Dropped(reason?),
            _ => return None,
        };
        let frequency_mhz = f32::from_bits(r.u32()?);
        let step_mhz = f32::from_bits(r.u32()?);
        let baseline_s = r.u32()?;
        let baseline = r.figures()?;
        let trial = match r.u8()? {
            0 => None,
            1 => Some(r.figures()?),
            _ => return None,
        };
        let chips = usize::from(r.u8()?);
        let mut plan_chips = Vec::with_capacity(chips);
        for _ in 0..chips {
            let n = usize::from(r.u16()?);
            let mut slowed = Vec::with_capacity(n);
            for _ in 0..n {
                let core = r.u16()?;
                let role = Role::from_u8(r.u8()?)?;
                slowed.push(Slowed { core, role });
            }
            plan_chips.push(slowed);
        }
        if !r.0.is_empty() || !frequency_mhz.is_finite() || !step_mhz.is_finite() {
            return None;
        }
        Some(Tuning {
            plan: Plan {
                frequency_mhz,
                step_mhz,
                chips: plan_chips,
                baseline,
                baseline_s,
            },
            state,
            trial,
        })
    }
}

const MAGIC: [u8; 2] = *b"CT";
const VERSION: u8 = 1;

fn put32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_figures(out: &mut Vec<u8>, f: &Figures) {
    put32(out, f.hits);
    put32(out, f.errors);
    put32(out, f.nonces);
    put32(out, f.duration_ms);
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn figures(&mut self) -> Option<Figures> {
        Some(Figures {
            hits: self.u32()?,
            errors: self.u32()?,
            nonces: self.u32()?,
            duration_ms: self.u32()?,
        })
    }
}

/// What the API shows of the slowed cores.
pub struct View<'a> {
    /// Whether the board's chips have a clock per core.
    pub supported: bool,
    pub tuning: Option<&'a Tuning>,
    /// What the last diagnosis would slow, or why it slows nothing.
    pub proposal: Option<Result<Plan, &'static str>>,
    /// Whether the plan is on the chips now.
    pub applied: bool,
}

fn write_figures<W: Write>(j: &mut JsonWriter<W>, f: &Figures) {
    j.begin_object()
        .field_num("hits", f.hits)
        .field_num("errors", f.errors)
        .field_num("nonces", f.nonces)
        .key("duration")
        .fixed(f64::from(f.duration_ms) / 1000.0, 1)
        .end_object();
}

fn write_plan<W: Write>(j: &mut JsonWriter<W>, p: &Plan) {
    j.begin_object()
        .key("frequency")
        .fixed(f64::from(p.frequency_mhz), 2)
        .key("clock")
        .fixed(f64::from(p.clock_mhz()), 2)
        .field_num("weak", p.count(Role::Weak))
        .field_num("balance", p.count(Role::Balance))
        .field_num("trialDuration", p.trial_s())
        .key("baseline");
    write_figures(j, &p.baseline);
    j.key("chips").begin_array();
    for chip in &p.chips {
        j.begin_array();
        for s in chip {
            j.begin_array().num(s.core).str(s.role.as_str()).end_array();
        }
        j.end_array();
    }
    j.end_array().end_object();
}

/// Writes the `tuning` member of the core diagnosis's JSON document.
pub fn write_json<W: Write>(j: &mut JsonWriter<W>, view: &View) {
    j.key("tuning")
        .begin_object()
        .field_bool("supported", view.supported)
        .field_str("state", view.tuning.map_or("none", |t| t.state.as_str()))
        .field_bool("applied", view.applied)
        .key("reason");
    match view.tuning.and_then(|t| t.state.reason()) {
        Some(reason) => {
            let mut text = heapless::String::<64>::new();
            reason.write(&mut text);
            j.str(&text);
        }
        None => {
            j.null();
        }
    }
    j.key("plan");
    match view.tuning {
        Some(t) => write_plan(j, &t.plan),
        None => {
            j.null();
        }
    }
    j.key("trial");
    match view.tuning.and_then(|t| t.trial.as_ref()) {
        Some(f) => write_figures(j, f),
        None => {
            j.null();
        }
    }
    j.key("proposal");
    match &view.proposal {
        Some(Ok(p)) => write_plan(j, p),
        _ => {
            j.null();
        }
    }
    j.key("refusal");
    match &view.proposal {
        Some(Err(why)) => j.str(why),
        _ => j.null(),
    };
    j.end_object();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_diag::{CoreReading, SmallCores};
    use alloc::boxed::Box;

    /// A diagnosis of one 80-core chip in 4 domains at 475 MHz over 120 s: every core 210 hits;
    /// `errors` gives some cores' errors.
    fn diagnosis(errors: &[(usize, u32)]) -> Diagnosis {
        let cores = 80;
        let readings: Box<[CoreReading]> = alloc::vec![CoreReading::default(); cores].into();
        let mut d = Diagnosis::new(readings, 1, cores, 4, 120, 475.0);
        d.set_small_cores(SmallCores {
            per_core: 8,
            short: &[(79, 7)],
        });
        let starts = alloc::vec![Some(0u16); cores];
        let ends: Vec<Option<u16>> = (0..cores)
            .map(|c| Some(if c == 79 { 184 } else { 210 }))
            .collect();
        d.set_counts(0, false, &starts);
        d.set_counts(0, true, &ends);
        for core in 0..cores {
            let hits = if core == 79 { 184 } else { 210 };
            let lost = errors
                .iter()
                .find(|&&(c, _)| c == core)
                .map_or(0, |&(_, e)| e);
            for _ in 0..hits - lost {
                d.record(Some(0), Some(core), Some(true));
            }
        }
        d.duration_ms = 120_000;
        d.end = Some(End::Completed);
        d
    }

    #[test]
    fn slows_each_domain_alike() {
        // the Supra 401 of 2026-12-14: cores 4 and 51 lose two thirds, core 6 a sixth
        let d = diagnosis(&[(4, 135), (6, 36), (51, 130), (33, 2)]);
        let p = plan(&d).unwrap();
        assert_eq!(p.clock_mhz(), 462.5);
        let chip = &p.chips[0];
        let weak: Vec<u16> = chip
            .iter()
            .filter(|s| s.role == Role::Weak)
            .map(|s| s.core)
            .collect();
        assert_eq!(weak, [4, 6, 51]);
        // two in each domain: domain 0 has two weak cores
        for domain in 0..4 {
            let n = chip
                .iter()
                .filter(|s| s.core as usize / 20 == domain)
                .count();
            assert_eq!(n, 2, "domain {domain}");
        }
        // the balance cores have no error and all their small cores
        for s in chip.iter().filter(|s| s.role == Role::Balance) {
            assert_ne!(s.core, 33);
            assert_ne!(s.core, 79);
        }
        assert_eq!(p.count(Role::Balance), 5);
        assert_eq!(p.trial_s(), 120);
    }

    #[test]
    fn no_plan_without_errors_or_a_completed_window() {
        assert_eq!(plan(&diagnosis(&[(33, 2)])), Err("No core is in error"));
        let mut d = diagnosis(&[(4, 135)]);
        d.end = Some(End::Stopped);
        assert!(plan(&d).is_err());
        let mut d = diagnosis(&[(4, 135)]);
        d.duration_ms = 30_000;
        assert!(plan(&d).is_err());
        let mut d = diagnosis(&[(4, 135)]);
        d.slowed_cores = 2;
        assert!(plan(&d).is_err());
    }

    #[test]
    fn caps_a_domain_at_a_quarter() {
        // seven cores in error in domain 1: five slowed (20 / 4), the worst
        let errors: Vec<(usize, u32)> = (20..27).map(|c| (c, 40 + c as u32)).collect();
        let p = plan(&diagnosis(&errors)).unwrap();
        let weak: Vec<u16> = p.chips[0]
            .iter()
            .filter(|s| s.role == Role::Weak)
            .map(|s| s.core)
            .collect();
        assert_eq!(weak, [22, 23, 24, 25, 26]);
        assert_eq!(p.count(Role::Balance), 15);
    }

    fn figures(errors: u32, nonces: u32) -> Figures {
        Figures {
            hits: nonces + errors,
            errors,
            nonces,
            duration_ms: 120_000,
        }
    }

    #[test]
    fn judges_the_trial() {
        let baseline = figures(500, 16_476);
        // the 401 with cores 4, 6 and 51 at 462.5 MHz
        assert_eq!(judge(&baseline, &figures(207, 16_661)), Ok(()));
        // fewer errors but far fewer nonces
        assert_eq!(
            judge(&baseline, &figures(207, 15_500)),
            Err(Reason::FewerNonces)
        );
        // a little noise in the nonces is no reason
        assert_eq!(judge(&baseline, &figures(207, 16_300)), Ok(()));
        assert_eq!(
            judge(&baseline, &figures(450, 16_661)),
            Err(Reason::ErrorsNotLower)
        );
        assert_eq!(
            judge(&baseline, &Figures::default()),
            Err(Reason::TrialIncomplete)
        );
    }

    #[test]
    fn a_trial_keeps_or_undoes() {
        let p = plan(&diagnosis(&[(4, 135), (51, 130)])).unwrap();
        let mut t = Tuning::new(p.clone());
        assert!(t.active());
        assert!(t.end_trial(Some(figures(100, 16_700))));
        assert_eq!(t.state, State::Kept);
        t.drop_for(Reason::DomainStopped { chip: 0, domain: 1 });
        assert_eq!(
            t.state,
            State::Dropped(Reason::DomainStopped { chip: 0, domain: 1 })
        );
        assert!(!t.active());
        let mut t = Tuning::new(p);
        assert!(!t.end_trial(None));
        assert_eq!(t.state, State::Undone(Reason::TrialIncomplete));
    }

    #[test]
    fn stored_and_read_back() {
        let p = plan(&diagnosis(&[(4, 135), (6, 36), (51, 130)])).unwrap();
        let mut t = Tuning::new(p);
        let bytes = t.encode();
        assert_eq!(Tuning::decode(&bytes), Some(t.clone()));
        t.end_trial(Some(figures(450, 16_000)));
        t.drop_for(Reason::PllNotLocked);
        let bytes = t.encode();
        assert_eq!(Tuning::decode(&bytes), Some(t.clone()));
        assert_eq!(Tuning::decode(&bytes[..bytes.len() - 1]), None);
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(Tuning::decode(&longer), None);
    }

    #[test]
    fn json() {
        let p = plan(&diagnosis(&[(4, 135), (51, 130)])).unwrap();
        let mut t = Tuning::new(p);
        t.end_trial(Some(figures(450, 16_000)));
        let mut out = alloc::string::String::new();
        let mut j = JsonWriter::new(&mut out);
        j.begin_object();
        write_json(
            &mut j,
            &View {
                supported: true,
                tuning: Some(&t),
                proposal: Some(Err("No core is in error")),
                applied: false,
            },
        );
        j.end_object();
        j.finish().unwrap();
        assert!(out.contains("\"state\":\"undone\""), "{out}");
        assert!(out.contains("\"reason\":\"the chips' errors did not fall enough\""));
        assert!(out.contains("\"clock\":462.50"));
        assert!(out.contains("[4,\"weak\"]"));
        assert!(out.contains("\"refusal\":\"No core is in error\""));
        assert!(out.contains("\"proposal\":null"));
    }
}
