//! The best nonces ever found, most difficult first, and their storage: one entry per slot, the
//! slots in any order, a new entry written into the slot of the one it pushes out.

use core::fmt::Write;

use heapless::{String, Vec};

/// Entries kept, and the slots they are stored in.
pub const SCOREBOARD_SIZE: usize = 20;
/// The longest job ID or extranonce2 kept, in characters: the stored form's fields hold 31.
pub const FIELD_MAX: usize = 31;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub difficulty: f64,
    pub job_id: String<32>,
    /// Hex.
    pub extranonce2: String<32>,
    pub ntime: u32,
    pub nonce: u32,
    pub version_bits: u32,
}

impl Entry {
    /// A job ID or extranonce2 as kept: its first [`FIELD_MAX`] characters.
    pub fn field(s: &str) -> String<32> {
        let end = s.char_indices().nth(FIELD_MAX).map_or(s.len(), |(i, _)| i);
        String::try_from(&s[..end]).unwrap_or_default()
    }

    /// The stored form: `difficulty;job;extranonce2;ntime;nonce;version bits`, difficulty with
    /// one decimal, the numbers in decimal.
    pub fn encode(&self) -> String<128> {
        let mut s = String::new();
        let _ = write!(
            s,
            "{:.1};{};{};{};{};{}",
            self.difficulty,
            self.job_id,
            self.extranonce2,
            self.ntime,
            self.nonce,
            self.version_bits
        );
        s
    }

    /// Reads the stored form.
    pub fn decode(s: &str) -> Option<Self> {
        Self::parse(s).map(|(entry, _)| entry)
    }

