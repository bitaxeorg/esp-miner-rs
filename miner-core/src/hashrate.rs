//! Hashrate measured from the nonces the chips return, or from their hash counters.

/// Hashes behind one nonce at difficulty 1, on average.
const HASHES_PER_DIFFICULTY: f64 = 4_294_967_296.0;

/// Nonces counted over a sliding window of `N` buckets of `bucket_ms` each.
///
/// The chips only return nonces at least as difficult as their ticket mask, so each nonce stands
/// for `difficulty × 2^32` hashes on average. The hashrate is the hashes of the nonces in the
/// window divided by the window, or by the time since the start while the window isn't full yet.
pub struct HashrateMeter<const N: usize> {
    counts: [u32; N],
    /// Bucket of `counts` the current time falls in.
    current: usize,
    /// Start of the current bucket (ms).
    bucket_start_ms: u64,
    bucket_ms: u64,
    start_ms: u64,
}

impl<const N: usize> HashrateMeter<N> {
    /// A meter starting at `now_ms`, its window `N × bucket_ms` long.
    pub fn new(now_ms: u64, bucket_ms: u64) -> Self {
        Self {
            counts: [0; N],
            current: 0,
            bucket_start_ms: now_ms,
            bucket_ms: bucket_ms.max(1),
            start_ms: now_ms,
        }
    }

    /// Counts a nonce returned at `now_ms`.
    pub fn record(&mut self, now_ms: u64) {
        self.record_n(now_ms, 1);
    }

    /// Counts `n` nonces returned at `now_ms`.
    pub fn record_n(&mut self, now_ms: u64, n: u32) {
        self.advance(now_ms);
        self.counts[self.current] = self.counts[self.current].saturating_add(n);
    }

    /// Hashrate (GH/s) at `now_ms` of chips returning nonces at `difficulty`.
    pub fn ghs(&mut self, now_ms: u64, difficulty: u32) -> f64 {
        self.advance(now_ms);
        let window_ms = (now_ms - self.start_ms).min(N as u64 * self.bucket_ms);
        if window_ms == 0 {
            return 0.0;
        }
        let nonces: u64 = self.counts.iter().map(|&c| u64::from(c)).sum();
        nonces as f64 * f64::from(difficulty) * HASHES_PER_DIFFICULTY
            / (window_ms as f64 / 1000.0)
            / 1e9
    }

    /// Moves the current bucket to `now_ms`, emptying the buckets left behind.
    fn advance(&mut self, now_ms: u64) {
        let elapsed = now_ms.saturating_sub(self.bucket_start_ms) / self.bucket_ms;
        for _ in 0..elapsed.min(N as u64) {
            self.current = (self.current + 1) % N;
            self.counts[self.current] = 0;
        }
        self.bucket_start_ms += elapsed * self.bucket_ms;
    }
}

/// The last reading of each chip's hash counter, which counts one per 2^32 hashes (a nonce at
/// difficulty 1) and wraps around.
pub struct HashCounters<const N: usize> {
    last: [Option<u32>; N],
}

impl<const N: usize> Default for HashCounters<N> {
    fn default() -> Self {
        Self { last: [None; N] }
    }
}

impl<const N: usize> HashCounters<N> {
    /// Counts since the previous reading of chip `chip`'s counter (0 for its first reading, or
    /// for a chip beyond `N`).
    pub fn delta(&mut self, chip: usize, value: u32) -> u32 {
        let Some(last) = self.last.get_mut(chip) else {
            return 0;
        };
        let delta = last.map_or(0, |previous| value.wrapping_sub(previous));
        *last = Some(value);
        delta
    }
}

/// A hash domain is low below this fraction of the best domain of its chip.
pub const DOMAIN_LOW_FRACTION: f32 = 0.25;
/// Readings in a row that make a low hash domain a stopped one.
pub const DOMAIN_STOPPED_READINGS: u8 = 12;
/// The best domain of a chip must reach this many GH/s for the others to be judged.
pub const DOMAIN_MIN_BEST_GHS: f32 = 1.0;
/// Where a chip reads one supply tier per hash domain (its core supply split into tiers in
/// series), a low domain whose tier is this far below the median of the chip's other tiers has
/// collapsed: it is stopped after [`DOMAIN_COLLAPSED_READINGS`] readings in a row.
pub const DOMAIN_COLLAPSE_MV: f32 = 20.0;
pub const DOMAIN_COLLAPSED_READINGS: u8 = 2;

/// Watches the hash domains of each chip for one that stops hashing while the others go on: its
/// rate below [`DOMAIN_LOW_FRACTION`] of the best domain of its chip for
/// [`DOMAIN_STOPPED_READINGS`] readings in a row, or for [`DOMAIN_COLLAPSED_READINGS`] when its
/// supply tier has collapsed. `N` is the number of domains of all chips.
pub struct DomainWatch<const N: usize> {
    /// Low readings in a row, per domain: chip × domains per chip + domain.
    low: [u8; N],
}

impl<const N: usize> Default for DomainWatch<N> {
    fn default() -> Self {
        Self { low: [0; N] }
    }
}

