//! Statistics history: samples of the miner's measurements, for the charts.
//!
//! Each value is kept as a `u16` with a per-column scale, `u16::MAX` standing for no value.

use crate::json::JsonWriter;

/// The columns, in the order of the statistics API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Hashrate,
    Hashrate1m,
    Hashrate10m,
    Hashrate1h,
    ErrorPercentage,
    AsicTemp,
    AsicTemp2,
    VrTemp,
    AsicVoltage,
    Voltage,
    Power,
    Current,
    FanSpeed,
    FanRpm,
    Fan2Rpm,
    WifiRssi,
    FreeHeap,
    ResponseTimeMin,
    ResponseTimeMax,
}

pub const COLUMNS: usize = 19;

impl Column {
    pub const ALL: [Column; COLUMNS] = [
        Column::Hashrate,
        Column::Hashrate1m,
        Column::Hashrate10m,
        Column::Hashrate1h,
        Column::ErrorPercentage,
        Column::AsicTemp,
        Column::AsicTemp2,
        Column::VrTemp,
        Column::AsicVoltage,
        Column::Voltage,
        Column::Power,
        Column::Current,
        Column::FanSpeed,
        Column::FanRpm,
        Column::Fan2Rpm,
        Column::WifiRssi,
        Column::FreeHeap,
        Column::ResponseTimeMin,
        Column::ResponseTimeMax,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Column::Hashrate => "hashrate",
            Column::Hashrate1m => "hashrate_1m",
            Column::Hashrate10m => "hashrate_10m",
            Column::Hashrate1h => "hashrate_1h",
            Column::ErrorPercentage => "errorPercentage",
            Column::AsicTemp => "asicTemp",
            Column::AsicTemp2 => "asicTemp2",
            Column::VrTemp => "vrTemp",
            Column::AsicVoltage => "asicVoltage",
            Column::Voltage => "voltage",
            Column::Power => "power",
            Column::Current => "current",
            Column::FanSpeed => "fanSpeed",
            Column::FanRpm => "fanRpm",
            Column::Fan2Rpm => "fan2Rpm",
            Column::WifiRssi => "wifiRssi",
            Column::FreeHeap => "freeHeap",
            Column::ResponseTimeMin => "responseTimeMin",
            Column::ResponseTimeMax => "responseTimeMax",
        }
    }

    pub fn from_name(name: &str) -> Option<Column> {
        Column::ALL.into_iter().find(|c| c.name() == name)
    }

    /// Stored value per unit, and whether the value is signed. Units: GH/s, %, °C, mV, mA, W,
    /// RPM, dBm, bytes (stored / 4), ms.
    fn scale(self) -> (f32, bool) {
        match self {
            Column::Hashrate | Column::Hashrate1m | Column::Hashrate10m | Column::Hashrate1h => {
                (1.0, false)
            }
            Column::ErrorPercentage => (100.0, false),
            Column::AsicTemp | Column::AsicTemp2 | Column::VrTemp => (10.0, true),
            Column::AsicVoltage | Column::Voltage | Column::Current => (1.0, false),
            Column::Power | Column::FanSpeed => (10.0, false),
            Column::FanRpm | Column::Fan2Rpm => (1.0, false),
            Column::WifiRssi => (1.0, true),
            Column::FreeHeap => (0.25, false),
            Column::ResponseTimeMin | Column::ResponseTimeMax => (10.0, false),
        }
    }

    /// Whether the API gives this column as an integer.
    fn integer(self) -> bool {
        matches!(
            self,
            Column::AsicVoltage
                | Column::FanRpm
                | Column::Fan2Rpm
                | Column::WifiRssi
                | Column::FreeHeap
        )
    }

    fn encode(self, value: Option<f32>) -> u16 {
        let Some(v) = value.filter(|v| v.is_finite()) else {
            return u16::MAX;
        };
        let (scale, signed) = self.scale();
        let scaled = round(v * scale);
        if signed {
            scaled.clamp(i16::MIN as f32, (i16::MAX - 1) as f32) as i16 as u16
        } else {
            scaled.clamp(0.0, (u16::MAX - 1) as f32) as u16
        }
    }

    fn decode(self, raw: u16) -> Option<f32> {
        let (scale, signed) = self.scale();
        if signed {
            (raw != i16::MAX as u16 && raw != u16::MAX).then(|| raw as i16 as f32 / scale)
        } else {
            (raw != u16::MAX).then(|| raw as f32 / scale)
        }
    }
}

