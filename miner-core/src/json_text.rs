//! Values written into the JSON documents the firmware builds piece by piece.

use core::fmt::Write;

/// A JSON number of a measure, 0 when not finite.
pub(crate) struct Number(pub f32);

impl core::fmt::Display for Number {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        if self.0.is_finite() {
            write!(f, "{}", self.0)
        } else {
            f.write_str("0")
        }
    }
}

/// A JSON string of text that holds no quote, backslash nor control character but those it
/// drops.
pub(crate) struct Plain<'a>(pub &'a str);

impl core::fmt::Display for Plain<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.write_char('"')?;
        for c in self
            .0
            .chars()
            .filter(|&c| c != '"' && c != '\\' && !c.is_control())
        {
            f.write_char(c)?;
        }
        f.write_char('"')
    }
}