    /// Reads the stored form, and tells whether it is the older one, whose nonce and version
    /// bits are 8 uppercase hex digits: both fields of 8 characters, and one of them with a
    /// leading 0 or a letter, which a decimal number never has.
    fn parse(s: &str) -> Option<(Self, bool)> {
        let mut parts = s.split(';');
        let difficulty = parts.next()?.parse().ok()?;
        let job_id = String::try_from(parts.next()?).ok()?;
        let extranonce2 = String::try_from(parts.next()?).ok()?;
        let ntime = parts.next()?.parse().ok()?;
        let (nonce, version_bits) = (parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        let hexish = |f: &str| f.starts_with('0') || f.bytes().any(|b| b.is_ascii_uppercase());
        let old =
            nonce.len() == 8 && version_bits.len() == 8 && (hexish(nonce) || hexish(version_bits));
        let number = |f: &str| {
            if old {
                u32::from_str_radix(f, 16).ok()
            } else {
                f.parse().ok()
            }
        };
        let entry = Self {
            difficulty,
            job_id,
            extranonce2,
            ntime,
            nonce: number(nonce)?,
            version_bits: number(version_bits)?,
        };
        Some((entry, old))
    }
}

/// The [`SCOREBOARD_SIZE`] most difficult entries, sorted by difficulty, highest first, each with
/// its storage slot.
#[derive(Default)]
pub struct Scoreboard {
    entries: Vec<Entry, SCOREBOARD_SIZE>,
    /// The slot of each entry, in the same order.
    slots: Vec<u8, SCOREBOARD_SIZE>,
    /// The slots to write, one bit each.
    dirty: u32,
}

impl Scoreboard {
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            slots: Vec::new(),
            dirty: 0,
        }
    }

    /// The board stored in `slots`, in any order. An empty or unreadable slot is free; an entry in
    /// the older form is to be written again.
    pub fn load<'a>(slots: impl IntoIterator<Item = &'a str>) -> Self {
        let mut board = Self::new();
        for (slot, text) in slots.into_iter().enumerate().take(SCOREBOARD_SIZE) {
            if let Some((entry, old)) = Entry::parse(text) {
                board.insert(entry, slot as u8);
                if old {
                    board.dirty |= 1 << slot;
                }
            }
        }
        board
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Whether an entry of `difficulty` would make it to the board.
    pub fn qualifies(&self, difficulty: f64) -> bool {
        !self.entries.is_full()
            || self
                .entries
                .last()
                .is_some_and(|e| difficulty > e.difficulty)
    }

    /// Adds `entry` if it makes it to the board, in the slot of the entry it pushes out, or the
    /// first free one. Returns whether it did.
    pub fn consider(&mut self, entry: Entry) -> bool {
        if !self.qualifies(entry.difficulty) {
            return false;
        }
        let slot = if self.entries.is_full() {
            self.entries.pop();
            self.slots.pop().unwrap_or(0)
        } else {
            (0..SCOREBOARD_SIZE as u8)
                .find(|s| !self.slots.contains(s))
                .unwrap_or(0)
        };
        self.insert(entry, slot);
        self.dirty |= 1 << slot;
        true
    }

    /// The slots to write since the last call, with their stored form.
    pub fn take_changes(&mut self) -> Vec<(usize, String<128>), SCOREBOARD_SIZE> {
        let mut changes = Vec::new();
        for (entry, &slot) in self.entries.iter().zip(&self.slots) {
            if self.dirty & (1 << slot) != 0 {
                let _ = changes.push((usize::from(slot), entry.encode()));
            }
        }
        self.dirty = 0;
        changes
    }

    fn insert(&mut self, entry: Entry, slot: u8) {
        if self.entries.is_full() {
            return;
        }
        let at = self
            .entries
            .iter()
            .position(|e| entry.difficulty > e.difficulty)
            .unwrap_or(self.entries.len());
        let _ = self.entries.insert(at, entry);
        let _ = self.slots.insert(at, slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(difficulty: f64) -> Entry {
        Entry {
            difficulty,
            job_id: String::try_from("6a1f").unwrap(),
            extranonce2: String::try_from("00000001").unwrap(),
            ntime: 1_700_000_000,
            nonce: 0x1234_abcd,
            version_bits: 0x0020_0000,
        }
    }

    #[test]
    fn keeps_the_best_sorted() {
        let mut board = Scoreboard::new();
        for d in 1..=25 {
            board.consider(entry(d as f64));
        }
        assert_eq!(board.entries().len(), SCOREBOARD_SIZE);
        assert_eq!(board.entries()[0].difficulty, 25.0);
        assert_eq!(board.entries()[19].difficulty, 6.0);
        assert!(!board.consider(entry(5.0)));
        assert!(board.consider(entry(7.5)));
        assert_eq!(board.entries()[18].difficulty, 7.5);
        assert_eq!(board.entries()[19].difficulty, 7.0);
    }

    #[test]
    fn stored_form_is_esp_miners() {
        let e = entry(123456.75);
        assert_eq!(
            e.encode(),
            "123456.8;6a1f;00000001;1700000000;305441741;2097152"
        );
        let back = Entry::decode(&e.encode()).unwrap();
        assert_eq!(back.difficulty, 123456.8);
        assert_eq!(back.nonce, e.nonce);
        assert_eq!(back.version_bits, e.version_bits);
        assert_eq!(Entry::decode("garbage"), None);
        assert_eq!(Entry::decode("1.0;j;e;1;2;3;4"), None);
    }

    #[test]
    fn reads_the_older_hex_form() {
        let (e, old) = Entry::parse("123456.8;6a1f;00000001;1700000000;1234ABCD;00200000").unwrap();
        assert!(old);
        assert_eq!((e.nonce, e.version_bits), (0x1234_abcd, 0x0020_0000));
        // a nonce of digits only, told by the version bits' leading 0
        let (e, old) = Entry::parse("5.0;j;e;1;12345678;00000000").unwrap();
        assert!(old);
        assert_eq!((e.nonce, e.version_bits), (0x1234_5678, 0));
        // decimal numbers of 8 digits are ESP-Miner's
        let (e, old) = Entry::parse("5.0;j;e;1;12345678;20000000").unwrap();
        assert!(!old);
        assert_eq!((e.nonce, e.version_bits), (12_345_678, 20_000_000));
        let (e, old) = Entry::parse("5.0;j;e;1;4023233417;536870912").unwrap();
        assert!(!old);
        assert_eq!((e.nonce, e.version_bits), (4_023_233_417, 536_870_912));
    }

    fn stored(board: &mut Scoreboard) -> [std::string::String; SCOREBOARD_SIZE] {
        let mut slots: [std::string::String; SCOREBOARD_SIZE] = Default::default();
        for (slot, text) in board.take_changes() {
            slots[slot] = text.as_str().into();
        }
        slots
    }

    #[test]
    fn a_new_entry_takes_the_slot_of_the_one_it_pushes_out() {
        // ESP-Miner's unordered slots: slot i holds difficulty 100 + (i * 7) % 20
        let texts: std::vec::Vec<std::string::String> = (0..SCOREBOARD_SIZE)
            .map(|i| format!("{}.0;j;e;1;{};0", 100 + (i * 7) % 20, i))
            .collect();
        let mut board = Scoreboard::load(texts.iter().map(|s| s.as_str()));
        assert_eq!(board.entries().len(), SCOREBOARD_SIZE);
        assert_eq!(board.entries()[0].difficulty, 119.0);
        assert_eq!(board.entries()[19].difficulty, 100.0);
        assert!(board.take_changes().is_empty());
        // the lowest, 100, is in slot 0: the new entry goes there alone
        assert!(board.consider(entry(150.0)));
        let changes = board.take_changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].0, 0);
        assert!(changes[0].1.starts_with("150.0;"));
        assert_eq!(board.entries()[0].difficulty, 150.0);
        // the next lowest, 101, is in slot 3 (3 × 7 = 21)
        assert!(board.consider(entry(149.0)));
        assert_eq!(board.take_changes()[0].0, 3);
    }

    #[test]
    fn free_slots_are_used_first_and_old_entries_rewritten() {
        let mut texts: [&str; SCOREBOARD_SIZE] = [""; SCOREBOARD_SIZE];
        texts[0] = "9.0;j;e;1;1234ABCD;00200000";
        texts[1] = "garbage";
        texts[2] = "8.0;j;e;1;305441741;2097152";
        let mut board = Scoreboard::load(texts);
        assert_eq!(board.entries().len(), 2);
        let slots = stored(&mut board);
        // the older form is written again in decimal, the rest left alone
        assert_eq!(slots[0], "9.0;j;e;1;305441741;2097152");
        assert!(slots[1..].iter().all(|s| s.is_empty()));
        // the unreadable slot is free
        assert!(board.consider(entry(1.0)));
        assert!(!stored(&mut board)[1].is_empty());
        assert!(board.consider(entry(2.0)));
        assert!(!stored(&mut board)[3].is_empty());
    }

    #[test]
    fn long_fields_are_cut_to_31_characters() {
        let job = "0123456789abcdef0123456789abcdef0123456789";
        assert_eq!(Entry::field(job).as_str(), &job[..31]);
        assert_eq!(Entry::field("6a1f").as_str(), "6a1f");
        let mut e = entry(3.0);
        e.job_id = Entry::field(job);
        e.extranonce2 = Entry::field(&job[..32]);
        let stored = e.encode();
        assert_eq!(stored.split(';').nth(1).unwrap().len(), 31);
        assert_eq!(stored.split(';').nth(2).unwrap().len(), 31);
        assert_eq!(Entry::decode(&stored), Some(e));
    }
}
