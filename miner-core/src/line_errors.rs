//! The receive errors of the serial line the chips answer on: a byte received badly breaks one
//! frame, which its CRC drops, so mining goes on after a few of them; many in a short time mean
//! that the line no longer works.

/// Errors tolerated in [`WINDOW_MS`].
pub const TOLERATED: u8 = 10;
/// The time errors are counted over, from the first of them (ms).
pub const WINDOW_MS: u64 = 10_000;

/// The errors of a line, over the current window.
#[derive(Clone, Copy, Debug, Default)]
pub struct LineErrors {
    count: u8,
    since_ms: u64,
}

impl LineErrors {
    /// Counts an error received at `now_ms`: whether the line may go on.
    pub fn tolerate(&mut self, now_ms: u64) -> bool {
        if self.count == 0 || now_ms.saturating_sub(self.since_ms) >= WINDOW_MS {
            *self = Self {
                count: 0,
                since_ms: now_ms,
            };
        }
        self.count = self.count.saturating_add(1);
        self.count <= TOLERATED
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_now_and_then_are_tolerated() {
        let mut errors = LineErrors::default();
        for i in 0..1000 {
            assert!(errors.tolerate(i * WINDOW_MS / u64::from(TOLERATED)));
        }
    }

    #[test]
    fn too_many_errors_in_a_window_are_not() {
        let mut errors = LineErrors::default();
        for i in 0..u64::from(TOLERATED) {
            assert!(errors.tolerate(5_000 + i));
        }
        assert!(!errors.tolerate(5_100));
        assert!(!errors.tolerate(5_000 + WINDOW_MS - 1));
        // a new window
        assert!(errors.tolerate(5_000 + WINDOW_MS));
    }
}