/// `value` rounded to the nearest integer, halves away from zero.
fn round(value: f32) -> f32 {
    if value >= 0.0 {
        (value + 0.5) as i64 as f32
    } else {
        (value - 0.5) as i64 as f32
    }
}

/// One sample: the values of every column, `None` when unknown.
pub type Values = [Option<f32>; COLUMNS];

/// Up to `N` samples, oldest first.
pub struct StatsRing<const N: usize> {
    samples: [[u16; COLUMNS]; N],
    timestamps: [u32; N],
    len: usize,
}

impl<const N: usize> Default for StatsRing<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> StatsRing<N> {
    pub const fn new() -> Self {
        Self {
            samples: [[u16::MAX; COLUMNS]; N],
            timestamps: [0; N],
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    fn encode(values: &Values) -> [u16; COLUMNS] {
        let mut raw = [u16::MAX; COLUMNS];
        for (r, (column, value)) in raw.iter_mut().zip(Column::ALL.iter().zip(values)) {
            *r = column.encode(*value);
        }
        raw
    }

    /// Removes sample `i`, the later ones moving up.
    fn remove(&mut self, i: usize) {
        self.samples.copy_within(i + 1..self.len, i);
        self.timestamps.copy_within(i + 1..self.len, i);
        self.len -= 1;
    }

    fn append(&mut self, timestamp_ms: u32, raw: [u16; COLUMNS]) {
        self.samples[self.len] = raw;
        self.timestamps[self.len] = timestamp_ms;
        self.len += 1;
    }

    /// Adds a sample taken at `timestamp_ms`, dropping the oldest when full.
    pub fn push(&mut self, timestamp_ms: u32, values: &Values) {
        if N == 0 {
            return;
        }
        if self.len == N {
            self.remove(0);
        }
        self.append(timestamp_ms, Self::encode(values));
    }

    /// Adds a sample taken at `timestamp_ms`; when full, makes room where the samples are
    /// densest, so that the history thins out with age, up to `span_ms` (then the oldest goes).
    /// A sample removed hands its response time extremes to the next one.
    pub fn push_thinned(&mut self, timestamp_ms: u32, values: &Values, span_ms: u32) {
        if N < 3 {
            return self.push(timestamp_ms, values);
        }
        if self.len == N {
            let i = if timestamp_ms.wrapping_sub(self.timestamps[0]) >= span_ms {
                0
            } else {
                self.densest()
            };
            if i > 0 {
                self.merge_response_times(i, i + 1);
            }
            self.remove(i);
        }
        self.append(timestamp_ms, Self::encode(values));
    }

    /// The sample to remove when full: halving the time range toward the half that holds more
    /// samples, down to one interval.
    fn densest(&self) -> usize {
        let (mut low, mut high) = (1, self.len - 1);
        while high - low > 1 {
            let middle = (u64::from(self.timestamps[low]) + u64::from(self.timestamps[high])) / 2;
            let mut split = (low..=high)
                .find(|&i| u64::from(self.timestamps[i]) >= middle)
                .unwrap_or(low);
            if split == low {
                split += 1;
            }
            split = split.min(high);
            if split - low > high - split + 1 {
                high = split - 1;
            } else {
                low = split;
            }
        }
        low
    }

    /// Sample `to` takes the response time extremes of `from` too.
    fn merge_response_times(&mut self, from: usize, to: usize) {
        for (column, keep_min) in [
            (Column::ResponseTimeMin, true),
            (Column::ResponseTimeMax, false),
        ] {
            let c = column as usize;
            let (a, b) = (
                column.decode(self.samples[from][c]),
                column.decode(self.samples[to][c]),
            );
            let merged = match (a.filter(|v| *v > 0.0), b.filter(|v| *v > 0.0)) {
                (Some(a), Some(b)) if keep_min => Some(a.min(b)),
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => b.or(a),
            };
            self.samples[to][c] = column.encode(merged);
        }
    }

    /// Timestamp and value of `column` in each sample, oldest first.
    pub fn series(&self, column: Column) -> impl Iterator<Item = (u32, Option<f32>)> + '_ {
        let c = column as usize;
        (0..self.len).map(move |i| (self.timestamps[i], column.decode(self.samples[i][c])))
    }

    /// Writes the statistics API object: the selected columns (all when none), the time of the
    /// request, and the samples.
    pub fn write_json<W: core::fmt::Write>(
        &self,
        json: &mut JsonWriter<W>,
        columns: &[Column],
        now_ms: u32,
    ) {
        begin_json(json, columns, now_ms);
        for index in 0..self.len {
            self.sample(index).write_json(json, columns);
        }
        end_json(json);
    }

    fn sample(&self, index: usize) -> Sample {
        Sample {
            timestamp_ms: self.timestamps[index],
            raw: self.samples[index],
        }
    }
}

/// Whether the API gives `column`: the selected ones, all when none is.
fn selected(columns: &[Column], column: Column) -> bool {
    columns.is_empty() || columns.contains(&column)
}

/// Writes the start of the statistics API object, up to its samples: the selected columns (all
/// when none) and the time of the request. The samples follow ([`Sample::write_json`]), then
/// [`end_json`].
pub fn begin_json<W: core::fmt::Write>(json: &mut JsonWriter<W>, columns: &[Column], now_ms: u32) {
    json.begin_object().field_num("currentTimestamp", now_ms);
    json.key("labels").begin_array();
    for c in Column::ALL.into_iter().filter(|c| selected(columns, *c)) {
        json.str(c.name());
    }
    json.str("timestamp").end_array();
    json.key("statistics").begin_array();
}

/// Writes the end of the statistics API object, after its samples.
pub fn end_json<W: core::fmt::Write>(json: &mut JsonWriter<W>) {
    json.end_array().end_object();
}

/// One sample as kept: when it was taken and its values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub timestamp_ms: u32,
    raw: [u16; COLUMNS],
}

