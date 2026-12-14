//! Which pool to mine on: the primary, or the fallback once the primary failed [`ATTEMPTS`]
//! sessions in a row, until a check finds the primary answering again; or the fallback alone
//! when the user asks for it.
//!
//! A primary that answers the check but fails its sessions again is checked half as often each
//! time, up to [`MAX_CHECK_MS`], until it gives work.
//!
//! A pool that refuses the credentials is not tried again until the settings change: a refused
//! primary leaves the fallback in its place, unchecked, and a refused fallback leaves the
//! primary alone.

/// Failed sessions in a row after which a pool is given up for a while.
pub const ATTEMPTS: u32 = 3;
/// Wait between two sessions on the same pool (ms).
pub const RETRY_MS: u64 = 2_000;
/// Wait after a pool failed its attempts with nothing to switch to, and the first interval of
/// the primary checks while on the fallback (ms).
pub const RECOVERY_MS: u64 = 30_000;
/// The longest interval between two checks of the primary (ms).
pub const MAX_CHECK_MS: u64 = 480_000;

/// The pool to start a session on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Primary,
    /// The fallback pool. With `check_primary_ms`, the primary is checked that often, and the
    /// session ends once it answers.
    Fallback {
        check_primary_ms: Option<u64>,
    },
    /// No pool to mine on.
    Nothing,
}

impl Choice {
    pub fn is_fallback(self) -> bool {
        matches!(self, Self::Fallback { .. })
    }
}

/// How a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The pool gave work before the session ended.
    HadWork,
    /// The session ended before the pool gave work.
    Failed,
    /// The primary answered its check, during a session on the fallback.
    PrimaryBack,
    /// The pool refused the credentials.
    Refused,
}

#[derive(Clone, Copy, Debug)]
pub struct Failover {
    on_fallback: bool,
    failures: u32,
    check_ms: u64,
    /// The primary is being tried again after it answered a check, and gave no work yet.
    trying_primary: bool,
    /// The primary refused the credentials.
    primary_refused: bool,
    /// The fallback refused the credentials.
    fallback_refused: bool,
}

impl Default for Failover {
    fn default() -> Self {
        Self::new()
    }
}

impl Failover {
    pub const fn new() -> Self {
        Self {
            on_fallback: false,
            failures: 0,
            check_ms: RECOVERY_MS,
            trying_primary: false,
            primary_refused: false,
            fallback_refused: false,
        }
    }

    /// The pool for the next session. `forced`: the user asks for the fallback; `primary` and
    /// `fallback`: whether each pool is configured (a fallback that is the primary is not). A
    /// pool that refused the credentials counts as not configured.
    pub fn choose(&self, forced: bool, primary: bool, fallback: bool) -> Choice {
        let primary = primary && !self.primary_refused;
        let fallback = fallback && !self.fallback_refused;
        if forced {
            return if fallback {
                Choice::Fallback {
                    check_primary_ms: None,
                }
            } else {
                Choice::Nothing
            };
        }
        if self.on_fallback && fallback {
            return Choice::Fallback {
                check_primary_ms: primary.then_some(self.check_ms),
            };
        }
        if primary {
            Choice::Primary
        } else {
            Choice::Nothing
        }
    }

    /// Records the end of a session on `choice`, and returns how long to wait before the next
    /// one (ms). `fallback`: whether a fallback pool is configured.
    pub fn ended(&mut self, choice: Choice, end: End, fallback: bool) -> u64 {
        let fallback = fallback && !self.fallback_refused;
        if end == End::PrimaryBack {
            self.on_fallback = false;
            self.failures = 0;
            self.trying_primary = true;
            return 0;
        }
        if end == End::Refused {
            self.failures = 0;
            match choice {
                Choice::Primary => {
                    self.primary_refused = true;
                    self.trying_primary = false;
                    self.on_fallback = true;
                }
                Choice::Fallback { .. } => {
                    self.fallback_refused = true;
                    self.on_fallback = false;
                }
                Choice::Nothing => {}
            }
            return 0;
        }
        if choice == Choice::Nothing {
            return RECOVERY_MS;
        }
        if end == End::HadWork {
            self.failures = 0;
            if choice == Choice::Primary {
                self.trying_primary = false;
                self.check_ms = RECOVERY_MS;
            }
            return RETRY_MS;
        }
        self.failures += 1;
        if self.failures < ATTEMPTS {
            return RETRY_MS;
        }
        self.failures = 0;
        if choice == Choice::Primary && fallback {
            if self.trying_primary {
                self.check_ms = (self.check_ms * 2).min(MAX_CHECK_MS);
                self.trying_primary = false;
            }
            self.on_fallback = true;
            0
        } else {
            RECOVERY_MS
        }
    }

    /// Whether a pool refused the credentials since the settings last changed.
    pub fn refused(&self) -> bool {
        self.primary_refused || self.fallback_refused
    }