impl<const N: usize> DomainWatch<N> {
    /// Takes a reading of chip `chip`'s domains, in GH/s, `per_chip` slots per chip. Returns a
    /// domain of that chip which has just been low for [`DOMAIN_STOPPED_READINGS`] readings in a
    /// row; its count starts again, so a domain that stays stopped is reported again that many
    /// readings later.
    pub fn reading(&mut self, chip: usize, per_chip: usize, domains: &[f32]) -> Option<usize> {
        self.reading_with_tiers(chip, per_chip, domains, &[])
    }

    /// As [`DomainWatch::reading`], with the chip's supply tiers in mV, one per domain (NaN for a
    /// tier not read; ignored unless there is one per domain): a low domain whose tier has
    /// collapsed is reported after [`DOMAIN_COLLAPSED_READINGS`] readings.
    pub fn reading_with_tiers(
        &mut self,
        chip: usize,
        per_chip: usize,
        domains: &[f32],
        tiers: &[f32],
    ) -> Option<usize> {
        if domains.len() < 2 {
            return None;
        }
        let best = domains.iter().copied().fold(0.0f32, f32::max);
        let tiers = (tiers.len() == domains.len()).then_some(tiers);
        let mut stopped = None;
        for (d, &rate) in domains.iter().enumerate().take(per_chip) {
            let Some(low) = self.low.get_mut(chip * per_chip + d) else {
                continue;
            };
            if best >= DOMAIN_MIN_BEST_GHS && rate < best * DOMAIN_LOW_FRACTION {
                *low = low.saturating_add(1);
            } else {
                *low = 0;
            }
            let needed = if tiers.is_some_and(|t| collapsed(t, d)) {
                DOMAIN_COLLAPSED_READINGS
            } else {
                DOMAIN_STOPPED_READINGS
            };
            if *low >= needed {
                *low = 0;
                stopped.get_or_insert(d);
            }
        }
        stopped
    }

    /// Forgets every reading: the rates of a ramp or of a restart say nothing about a domain.
    pub fn clear(&mut self) {
        self.low = [0; N];
    }
}