impl Default for Sample {
    fn default() -> Self {
        Self {
            timestamp_ms: 0,
            raw: [u16::MAX; COLUMNS],
        }
    }
}

impl Sample {
    /// Writes the sample as a row of the statistics API: the selected columns (all when none),
    /// then its time. At most 190 bytes.
    pub fn write_json<W: core::fmt::Write>(&self, json: &mut JsonWriter<W>, columns: &[Column]) {
        json.begin_array();
        for c in Column::ALL.into_iter().filter(|c| selected(columns, *c)) {
            match c.decode(self.raw[c as usize]) {
                None => json.null(),
                Some(v) if c.integer() => json.num(v as i64),
                Some(v) => json.fixed(v.into(), 2),
            };
        }
        json.num(self.timestamp_ms).end_array();
    }
}

/// A reading of a [`StatsRing`] a few samples at a time, the ring free to change between them:
/// each step gives samples taken after those already given and no later than the reading's time,
/// oldest first.
pub struct Reader {
    now_ms: u32,
    /// The age of the last sample given, at the reading's time.
    last_age: u32,
}

impl Reader {
    /// A reading at `now_ms`, the clock of the samples' timestamps.
    pub const fn new(now_ms: u32) -> Self {
        Self {
            now_ms,
            last_age: u32::MAX,
        }
    }