    /// The pool settings changed: start again from the primary.
    pub fn reset(&mut self) {
        *self = Self::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FALLBACK_CHECKING: Choice = Choice::Fallback {
        check_primary_ms: Some(RECOVERY_MS),
    };

    #[test]
    fn the_primary_is_given_up_after_three_failures() {
        let mut f = Failover::new();
        for _ in 0..ATTEMPTS - 1 {
            assert_eq!(f.choose(false, true, true), Choice::Primary);
            assert_eq!(f.ended(Choice::Primary, End::Failed, true), RETRY_MS);
        }
        assert_eq!(f.ended(Choice::Primary, End::Failed, true), 0);
        assert_eq!(f.choose(false, true, true), FALLBACK_CHECKING);
        // the fallback stays while it works
        assert_eq!(f.ended(FALLBACK_CHECKING, End::HadWork, true), RETRY_MS);
        assert_eq!(f.choose(false, true, true), FALLBACK_CHECKING);
        // until the primary answers
        assert_eq!(f.ended(FALLBACK_CHECKING, End::PrimaryBack, true), 0);
        assert_eq!(f.choose(false, true, true), Choice::Primary);
    }

    #[test]
    fn work_clears_the_failures() {
        let mut f = Failover::new();
        f.ended(Choice::Primary, End::Failed, true);
        f.ended(Choice::Primary, End::Failed, true);
        f.ended(Choice::Primary, End::HadWork, true);
        f.ended(Choice::Primary, End::Failed, true);
        assert_eq!(f.choose(false, true, true), Choice::Primary);
    }

    #[test]
    fn without_a_fallback_the_primary_waits() {
        let mut f = Failover::new();
        f.ended(Choice::Primary, End::Failed, false);
        f.ended(Choice::Primary, End::Failed, false);
        assert_eq!(f.ended(Choice::Primary, End::Failed, false), RECOVERY_MS);
        assert_eq!(f.choose(false, true, false), Choice::Primary);
        assert_eq!(f.choose(false, false, false), Choice::Nothing);
    }

    #[test]
    fn a_failing_fallback_waits_too() {
        let mut f = Failover::new();
        for _ in 0..ATTEMPTS {
            f.ended(Choice::Primary, End::Failed, true);
        }
        f.ended(FALLBACK_CHECKING, End::Failed, true);
        f.ended(FALLBACK_CHECKING, End::Failed, true);
        assert_eq!(f.ended(FALLBACK_CHECKING, End::Failed, true), RECOVERY_MS);
        assert_eq!(f.choose(false, true, true), FALLBACK_CHECKING);
    }

    #[test]
    fn the_user_can_force_the_fallback() {
        let f = Failover::new();
        assert_eq!(
            f.choose(true, true, true),
            Choice::Fallback {
                check_primary_ms: None
            }
        );
        // a forced fallback that isn't configured mines nowhere
        assert_eq!(f.choose(true, true, false), Choice::Nothing);
    }

    #[test]
    fn a_primary_that_keeps_failing_is_checked_less_often() {
        let mut f = Failover::new();
        let mut interval = RECOVERY_MS;
        for _ in 0..6 {
            for _ in 0..ATTEMPTS {
                f.ended(Choice::Primary, End::Failed, true);
            }
            assert_eq!(
                f.choose(false, true, true),
                Choice::Fallback {
                    check_primary_ms: Some(interval)
                }
            );
            f.ended(f.choose(false, true, true), End::PrimaryBack, true);
            interval = (interval * 2).min(MAX_CHECK_MS);
        }
        // work from the primary brings the interval back
        f.ended(Choice::Primary, End::HadWork, true);
        for _ in 0..ATTEMPTS {
            f.ended(Choice::Primary, End::Failed, true);
        }
        assert_eq!(f.choose(false, true, true), FALLBACK_CHECKING);
    }

    #[test]
    fn a_reset_starts_from_the_primary() {
        let mut f = Failover::new();
        for _ in 0..ATTEMPTS {
            f.ended(Choice::Primary, End::Failed, true);
        }
        f.reset();
        assert_eq!(f.choose(false, true, true), Choice::Primary);
    }

    const FALLBACK_ALONE: Choice = Choice::Fallback {
        check_primary_ms: None,
    };

    #[test]
    fn a_refused_primary_leaves_the_fallback_unchecked() {
        let mut f = Failover::new();
        assert_eq!(f.ended(Choice::Primary, End::Refused, true), 0);
        assert!(f.refused());
        assert_eq!(f.choose(false, true, true), FALLBACK_ALONE);
        // the fallback stays, failing or not: the primary is not tried again
        assert_eq!(f.ended(FALLBACK_ALONE, End::HadWork, true), RETRY_MS);
        for _ in 0..ATTEMPTS - 1 {
            assert_eq!(f.ended(FALLBACK_ALONE, End::Failed, true), RETRY_MS);
        }
        assert_eq!(f.ended(FALLBACK_ALONE, End::Failed, true), RECOVERY_MS);
        assert_eq!(f.choose(false, true, true), FALLBACK_ALONE);
        // until the settings change
        f.reset();
        assert!(!f.refused());
        assert_eq!(f.choose(false, true, true), Choice::Primary);
    }

    #[test]
    fn a_refused_pool_with_nothing_else_leaves_nothing() {
        let mut f = Failover::new();
        f.ended(Choice::Primary, End::Refused, false);
        assert_eq!(f.choose(false, true, false), Choice::Nothing);
        // a fallback the user asks for, refused
        let mut f = Failover::new();
        f.ended(FALLBACK_ALONE, End::Refused, true);
        assert_eq!(f.choose(true, true, true), Choice::Nothing);
    }

    #[test]
    fn a_refused_fallback_leaves_the_primary_alone() {
        let mut f = Failover::new();
        for _ in 0..ATTEMPTS {
            f.ended(Choice::Primary, End::Failed, true);
        }
        assert_eq!(f.ended(FALLBACK_CHECKING, End::Refused, true), 0);
        assert_eq!(f.choose(false, true, true), Choice::Primary);
        // a failing primary then waits, with no fallback to go to
        for _ in 0..ATTEMPTS - 1 {
            assert_eq!(f.ended(Choice::Primary, End::Failed, true), RETRY_MS);
        }
        assert_eq!(f.ended(Choice::Primary, End::Failed, true), RECOVERY_MS);
        assert_eq!(f.choose(false, true, true), Choice::Primary);
        // and when it refuses too, there is nothing left
        f.ended(Choice::Primary, End::Refused, true);
        assert_eq!(f.choose(false, true, true), Choice::Nothing);
    }
}