/// Whether tier `d` is [`DOMAIN_COLLAPSE_MV`] below the median of the others read.
fn collapsed(tiers: &[f32], d: usize) -> bool {
    let Some(&own) = tiers.get(d).filter(|t| t.is_finite()) else {
        return false;
    };
    let mut others: heapless::Vec<f32, 16> = tiers
        .iter()
        .enumerate()
        .filter(|&(i, t)| i != d && t.is_finite())
        .map(|(_, &t)| t)
        .collect();
    if others.is_empty() {
        return false;
    }
    others.sort_unstable_by(f32::total_cmp);
    let n = others.len();
    let median = if n % 2 == 1 {
        others[n / 2]
    } else {
        (others[n / 2 - 1] + others[n / 2]) / 2.0
    };
    own + DOMAIN_COLLAPSE_MV < median
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_collapsed_tier_is_reported_at_once() {
        // the Gamma 600 of 2026-12-11: domain 0 stopped, its tier 228 mV, the others about 275
        let mut watch = DomainWatch::<4>::default();
        let rates = [0.0, 275.8, 292.0, 238.9];
        let tiers = [228.0, 272.6, 278.0, 279.8];
        for _ in 1..DOMAIN_COLLAPSED_READINGS {
            assert_eq!(watch.reading_with_tiers(0, 4, &rates, &tiers), None);
        }
        assert_eq!(watch.reading_with_tiers(0, 4, &rates, &tiers), Some(0));
        // a tier not read, or tiers that are not one per domain, leave the minute
        let mut watch = DomainWatch::<4>::default();
        let unread = [f32::NAN, 272.6, 278.0, 279.8];
        let short = [228.0, 272.6];
        for _ in 1..DOMAIN_STOPPED_READINGS {
            assert_eq!(watch.reading_with_tiers(0, 4, &rates, &unread), None);
        }
        let mut watch = DomainWatch::<4>::default();
        for _ in 1..DOMAIN_STOPPED_READINGS {
            assert_eq!(watch.reading_with_tiers(0, 4, &rates, &short), None);
        }
        // a domain whose tier fell while it hashes is not stopped
        let mut watch = DomainWatch::<4>::default();
        for _ in 0..DOMAIN_STOPPED_READINGS {
            assert_eq!(
                watch.reading_with_tiers(0, 4, &[270.0, 275.8, 292.0, 238.9], &tiers),
                None
            );
        }
    }

    #[test]
    fn a_stopped_domain_is_reported_after_a_minute() {
        // the Supra 401 of 2026-12-07: domain 1 at 6 GH/s, the others near 160
        let mut watch = DomainWatch::<4>::default();
        let rates = [165.3, 6.0, 161.0, 155.8];
        for _ in 1..DOMAIN_STOPPED_READINGS {
            assert_eq!(watch.reading(0, 4, &rates), None);
        }
        assert_eq!(watch.reading(0, 4, &rates), Some(1));
        // counted again from zero
        for _ in 1..DOMAIN_STOPPED_READINGS {
            assert_eq!(watch.reading(0, 4, &rates), None);
        }
        assert_eq!(watch.reading(0, 4, &rates), Some(1));
        // with the tiers of a chip hashing normally: still a minute
        let mut watch = DomainWatch::<4>::default();
        let tiers = [263.7, 260.6, 266.9, 268.9];
        for _ in 1..DOMAIN_STOPPED_READINGS {
            assert_eq!(watch.reading_with_tiers(0, 4, &rates, &tiers), None);
        }
        assert_eq!(watch.reading_with_tiers(0, 4, &rates, &tiers), Some(1));
    }

    #[test]
    fn a_domain_that_recovers_starts_over() {
        let mut watch = DomainWatch::<4>::default();
        for _ in 0..DOMAIN_STOPPED_READINGS - 1 {
            watch.reading(0, 4, &[160.0, 6.0, 160.0, 160.0]);
        }
        assert_eq!(watch.reading(0, 4, &[160.0, 150.0, 160.0, 160.0]), None);
        for _ in 1..DOMAIN_STOPPED_READINGS {
            assert_eq!(watch.reading(0, 4, &[160.0, 6.0, 160.0, 160.0]), None);
        }
        assert_eq!(watch.reading(0, 4, &[160.0, 6.0, 160.0, 160.0]), Some(1));
    }

    #[test]
    fn domains_judged_against_the_best_of_their_chip() {
        let mut watch = DomainWatch::<8>::default();
        let mut found = None;
        for _ in 0..DOMAIN_STOPPED_READINGS {
            // chip 0 healthy and uneven, chip 1 with three stopped domains
            assert_eq!(watch.reading(0, 4, &[140.0, 160.0, 120.0, 150.0]), None);
            found = watch.reading(1, 4, &[2.0, 0.0, 158.0, 1.0]);
        }
        assert_eq!(found, Some(0));
    }

    #[test]
    fn nothing_judged_while_the_chip_barely_hashes() {
        // the first reading after a start (counter deltas 0), or a chip being brought up
        let mut watch = DomainWatch::<4>::default();
        for _ in 0..2 * DOMAIN_STOPPED_READINGS {
            assert_eq!(watch.reading(0, 4, &[0.0, 0.0, 0.0, 0.0]), None);
            assert_eq!(watch.reading(0, 4, &[0.5, 0.0, 0.1, 0.0]), None);
        }
    }

    #[test]
    fn clear_forgets_the_low_readings() {
        let mut watch = DomainWatch::<4>::default();
        for _ in 0..DOMAIN_STOPPED_READINGS - 1 {
            watch.reading(0, 4, &[160.0, 6.0, 160.0, 160.0]);
        }
        watch.clear();
        assert_eq!(watch.reading(0, 4, &[160.0, 6.0, 160.0, 160.0]), None);
    }

    #[test]
    fn counter_deltas_wrap_around() {
        let mut counters = HashCounters::<2>::default();
        assert_eq!(counters.delta(0, 100), 0);
        assert_eq!(counters.delta(0, 350), 250);
        assert_eq!(counters.delta(1, 0xFFFF_FFF0), 0);
        assert_eq!(counters.delta(1, 0x10), 0x20);
        assert_eq!(counters.delta(2, 5), 0);
    }

    #[test]
    fn counted_hashes_give_the_hashrate() {
        // 525 MHz × 2040 small cores = 1071 GH/s: 249.4 counts per second, 1247 every 5 s
        let mut meter = HashrateMeter::<6>::new(0, 10_000);
        for t in 0..12 {
            meter.record_n(t * 5_000, 1_247);
        }
        // 12 × 1247 counts × 2^32 hashes in the 59.999 s since the start
        assert_close(meter.ghs(60_000 - 1, 1), 1_071.18);
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 0.01, "{actual} != {expected}");
    }

    #[test]
    fn no_nonce_no_hashrate() {
        let mut meter = HashrateMeter::<6>::new(1_000, 10_000);
        assert_eq!(meter.ghs(1_000, 256), 0.0);
        assert_eq!(meter.ghs(31_000, 256), 0.0);
    }

    #[test]
    fn partial_window_uses_the_elapsed_time() {
        let mut meter = HashrateMeter::<6>::new(0, 10_000);
        for t in 0..10 {
            meter.record(t * 2_000);
        }
        // 10 nonces × 256 × 2^32 hashes in 20 s
        assert_close(meter.ghs(20_000, 256), 549.76);
    }

    #[test]
    fn full_window_drops_the_oldest_buckets() {
        let mut meter = HashrateMeter::<6>::new(0, 10_000);
        for t in 0..60 {
            meter.record(t * 1_000);
        }
        // 60 nonces in the 59.999 s since the start
        assert_close(meter.ghs(60_000 - 1, 256), 1_099.53);
        // 30 s later the first 30 nonces have left the window
        assert_close(meter.ghs(90_000 - 1, 256), 549.76);
        // and after a whole window without nonces nothing is left
        assert_eq!(meter.ghs(200_000, 256), 0.0);
    }
}