    /// Copies the next samples into `out`, and returns how many; 0 when none is left.
    ///
    /// Ages are taken from the reading's time, so a sample taken after it looks older than any
    /// other (its age wraps): it ends the samples given.
    pub fn next<const N: usize>(&mut self, ring: &StatsRing<N>, out: &mut [Sample]) -> usize {
        let age = |i: usize| self.now_ms.wrapping_sub(ring.timestamps[i]);
        let Some(start) = (0..ring.len).find(|&i| age(i) < self.last_age) else {
            return 0;
        };
        let mut given = 0;
        for i in start..ring.len {
            if given == out.len() || age(i) >= self.last_age {
                break;
            }
            out[given] = ring.sample(i);
            self.last_age = age(i);
            given += 1;
        }
        given
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::string::String;

    use super::*;

    fn values(hashrate: f32, temp: Option<f32>, rssi: f32) -> Values {
        let mut v = [None; COLUMNS];
        v[Column::Hashrate as usize] = Some(hashrate);
        v[Column::AsicTemp as usize] = temp;
        v[Column::WifiRssi as usize] = Some(rssi);
        v[Column::FreeHeap as usize] = Some(51_200.0);
        v
    }

    #[test]
    fn values_round_trip_with_their_scale() {
        let mut ring = StatsRing::<4>::new();
        ring.push(1000, &values(1234.4, Some(61.25), -57.0));
        let (t, v) = ring.series(Column::Hashrate).next().unwrap();
        assert_eq!((t, v), (1000, Some(1234.0)));
        assert_eq!(ring.series(Column::AsicTemp).next().unwrap().1, Some(61.3));
        assert_eq!(ring.series(Column::WifiRssi).next().unwrap().1, Some(-57.0));
        assert_eq!(
            ring.series(Column::FreeHeap).next().unwrap().1,
            Some(51_200.0)
        );
        assert_eq!(ring.series(Column::VrTemp).next().unwrap().1, None);
    }

    #[test]
    fn the_oldest_sample_is_dropped_when_full() {
        let mut ring = StatsRing::<3>::new();
        for t in 1..=5 {
            ring.push(t, &values(t as f32, None, 0.0));
        }
        let hashrates: std::vec::Vec<_> = ring
            .series(Column::Hashrate)
            .map(|(t, v)| (t, v.unwrap()))
            .collect();
        assert_eq!(hashrates, [(3, 3.0), (4, 4.0), (5, 5.0)]);
    }

    #[test]
    fn a_full_history_thins_out_with_age() {
        // 60 samples of room, one sample a second for 10 minutes, a 10 s logging interval: the
        // history may span 600 s
        let mut ring = StatsRing::<60>::new();
        for t in 0..600u32 {
            ring.push_thinned(t * 1000, &values(t as f32, None, 0.0), 60 * 10 * 1000);
        }
        let times: std::vec::Vec<u32> = ring.series(Column::Hashrate).map(|(t, _)| t).collect();
        assert_eq!(times.len(), 60);
        assert!(times.windows(2).all(|w| w[0] < w[1]));
        // the newest seconds kept, the start of the history too
        assert_eq!(times[59], 599_000);
        assert_eq!(times[58], 598_000);
        assert_eq!(times[0], 0);
        // older samples further apart than newer ones
        let first_gap = times[2] - times[1];
        let last_gap = times[59] - times[58];
        assert!(first_gap > 4 * last_gap, "{first_gap} {last_gap}");
        // past the span, the oldest go
        for t in 600..700u32 {
            ring.push_thinned(t * 1000, &values(t as f32, None, 0.0), 60 * 10 * 1000);
        }
        let oldest = ring.series(Column::Hashrate).next().unwrap().0;
        assert!(oldest >= 90_000, "{oldest}");
    }

    #[test]
    fn a_removed_sample_hands_on_its_response_times() {
        let mut ring = StatsRing::<4>::new();
        let mut v = values(1.0, None, 0.0);
        for (t, min, max) in [
            (0, None, None),
            (1, Some(12.0), Some(80.0)),
            (2, Some(30.0), Some(40.0)),
            (3, None, None),
        ] {
            v[Column::ResponseTimeMin as usize] = min;
            v[Column::ResponseTimeMax as usize] = max;
            ring.push_thinned(t, &v, 1000);
        }
        v[Column::ResponseTimeMin as usize] = None;
        v[Column::ResponseTimeMax as usize] = None;
        ring.push_thinned(4, &v, 1000);
        let mins: std::vec::Vec<_> = ring
            .series(Column::ResponseTimeMin)
            .map(|(_, v)| v)
            .collect();
        let maxs: std::vec::Vec<_> = ring
            .series(Column::ResponseTimeMax)
            .map(|(_, v)| v)
            .collect();
        assert_eq!(ring.len(), 4);
        assert!(mins.contains(&Some(12.0)), "{mins:?}");
        assert!(maxs.contains(&Some(80.0)), "{maxs:?}");
    }

    #[test]
    fn json_of_selected_columns() {
        let mut ring = StatsRing::<4>::new();
        ring.push(500, &values(100.0, None, -60.0));
        let mut json = JsonWriter::new(String::new());
        ring.write_json(
            &mut json,
            &[Column::WifiRssi, Column::Hashrate, Column::AsicTemp],
            900,
        );
        assert_eq!(
            json.finish().unwrap(),
            r#"{"currentTimestamp":900,"labels":["hashrate","asicTemp","wifiRssi","timestamp"],"statistics":[[100.00,null,-60,500]]}"#
        );
        assert_eq!(Column::from_name("fan2Rpm"), Some(Column::Fan2Rpm));
        assert_eq!(Column::from_name("bogus"), None);
    }

    /// The statistics document read through a [`Reader`] `batch` samples at a time, the output
    /// taken out of the writer after each sample.
    fn in_pieces<const N: usize>(ring: &StatsRing<N>, batch: usize, now: u32) -> String {
        let mut whole = String::new();
        let mut json = JsonWriter::new(String::new());
        begin_json(&mut json, &[], now);
        let mut reader = Reader::new(now);
        let mut samples = [Sample::default(); 8];
        loop {
            let n = reader.next(ring, &mut samples[..batch]);
            if n == 0 {
                break;
            }
            for s in &samples[..n] {
                s.write_json(&mut json, &[]);
                whole.push_str(json.output());
                json.output().clear();
            }
        }
        end_json(&mut json);
        whole.push_str(&json.finish().unwrap());
        whole
    }

    #[test]
    fn json_in_pieces_is_the_whole_document() {
        let ring_of = |count: u32| {
            let mut ring = StatsRing::<10>::new();
            for i in 1..=count {
                ring.push(1000 * i, &values(400.0 + i as f32, Some(55.5), -60.0));
            }
            ring
        };
        let whole = |ring: &StatsRing<10>, now| {
            let mut json = JsonWriter::new(String::new());
            ring.write_json(&mut json, &[], now);
            json.finish().unwrap()
        };
        let ring = ring_of(10);
        for batch in [1, 3, 8] {
            assert_eq!(in_pieces(&ring, batch, 10_000), whole(&ring, 10_000));
            // the sample taken after the reading's time is left out
            assert_eq!(in_pieces(&ring, batch, 9500), whole(&ring_of(9), 9500));
            assert_eq!(in_pieces(&ring_of(0), batch, 7), whole(&ring_of(0), 7));
        }
    }

    #[test]
    fn reader_follows_a_ring_that_changes() {
        let span = 60_000;
        let mut ring = StatsRing::<16>::new();
        let mut t = 0;
        for _ in 0..40 {
            t += 1000;
            ring.push_thinned(t, &values(500.0, None, -60.0), span);
        }
        let now = t;
        let oldest = ring.series(Column::Hashrate).next().unwrap().0;
        let mut reader = Reader::new(now);
        let mut given = std::vec::Vec::new();
        let mut samples = [Sample::default(); 3];
        loop {
            let n = reader.next(&ring, &mut samples);
            if n == 0 {
                break;
            }
            given.extend(samples[..n].iter().map(|s| s.timestamp_ms));
            // a sample a second meanwhile, the ring thinning out
            t += 1000;
            ring.push_thinned(t, &values(500.0, None, -60.0), span);
        }
        // in order, from the oldest, none taken after the reading's time (the newest at that
        // time may be gone: the ring thins out where samples are densest)
        assert!(given.windows(2).all(|w| w[0] < w[1]), "{given:?}");
        assert_eq!(given.first(), Some(&oldest));
        assert!(given.iter().all(|&g| g <= now), "{given:?}");
        assert!(given.len() >= 8, "{given:?}");
    }

    #[test]
    fn reader_across_the_clock_wrapping() {
        let mut ring = StatsRing::<8>::new();
        let times = [u32::MAX - 2500, u32::MAX - 1500, u32::MAX - 500, 499, 1499];
        for t in times {
            ring.push(t, &values(1.0, None, -60.0));
        }
        let mut reader = Reader::new(1000);
        let mut samples = [Sample::default(); 8];
        let n = reader.next(&ring, &mut samples);
        let got: std::vec::Vec<u32> = samples[..n].iter().map(|s| s.timestamp_ms).collect();
        assert_eq!(got, times[..4]);
        assert_eq!(reader.next(&ring, &mut samples), 0);
    }

    #[test]
    fn a_row_is_at_most_190_bytes() {
        let mut widest = [Some(1e9f32); COLUMNS];
        for c in [
            Column::AsicTemp,
            Column::AsicTemp2,
            Column::VrTemp,
            Column::WifiRssi,
        ] {
            widest[c as usize] = Some(-1e9);
        }
        let mut ring = StatsRing::<2>::new();
        ring.push(u32::MAX - 1, &widest);
        ring.push(u32::MAX, &widest);
        let mut json = JsonWriter::new(String::new());
        begin_json(&mut json, &[], u32::MAX);
        let mut reader = Reader::new(u32::MAX);
        let mut samples = [Sample::default(); 2];
        assert_eq!(reader.next(&ring, &mut samples), 2);
        samples[0].write_json(&mut json, &[]);
        json.output().clear();
        // the second row, with its comma
        samples[1].write_json(&mut json, &[]);
        let row = json.output().clone();
        assert!(row.starts_with(",[65534.00,"), "{row}");
        assert!(row.len() <= 190, "{} bytes: {row}", row.len());
    }
}
