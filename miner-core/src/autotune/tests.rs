extern crate std;
use std::string::String as StdString;

use super::*;

/// A Gamma's options: core voltages (mV) and frequencies (MHz).
const GAMMA_VOLTAGES: [u16; 6] = [1000, 1060, 1100, 1150, 1200, 1250];
const GAMMA_FREQUENCIES: [u16; 7] = [400, 490, 525, 550, 600, 625, 690];

fn limits() -> Limits {
    Limits {
        max_temp_c: 70.0,
        max_vr_temp_c: 90.0,
        max_power_w: 40.0,
        max_current_a: Some(22.5),
        min_input_v: Some(4.5),
        min_hashrate_pct: 70.0,
    }
}

fn gamma() -> Board {
    Board::new(
        &GAMMA_VOLTAGES,
        &GAMMA_FREQUENCIES,
        limits(),
        72.0,
        100.0,
        true,
    )
}

/// A grid's cells, on the host's heap.
fn on_heap(count: usize, cell: Cell) -> Box<[Cell]> {
    std::vec![cell; count].into_boxed_slice()
}

fn values(range: Range) -> std::vec::Vec<u16> {
    range.values().unwrap().iter().copied().collect()
}

#[test]
fn a_range_ends_at_its_maximum() {
    let r = Range {
        min: 400,
        max: 690,
        step: 50,
    };
    assert_eq!(values(r), [400, 450, 500, 550, 600, 650, 690]);
    let r = Range {
        min: 1000,
        max: 1250,
        step: 50,
    };
    assert_eq!(values(r), [1000, 1050, 1100, 1150, 1200, 1250]);
    let one = Range {
        min: 500,
        max: 500,
        step: 25,
    };
    assert_eq!(values(one), [500]);
}

#[test]
fn a_range_too_long_empty_or_without_step_has_no_values() {
    let long = Range {
        min: 400,
        max: 690,
        step: 15,
    };
    assert!(long.values().is_none());
    assert!(Range {
        min: 500,
        max: 400,
        step: 25
    }
    .values()
    .is_none());
    assert!(Range {
        min: 400,
        max: 500,
        step: 0
    }
    .values()
    .is_none());
    // as many as an axis takes fit
    let full = Range {
        min: 400,
        max: 550,
        step: 10,
    };
    assert_eq!(full.values().unwrap().len(), MAX_STEPS);
}

#[test]
fn default_ranges_cover_the_options_in_at_most_eight_steps() {
    let b = gamma();
    assert_eq!(
        b.voltage,
        Range {
            min: 1000,
            max: 1250,
            step: 50
        }
    );
    assert_eq!(
        b.frequency,
        Range {
            min: 400,
            max: 690,
            step: 50
        }
    );
    // an Ultra: 1100..1300 mV, 400..575 MHz
    let v = Range::over(
        &[1100, 1150, 1200, 1250, 1300],
        &VOLTAGE_STEPS,
        DEFAULT_MAX_STEPS,
    );
    assert_eq!(values(v), [1100, 1150, 1200, 1250, 1300]);
    let f = Range::over(
        &[400, 425, 450, 475, 485, 500, 525, 550, 575],
        &FREQUENCY_STEPS,
        DEFAULT_MAX_STEPS,
    );
    assert_eq!(values(f), [400, 425, 450, 475, 500, 525, 550, 575]);
    // a GammaDuo: 350..410 MHz
    let f = Range::over(&[350, 375, 380, 400, 410], &FREQUENCY_STEPS, 8);
    assert_eq!(values(f), [350, 360, 370, 380, 390, 400, 410]);
    let config = b.default_config();
    assert_eq!(config.voltages.len() * config.frequencies.len(), 42);
    assert_eq!(config.settle_s, 60);
    assert_eq!(config.measure_s, 600);
}

#[test]
fn an_empty_start_request_takes_the_defaults() {
    let b = gamma();
    assert_eq!(parse_start("", &b).unwrap(), b.default_config());
    assert_eq!(parse_start("{}", &b).unwrap(), b.default_config());
}

#[test]
fn a_start_request_sets_axes_limits_and_durations() {
    let b = gamma();
    let c = parse_start(
        r#"{"voltageMin":1100,"voltageMax":1200,"voltageStep":50,"frequencyMin":490,
            "frequencyMax":600,"frequencyStep":55,"maxTemp":65.5,"maxVrTemp":80,
            "maxPower":25,"minHashrate":80,"settle":10,"measure":30,"unknown":"kept out"}"#,
        &b,
    )
    .unwrap();
    assert_eq!(c.voltages.as_slice(), [1100, 1150, 1200]);
    assert_eq!(c.frequencies.as_slice(), [490, 545, 600]);
    assert_eq!(c.limits.max_temp_c, 65.5);
    assert_eq!(c.limits.max_vr_temp_c, 80.0);
    assert_eq!(c.limits.max_power_w, 25.0);
    assert_eq!(c.limits.min_hashrate_pct, 80.0);
    // what the request cannot set stays the board's
    assert_eq!(c.limits.max_current_a, Some(22.5));
    assert_eq!(c.limits.min_input_v, Some(4.5));
    assert_eq!((c.settle_s, c.measure_s), (10, 30));
}

#[test]
fn a_start_request_beyond_the_board_is_refused() {
    let b = gamma();
    let refused = |body: &str| parse_start(body, &b).unwrap_err();
    assert_eq!(
        refused(r#"{"voltageMax":1300}"#).as_str(),
        "voltageMax must be from 1000 to 1250"
    );
    assert_eq!(
        refused(r#"{"frequencyMin":300}"#).as_str(),
        "frequencyMin must be from 400 to 690"
    );
    assert_eq!(
        refused(r#"{"maxTemp":75}"#).as_str(),
        "maxTemp must be from 30 to 72"
    );
    assert_eq!(
        refused(r#"{"maxPower":41}"#).as_str(),
        "maxPower must be from 1 to 40"
    );
    assert_eq!(
        refused(r#"{"minHashrate":101}"#).as_str(),
        "minHashrate must be from 0 to 100"
    );
    assert_eq!(
        refused(r#"{"settle":1}"#).as_str(),
        "settle must be from 5 to 600"
    );
    assert_eq!(
        refused(r#"{"measure":12.5}"#).as_str(),
        "measure must be from 10 to 3600"
    );
    assert_eq!(
        refused(r#"{"frequencyStep":10}"#).as_str(),
        "More than 16 frequencies: choose a larger step"
    );
    assert_eq!(
        refused(r#"{"voltageMin":1200,"voltageMax":1100}"#).as_str(),
        "The lowest core voltage is above the highest"
    );
    assert_eq!(
        refused(r#"{"settle":"10"}"#).as_str(),
        "settle must be a number"
    );
    assert_eq!(refused(r#"{"settle":10"#).as_str(), "Invalid JSON");
}

fn small_config() -> Config {
    Config {
        voltages: Vec::from_slice(&[1100, 1150, 1200]).unwrap(),
        frequencies: Vec::from_slice(&[490, 525, 550]).unwrap(),
        settle_s: 10,
        measure_s: 30,
        limits: limits(),
    }
}

fn done() -> Cell {
    Cell {
        state: CellState::Done,
        hashrate_ghs: 1000.0,
        power_w: 18.0,
        ..Cell::default()
    }
}

fn failed(reason: Reason) -> Cell {
    Cell {
        state: CellState::Failed,
        reason,
        ..Cell::default()
    }
}

#[test]
fn points_go_row_by_row_and_a_failure_skips_the_rest_of_its_row() {
    let mut run = Run::new(small_config(), 1150, 525.0, on_heap);
    assert!(run.running());
    assert_eq!(run.next_point(), Some((0, 0)));
    run.begin(0, 0);
    assert_eq!(run.cells[0].state, CellState::Running);
    run.finish(0, 0, done());
    assert_eq!(run.next_point(), Some((0, 1)));
    run.finish(0, 1, failed(Reason::Errors));
    assert_eq!(run.cells[2].state, CellState::Skipped);
    // the next core voltage, from its lowest frequency
    assert_eq!(run.next_point(), Some((1, 0)));
    run.finish(1, 0, failed(Reason::Temperature));
    assert_eq!(run.cells[4].state, CellState::Skipped);
    assert_eq!(run.cells[5].state, CellState::Skipped);
    assert_eq!(run.next_point(), Some((2, 0)));
    run.finish(2, 0, done());
    run.finish(2, 1, failed(Reason::Power));
    assert_eq!(run.cells[8].state, CellState::Skipped);
    assert_eq!(run.next_point(), None);
}

#[test]
fn a_point_is_tested_again_once_after_a_chain_error() {
    let mut run = Run::new(small_config(), 1150, 525.0, on_heap);
    run.finish(0, 0, done());
    run.begin(0, 1);
    assert!(run.retry(0, 1, Reason::Chain));
    assert_eq!(run.next_point(), Some((0, 1)));
    // its second chain error ends its row
    run.begin(0, 1);
    assert!(!run.retry(0, 1, Reason::Chain));
    run.finish(0, 1, failed(Reason::Chain));
    assert_eq!(run.cells[2].state, CellState::Skipped);
    // another point has its own second try
    assert_eq!(run.next_point(), Some((1, 0)));
    run.begin(1, 0);
    assert!(run.retry(1, 0, Reason::Chain));
}

#[test]
fn only_a_chain_error_is_tested_again() {
    let mut run = Run::new(small_config(), 1150, 525.0, on_heap);
    for reason in [
        Reason::Errors,
        Reason::Temperature,
        Reason::Power,
        Reason::HashDomain,
        Reason::Chip,
        Reason::NoHashrate,
        Reason::NotApplied,
        Reason::LowHashrate,
    ] {
        run.begin(0, 0);
        assert!(!run.retry(0, 0, reason));
        assert_eq!(run.cells[0].state, CellState::Running);
    }
}

/// A finished test of `small_config`: (0, 1) failed, so (0, 2) was skipped.
fn completed_run() -> Run {
    let mut run = Run::new(small_config(), 1150, 525.0, on_heap);
    while let Some((v, f)) = run.next_point() {
        run.begin(v, f);
        let cell = if (v, f) == (0, 1) {
            failed(Reason::Chain)
        } else {
            measured(1000.0 + 100.0 * f as f32, 18.0 + v as f32)
        };
        run.finish(v, f, cell);
    }
    run.stop(End::Completed);
    run
}

fn retest_of(run: &Run, body: &str) -> Result<RetestRequest, StdString> {
    parse_retest(body, run, &gamma()).map_err(|e| e.as_str().into())
}

#[test]
fn chosen_points_are_measured_again_and_the_others_kept() {
    let mut run = completed_run();
    let first = run.clone();
    let request = retest_of(
        &run,
        r#"{"points":[[1200,490],[1100,525],[1100,550],[1200,490]],"measure":1800}"#,
    )
    .unwrap();
    assert_eq!((request.points(), request.measure_s()), (3, 1800));
    run.retest(&request);
    assert!(run.running());
    let config = run.running_config();
    assert_eq!((config.settle_s, config.measure_s), (10, 1800));
    assert_eq!(run.config, small_config());
    assert_eq!(run.remaining_s(0), 3 * (10 + 1800 + APPLY_ESTIMATE_S));
    // row by row; a failure ends no row
    assert_eq!(run.next_point(), Some((0, 1)));
    run.begin(0, 1);
    run.finish(0, 1, failed(Reason::Chip));
    assert_eq!(run.next_point(), Some((0, 2)));
    run.begin(0, 2);
    run.finish(0, 2, measured(1234.0, 20.0));
    assert_eq!(run.next_point(), Some((2, 0)));
    run.begin(2, 0);
    run.finish(2, 0, measured(900.0, 30.0));
    assert_eq!(run.next_point(), None);
    run.stop(End::Completed);
    assert_eq!(run.end, Some(End::Completed));
    assert_eq!(run.running_config(), small_config());
    assert_eq!(run.cells[1].reason, Reason::Chip);
    assert_eq!(run.cells[2].hashrate_ghs, 1234.0);
    assert_eq!(run.cells[6].hashrate_ghs, 900.0);
    for i in [0, 3, 4, 5, 7, 8] {
        assert_eq!(run.cells[i].hashrate_ghs, first.cells[i].hashrate_ghs);
        assert_eq!(run.cells[i].state, first.cells[i].state);
    }
}

#[test]
fn points_not_measured_again_get_their_results_back() {
    let points = r#"{"points":[[1150,490],[1150,525],[1150,550]]}"#;
    for (end, expected) in [
        (End::Stopped, End::Completed),
        (End::Overheat, End::Overheat),
        (End::Paused, End::Paused),
    ] {
        let mut run = completed_run();
        let request = retest_of(&run, points).unwrap();
        run.retest(&request);
        run.begin(1, 0);
        run.finish(1, 0, measured(777.0, 19.0));
        run.begin(1, 1);
        run.live(measured(5.0, 5.0));
        // a restart now would leave the same results as a stop
        let stored = Run::decode(&run.encode(), on_heap).unwrap().restored();
        assert_eq!(stored.end, Some(End::Completed));
        run.stop(end);
        assert_eq!(run.end, Some(expected));
        for r in [&run, &stored] {
            let hashrates = [3, 4, 5].map(|i| r.cells[i].hashrate_ghs);
            assert_eq!(hashrates, [777.0, 1100.0, 1200.0]);
            assert!(r.grid()[3..6].iter().all(|c| c.state == CellState::Done));
        }
    }
}

#[test]
fn what_an_interrupted_test_had_left_is_not_tested_with_the_chosen_points() {
    let mut run = Run::new(small_config(), 1150, 525.0, on_heap);
    run.begin(0, 0);
    run.stop(End::Interrupted);
    let request = retest_of(&run, r#"{"points":[[1100,490]]}"#).unwrap();
    run.retest(&request);
    assert_eq!(run.next_point(), Some((0, 0)));
    run.begin(0, 0);
    // a chain error still gets its second try
    assert!(run.retry(0, 0, Reason::Chain));
    assert_eq!(run.next_point(), Some((0, 0)));
    run.finish(0, 0, done());
    assert_eq!(run.next_point(), None);
}

#[test]
fn a_retest_request_beyond_the_test_or_the_board_is_refused() {
    let run = completed_run();
    let refused = |body: &str| retest_of(&run, body).unwrap_err();
    assert_eq!(refused(""), "Invalid JSON");
    assert_eq!(refused("{}"), "No point to test again");
    assert_eq!(refused(r#"{"points":[]}"#), "No point to test again");
    assert_eq!(refused(r#"{"points":3}"#), "Invalid JSON");
    for point in ["[1100]", "[1100,490,1]", r#"["1100",490]"#, "1100"] {
        assert_eq!(
            refused(&format!(r#"{{"points":[{point}]}}"#)),
            "A point is a core voltage (mV) and a frequency (MHz)"
        );
    }
    assert_eq!(
        refused(r#"{"points":[[1100,500]]}"#),
        "1100 mV, 500 MHz is not in the test"
    );
    assert_eq!(
        refused(r#"{"points":[[1100,490]],"measure":9}"#),
        "measure must be from 10 to 3600"
    );
    assert_eq!(
        refused(r#"{"points":[[1100,490]],"settle":"x"}"#),
        "settle must be from 5 to 600"
    );
    // a test stored by a firmware that allowed more
    let mut wide = completed_run();
    wide.config.voltages[2] = 1300;
    assert_eq!(
        retest_of(&wide, r#"{"points":[[1300,490]]}"#).unwrap_err(),
        "1300 mV, 490 MHz is beyond what the board allows"
    );
    wide.config.limits.max_power_w = 60.0;
    assert_eq!(
        retest_of(&wide, r#"{"points":[[1100,490]]}"#).unwrap_err(),
        "The test's limits are above the board's: start a new test"
    );
    let running = Run::new(small_config(), 1150, 525.0, on_heap);
    assert_eq!(
        retest_of(&running, r#"{"points":[[1100,490]]}"#).unwrap_err(),
        "An auto-tune test is already running"
    );
}

/// The board of [`pictured`]'s tests.
fn wide_board() -> Board {
    Board {
        voltage_mv: (800, 1500),
        frequency_mhz: (25, 600),
        ..gamma()
    }
}

/// A finished test from 900 mV and 50 MHz by 50, a string a core voltage, the lowest first, a
/// letter a frequency: `D` done, `F` failed, `s` skipped, `p` pending, `i` interrupted. The points
/// done are all as good.
fn pictured(rows: &[&str]) -> Run {
    let axis = |first: u16, count: usize| (0..count as u16).map(|i| first + 50 * i).collect();
    let config = Config {
        voltages: axis(900, rows.len()),
        frequencies: axis(50, rows[0].len()),
        ..small_config()
    };
    let mut run = Run::new(config, 1150, 525.0, on_heap);
    let states = rows.iter().flat_map(|row| row.chars());
    for (cell, state) in run.cells.iter_mut().zip(states) {
        *cell = match state {
            'D' => done(),
            'F' => failed(Reason::Chip),
            's' => Cell {
                state: CellState::Skipped,
                ..Cell::default()
            },
            'i' => Cell {
                state: CellState::Interrupted,
                ..Cell::default()
            },
            _ => Cell::default(),
        };
    }
    run.end = Some(End::Completed);
    run
}

/// The picture of a test, as [`pictured`] takes it.
fn picture(run: &Run) -> std::vec::Vec<StdString> {
    let letter = |c: &Cell| match c.state {
        CellState::Pending => 'p',
        CellState::Running => 'r',
        CellState::Done => 'D',
        CellState::Failed => 'F',
        CellState::Skipped => 's',
        CellState::Interrupted => 'i',
    };
    let rows = run.grid().chunks(run.config.frequencies.len());
    rows.map(|row| row.iter().map(letter).collect()).collect()
}

fn extend(run: &mut Run, body: &str) -> Result<usize, StdString> {
    let request =
        parse_extend(body, run, &wide_board()).map_err(|e| StdString::from(e.as_str()))?;
    run.extend(&request, on_heap);
    Ok(request.points())
}

/// A test of the chips from 900 to 1350 mV and 50 to 500 MHz: core voltages ended by a failure,
/// frequencies up to 400 MHz ended by a core voltage too high for them, some points measured again
/// since: 1000 mV had failed at 100 MHz.
const WIDE: [&str; 10] = [
    "DDFsssssss",
    "DDDFssssss",
    "sDDDFsssss",
    "sDDDDFssss",
    "sDDDDDFsss",
    "sDssDDDFss",
    "sDsssDDDFs",
    "sssssDsDDD",
    "sssssssDDD",
    "ssssssssDD",
];

#[test]
fn an_extended_test_keeps_its_results_and_tests_the_points_added() {
    let mut run = pictured(&WIDE);
    let marked = run.index(9, 9);
    run.cells[marked].hashrate_ghs = 1027.0;
    let body = r#"{"voltageMax":1500,"frequencyMax":600,"measure":120}"#;
    assert_eq!(extend(&mut run, body), Ok(18));
    assert_eq!(
        run.config.voltages.as_slice(),
        [900, 950, 1000, 1050, 1100, 1150, 1200, 1250, 1300, 1350, 1400, 1450, 1500]
    );
    assert_eq!(
        run.config.frequencies.as_slice(),
        [50, 100, 150, 200, 250, 300, 350, 400, 450, 500, 550, 600]
    );
    assert_eq!((run.config.settle_s, run.config.measure_s), (10, 120));
    assert_eq!(
        picture(&run),
        [
            "DDFsssssssss",
            "DDDFssssssss",
            "sDDDFsssssss",
            "sDDDDFssssss",
            "sDDDDDFsssss",
            "sDssDDDFssss",
            "sDsssDDDFsss",
            "sssssDsDDDpp",
            "sssssssDDDpp",
            "ssssssssDDpp",
            "sssssssspppp",
            "sssssssspppp",
            "sssssssspppp",
        ]
    );
    assert_eq!(run.cells[run.index(9, 9)].hashrate_ghs, 1027.0);
    assert_eq!(run.end, None);
    assert_eq!(run.remaining_s(0), 18 * (10 + 120 + APPLY_ESTIMATE_S));
    // the rules of a test, with the results it had
    assert_eq!(run.next_point(), Some((7, 10)));
    run.begin(7, 10);
    run.finish(7, 10, failed(Reason::Chip));
    assert_eq!(run.next_point(), Some((8, 10)));
    while let Some((v, f)) = run.next_point().filter(|&(v, _)| v < 10) {
        run.begin(v, f);
        run.finish(v, f, done());
    }
    // slower and less efficient than 1350 mV, a point the test had
    run.begin(10, 8);
    run.finish(10, 8, measured(900.0, 30.0));
    assert_eq!(picture(&run)[11..], ["sssssssssppp", "sssssssssppp"]);
}

#[test]
fn a_core_voltage_or_frequency_that_ended_stays_so_once_its_points_are_measured_again() {
    // 900 mV now passes where it had failed, and no result shows why 100 MHz had ended
    let mut run = pictured(&["DDss", "DDDF", "DsDD", "DsDD"]);
    assert_eq!(
        extend(&mut run, r#"{"voltageMax":1100,"frequencyMax":250}"#),
        Ok(2 + 4)
    );
    assert_eq!(picture(&run), ["DDsss", "DDDFs", "DsDDp", "DsDDp", "psppp"]);
    // a failure under points that pass ends nothing, a core voltage failing sooner than the one
    // below ends no frequency
    let mut run = pictured(&["DDD", "FDD", "DFs"]);
    assert_eq!(
        extend(&mut run, r#"{"voltageMax":1050,"frequencyMax":200}"#),
        Ok(2 + 4)
    );
    assert_eq!(picture(&run), ["DDDp", "FDDp", "DFss", "pppp"]);
    // the last result of a frequency is worse than the one below
    let mut run = pictured(&["DD", "DD"]);
    run.cells[2] = measured(900.0, 30.0);
    assert_eq!(extend(&mut run, r#"{"voltageMax":1000}"#), Ok(1));
    assert_eq!(picture(&run), ["DD", "DD", "sp"]);
}

#[test]
fn a_test_is_extended_downward_too() {
    let mut run = pictured(&["Fsss", "DDFs"]);
    assert_eq!(
        extend(&mut run, r#"{"voltageMin":825,"frequencyMin":25}"#),
        Ok(2 * 5 + 2)
    );
    // by the step of the test, the lowest as asked for
    assert_eq!(run.config.voltages.as_slice(), [825, 850, 900, 950]);
    assert_eq!(run.config.frequencies.as_slice(), [25, 50, 100, 150, 200]);
    assert_eq!(picture(&run), ["ppppp", "ppppp", "pFsss", "pDDFs"]);
    // the step stays the same after an end closer than it
    run.stop(End::Stopped);
    extend(&mut run, r#"{"voltageMax":1060}"#).unwrap();
    assert_eq!(
        run.config.voltages.as_slice(),
        [825, 850, 900, 950, 1000, 1050, 1060]
    );
}

#[test]
fn a_test_stopped_or_cut_goes_on_with_the_same_ends() {
    let mut run = pictured(&["DDDF", "DDDD", "DDDD"]);
    assert_eq!(extend(&mut run, r#"{"voltageMax":1050}"#), Ok(4));
    run.begin(3, 0);
    run.finish(3, 0, done());
    run.begin(3, 1);
    run.live(measured(5.0, 5.0));
    // a restart, and points measured again before it goes on
    let mut run = Run::decode(&run.encode(), on_heap).unwrap().restored();
    assert_eq!(picture(&run)[3], "Dipp");
    let request = retest_of(&run, r#"{"points":[[1050,50]]}"#);
    let request = request.unwrap_err();
    assert_eq!(request, "1050 mV, 50 MHz is beyond what the board allows");
    let request = parse_retest(r#"{"points":[[1050,50]]}"#, &run, &wide_board()).unwrap();
    run.retest(&request);
    assert_eq!(run.next_point(), Some((3, 0)));
    let out = json(Some(&run), None);
    assert_eq!(out.matches(r#"["pending""#).count(), 1, "{out}");
    run.begin(3, 0);
    run.finish(3, 0, done());
    assert_eq!(run.next_point(), None);
    run.stop(End::Completed);
    assert_eq!(run.end, Some(End::Interrupted));
    assert_eq!(extend(&mut run, ""), Ok(3));
    assert_eq!(picture(&run)[3], "Dppp");
    while let Some((v, f)) = run.next_point() {
        run.begin(v, f);
        run.finish(v, f, done());
    }
    run.stop(End::Completed);
    assert_eq!(
        extend(&mut run, "{}").unwrap_err(),
        "No point to add: extend the core voltages or the frequencies"
    );
}

#[test]
fn an_extension_beyond_the_test_or_the_board_is_refused() {
    let mut run = pictured(&WIDE);
    let mut refused = |body: &str| extend(&mut run, body).unwrap_err();
    assert_eq!(refused("x"), "Invalid JSON");
    assert_eq!(
        refused(r#"{"voltageMax":1300}"#),
        "voltageMax must be from 1350 to 1500"
    );
    assert_eq!(
        refused(r#"{"voltageMin":950}"#),
        "voltageMin must be from 800 to 900"
    );
    assert_eq!(
        refused(r#"{"frequencyMax":601}"#),
        "frequencyMax must be from 500 to 600"
    );
    assert_eq!(
        refused(r#"{"frequencyMin":"a"}"#),
        "frequencyMin must be from 25 to 50"
    );
    assert_eq!(
        refused(r#"{"measure":5}"#),
        "measure must be from 10 to 3600"
    );
    assert_eq!(
        refused(r#"{"voltageMax":1350,"frequencyMax":500}"#),
        "No point to add: extend the core voltages or the frequencies"
    );
    // nothing changed
    assert_eq!(picture(&run), WIDE);
    let board = Board {
        voltage_mv: (100, 1500),
        ..wide_board()
    };
    let refused = |body: &str, board: &Board, run: &Run| {
        StdString::from(parse_extend(body, run, board).unwrap_err().as_str())
    };
    assert_eq!(
        refused(r#"{"voltageMin":500}"#, &board, &run),
        "More than 16 core voltages: extend the test less far"
    );
    assert_eq!(
        refused("", &gamma(), &run),
        "The test goes beyond what the board allows: start a new test"
    );
    run.config.limits.max_power_w = 41.0;
    assert_eq!(
        refused("", &wide_board(), &run),
        "The test's limits are above the board's: start a new test"
    );
    run.end = None;
    assert_eq!(
        refused("", &wide_board(), &run),
        "An auto-tune test is already running"
    );
}

#[test]
fn a_test_of_one_core_voltage_is_extended_by_the_step_of_the_board() {
    let mut run = pictured(&["DD"]);
    assert_eq!(extend(&mut run, r#"{"voltageMax":1010}"#), Ok(6));
    assert_eq!(run.config.voltages.as_slice(), [900, 950, 1000, 1010]);
}

#[test]
fn the_json_tells_what_an_extension_leaves_untested() {
    let out = json(Some(&pictured(&WIDE)), None);
    assert!(
        out.contains(
            r#""ended":{"voltages":[0,1,2,3,4,5,6],"frequencies":[0,1,2,3,4,5,6,7]},"defaults""#
        ),
        "{out}"
    );
}

#[test]
fn the_json_tells_the_points_measured_again() {
    let mut run = completed_run();
    assert!(json(Some(&run), None).contains(r#""retest":null,"current":null"#));
    let request = retest_of(
        &run,
        r#"{"points":[[1150,490],[1150,525]],"measure":600,"settle":20}"#,
    )
    .unwrap();
    run.retest(&request);
    run.begin(1, 0);
    run.finish(1, 0, done());
    let out = json(Some(&run), None);
    assert!(out.contains(r#""state":"running","running":true"#), "{out}");
    assert!(
        out.contains(r#""retest":{"points":2,"left":1,"settle":20,"measure":600}"#),
        "{out}"
    );
    assert!(out.contains(r#""settle":10,"measure":30,"#), "{out}");
}

/// A point measured at `hashrate_ghs` and `power_w`.
fn measured(hashrate_ghs: f32, power_w: f32) -> Cell {
    Cell {
        hashrate_ghs,
        power_w,
        ..done()
    }
}

#[test]
fn a_frequency_less_efficient_and_slower_at_a_higher_core_voltage_is_not_tested_higher() {
    let mut run = Run::new(small_config(), 1150, 525.0, on_heap);
    run.finish(0, 0, measured(1000.0, 18.0));
    run.finish(0, 1, measured(1000.0, 19.0));
    run.finish(0, 2, measured(1000.0, 18.0));
    // 490 MHz less efficient and slower at 1150 mV than at 1100 mV: not tested at 1200 mV
    run.finish(1, 0, measured(990.0, 18.5));
    assert_eq!(run.cells[6].state, CellState::Skipped);
    // 525 MHz less efficient but faster at 1150 mV: tested at 1200 mV
    run.finish(1, 1, measured(1010.0, 19.5));
    // 550 MHz more efficient at 1150 mV: tested at 1200 mV
    run.finish(1, 2, measured(1000.0, 17.5));
    assert_eq!(run.next_point(), Some((2, 1)));
    run.finish(2, 1, measured(1000.0, 19.4));
    run.finish(2, 2, measured(1000.0, 18.1));
    assert_eq!(run.next_point(), None);
    assert_eq!(run.cells[7].state, CellState::Done);
    assert_eq!(run.cells[8].state, CellState::Done);
}

#[test]
fn the_point_is_compared_with_the_nearest_core_voltage_below_that_passed() {
    let mut config = small_config();
    config.voltages = Vec::from_slice(&[1100, 1150, 1200, 1250]).unwrap();
    let run_with = |last: Cell| {
        let mut run = Run::new(config.clone(), 1150, 525.0, on_heap);
        run.finish(0, 0, measured(1000.0, 18.0));
        run.finish(1, 0, failed(Reason::Errors));
        run.finish(2, 0, last);
        run.cells[9].state
    };
    // against 1100 mV, the failed 1150 mV left out
    assert_eq!(run_with(measured(990.0, 18.5)), CellState::Skipped);
    assert_eq!(run_with(measured(1005.0, 18.5)), CellState::Pending);
    assert_eq!(run_with(measured(1000.0, 17.5)), CellState::Pending);
}

#[test]
fn a_stop_interrupts_the_running_point_and_a_restart_the_test() {
    let mut run = Run::new(small_config(), 1150, 525.0, on_heap);
    run.finish(0, 0, done());
    run.begin(0, 1);
    let restarted = run.clone().restored();
    assert_eq!(restarted.end, Some(End::Interrupted));
    assert_eq!(restarted.cells[1].state, CellState::Interrupted);
    assert_eq!(restarted.cells[0].state, CellState::Done);
    assert_eq!(restarted.cells[2].state, CellState::Pending);
    run.stop(End::Stopped);
    assert_eq!(run.end, Some(End::Stopped));
    assert_eq!(run.cells[1].state, CellState::Interrupted);
    // a finished test read back stays as it was
    assert_eq!(run.clone().restored().encode(), run.encode());
}

#[test]
fn the_estimate_counts_the_pending_points() {
    let mut run = Run::new(small_config(), 1150, 525.0, on_heap);
    run.finish(0, 0, done());
    run.begin(0, 1);
    // 7 pending points of 10 + 30 + 30 s, plus the running one
    assert_eq!(run.remaining_s(25), 7 * 70 + 25);
    run.stop(End::Completed);
    assert_eq!(run.remaining_s(25), 0);
}

#[test]
fn the_best_point_has_the_lowest_j_per_th() {
    let mut run = Run::new(small_config(), 1150, 525.0, on_heap);
    assert_eq!(run.best(), None);
    run.finish(0, 0, done());
    run.finish(
        0,
        1,
        Cell {
            power_w: 15.0,
            ..done()
        },
    );
    // a failed point is not a candidate, however efficient
    run.finish(
        0,
        2,
        Cell {
            hashrate_ghs: 2000.0,
            power_w: 1.0,
            ..failed(Reason::Errors)
        },
    );
    assert_eq!(run.best(), Some((0, 1)));
    assert!((run.cells[1].efficiency_j_th() - 15.0).abs() < 1e-4);
    assert!(Cell::default().efficiency_j_th().is_nan());
}

// ---- the measurement of a point

/// A steady chain: 1000 GH/s, 18 W, 60 °C, work all along. The counters are read every 5 s.
fn steady(t_s: u64) -> Sample {
    let read_s = t_s / 5 * 5;
    Sample {
        now_ms: t_s * 1000,
        has_work: true,
        hashes: read_s as f64 * 1e12,
        hashes_at_ms: read_s * 1000,
        valid_nonces: t_s / 2,
        invalid_nonces: 0,
        temp_c: 60.0,
        vr_temp_c: Some(55.0),
        fan_percent: Some(40.0),
        power_w: Some(18.0),
        input_v: Some(5.1),
        vcore_v: Some(1.15),
        current_a: Some(12.0),
        regulator_fault: false,
        domain_stops: 0,
        chain_restarts: 0,
        chips: 1,
        slowest_chip_ghs: 1000.0,
        fastest_chip_ghs: 1000.0,
    }
}

/// Runs `meter` from `from_s` until it finishes or `to_s`, with `sample` giving each second's
/// readings. The verdict, and the second it came.
fn run_meter(
    meter: &mut PointMeter,
    from_s: u64,
    to_s: u64,
    sample: impl Fn(u64) -> Sample,
) -> (Verdict, u64) {
    for t in from_s..=to_s {
        let v = meter.tick(&sample(t));
        if v != Verdict::Continue {
            return (v, t);
        }
    }
    (Verdict::Continue, to_s)
}

fn started(sample: impl Fn(u64) -> Sample) -> PointMeter {
    let config = small_config();
    let mut meter = PointMeter::new(&config, 1, 1000.0, &sample(0));
    meter.applied();
    meter
}

#[test]
fn a_steady_point_settles_then_is_measured_to_the_end() {
    let mut meter = started(steady);
    assert_eq!(meter.phase(), Phase::Settling);
    let (verdict, at) = run_meter(&mut meter, 1, 100, steady);
    // 10 s of settling, then 30 s measured
    assert_eq!(at, 40);
    let Verdict::Finished(cell) = verdict else {
        panic!("not finished")
    };
    assert_eq!(cell.state, CellState::Done);
    assert_eq!(cell.measured_s, 30);
    assert!((cell.hashrate_ghs - 1000.0).abs() < 0.01, "{cell:?}");
    assert_eq!(cell.power_w, 18.0);
    assert!((cell.efficiency_j_th() - 18.0).abs() < 1e-3);
    assert_eq!((cell.temp_avg_c, cell.temp_max_c), (60.0, 60.0));
    assert_eq!(cell.vr_temp_max_c, 55.0);
    assert!((cell.vcore_mv - 1150.0).abs() < 0.01);
    assert_eq!(cell.errors, 0);
    assert_eq!(cell.nonces, 15);
    assert_eq!(cell.fan_max_pct, 40.0);
}

#[test]
fn the_fan_peak_is_the_highest_duty_of_the_readings_kept() {
    // the fan at 95 % while settling, 85 % for a second while measured
    let fan = |t: u64| Sample {
        fan_percent: Some(match t {
            5 => 95.0,
            25 => 85.0,
            _ => 40.0,
        }),
        ..steady(t)
    };
    let mut meter = started(fan);
    let (verdict, _) = run_meter(&mut meter, 1, 100, fan);
    let Verdict::Finished(cell) = verdict else {
        panic!("not finished")
    };
    assert_eq!(cell.fan_max_pct, 85.0);
    // a point that fails shows the readings since the limits applied, settling included
    let failing = |t: u64| Sample {
        temp_c: if t >= 30 { 90.0 } else { 60.0 },
        ..fan(t)
    };
    let mut meter = started(failing);
    let (verdict, _) = run_meter(&mut meter, 1, 100, failing);
    let Verdict::Finished(cell) = verdict else {
        panic!("not finished")
    };
    assert_eq!((cell.state, cell.fan_max_pct), (CellState::Failed, 95.0));
    // without a fan reading, unknown
    let none = |t: u64| Sample {
        fan_percent: None,
        ..steady(t)
    };
    let mut meter = started(none);
    let (verdict, _) = run_meter(&mut meter, 1, 100, none);
    let Verdict::Finished(cell) = verdict else {
        panic!("not finished")
    };
    assert!(cell.fan_max_pct.is_nan());
}

#[test]
fn time_without_work_is_not_counted() {
    // no work from 20 s to 50 s: the point waits
    let gap = |t: u64| Sample {
        has_work: !(20..50).contains(&t),
        ..steady(t)
    };
    let mut meter = started(gap);
    let (verdict, at) = run_meter(&mut meter, 1, 200, gap);
    assert!(matches!(verdict, Verdict::Finished(c) if c.state == CellState::Done));
    // 10 s settled, then 9 s measured before the gap and 21 s after it
    assert!(at > 41 + 29, "finished at {at}");
    let Verdict::Finished(cell) = verdict else {
        unreachable!()
    };
    assert_eq!(cell.measured_s, 30);
    assert!((cell.hashrate_ghs - 1000.0).abs() < 0.01, "{cell:?}");
}

#[test]
fn errors_fail_a_point_only_when_many_and_frequent() {
    // 20 errors among 15 nonces: well above 1 %
    let bad = |t: u64| Sample {
        invalid_nonces: t.saturating_sub(10),
        ..steady(t)
    };
    let mut meter = started(bad);
    let (verdict, at) = run_meter(&mut meter, 1, 100, bad);
    let Verdict::Finished(cell) = verdict else {
        panic!("not failed")
    };
    assert_eq!(
        (cell.state, cell.reason),
        (CellState::Failed, Reason::Errors)
    );
    assert_eq!(cell.errors, 20);
    // the settle's errors are not counted: counted from 10 s, the 20th at 30 s
    assert_eq!(at, 30);
    // 19 errors never fail
    let few = |t: u64| Sample {
        invalid_nonces: t.saturating_sub(10).min(19),
        ..steady(t)
    };
    let mut meter = started(few);
    let (verdict, _) = run_meter(&mut meter, 1, 100, few);
    let Verdict::Finished(cell) = verdict else {
        panic!("not finished")
    };
    assert_eq!(cell.state, CellState::Done);
    assert_eq!(cell.errors, 19);
    // 25 errors among 3000 nonces: under 1 %
    let rare = |t: u64| Sample {
        valid_nonces: t * 100,
        invalid_nonces: t.saturating_sub(10).min(25),
        ..steady(t)
    };
    let mut meter = started(rare);
    let (verdict, _) = run_meter(&mut meter, 1, 100, rare);
    assert!(
        matches!(verdict, Verdict::Finished(c) if c.state == CellState::Done && c.errors == 25)
    );
}

#[test]
fn a_limit_fails_a_point_after_three_samples_beyond_it() {
    let hot = |t: u64| Sample {
        temp_c: if t >= 20 { 71.0 } else { 60.0 },
        ..steady(t)
    };
    let mut meter = started(hot);
    let (verdict, at) = run_meter(&mut meter, 1, 100, hot);
    assert_eq!(at, 22);
    assert!(
        matches!(verdict, Verdict::Finished(c) if c.reason == Reason::Temperature && c.temp_max_c == 71.0)
    );
    // two samples beyond, then back: no failure
    let blip = |t: u64| Sample {
        temp_c: if t == 20 || t == 21 { 71.0 } else { 60.0 },
        ..steady(t)
    };
    let mut meter = started(blip);
    let (verdict, _) = run_meter(&mut meter, 1, 100, blip);
    assert!(matches!(verdict, Verdict::Finished(c) if c.state == CellState::Done));
    for (reason, sample) in [
        (
            Reason::VrTemperature,
            Sample {
                vr_temp_c: Some(95.0),
                ..steady(0)
            },
        ),
        (
            Reason::Power,
            Sample {
                power_w: Some(41.0),
                ..steady(0)
            },
        ),
        (
            Reason::Current,
            Sample {
                current_a: Some(23.0),
                ..steady(0)
            },
        ),
        (
            Reason::InputVoltage,
            Sample {
                input_v: Some(4.4),
                ..steady(0)
            },
        ),
    ] {
        let at = |t: u64| Sample {
            now_ms: t * 1000,
            hashes_at_ms: t / 5 * 5000,
            ..sample
        };
        let mut meter = started(at);
        let (verdict, when) = run_meter(&mut meter, 1, 100, at);
        assert_eq!(when, 3, "{reason:?}");
        assert!(
            matches!(verdict, Verdict::Finished(c) if c.reason == reason),
            "{reason:?}: {verdict:?}"
        );
        // failed while settling: the cell shows the readings that failed it
        let Verdict::Finished(cell) = verdict else {
            unreachable!()
        };
        assert_eq!(cell.power_w, sample.power_w.unwrap(), "{reason:?}");
        assert_eq!(cell.vr_temp_max_c, sample.vr_temp_c.unwrap(), "{reason:?}");
        assert_eq!(cell.measured_s, 0);
        assert!(cell.hashrate_ghs.is_nan());
    }
}

#[test]
fn the_limits_wait_for_the_meter_to_be_armed() {
    let hot = |t: u64| Sample {
        temp_c: 75.0,
        ..steady(t)
    };
    let config = small_config();
    let mut meter = PointMeter::new(&config, 1, 1000.0, &hot(0));
    // applying, unarmed: the chips may still be cooling from the previous point
    assert_eq!(run_meter(&mut meter, 1, 20, hot).0, Verdict::Continue);
    assert!(!meter.cool(&hot(20)));
    assert!(meter.cool(&steady(20)));
    assert!(meter.cool(&Sample {
        temp_c: f32::NAN,
        vr_temp_c: None,
        ..steady(20)
    }));
    meter.arm();
    let (verdict, at) = run_meter(&mut meter, 21, 100, hot);
    assert_eq!(at, 23);
    assert!(matches!(verdict, Verdict::Finished(c) if c.reason == Reason::Temperature));
}

#[test]
fn a_fault_restart_or_missing_chip_fails_a_point_at_once() {
    for (reason, change) in [
        (
            Reason::RegulatorFault,
            (|s: &mut Sample| s.regulator_fault = true) as fn(&mut Sample),
        ),
        (Reason::Chain, |s: &mut Sample| s.chain_restarts = 1),
        (Reason::HashDomain, |s: &mut Sample| s.domain_stops = 3),
        (Reason::Chip, |s: &mut Sample| s.chips = 0),
    ] {
        let sample = |t: u64| {
            let mut s = steady(t);
            if t >= 15 {
                change(&mut s);
            }
            s
        };
        let mut meter = started(sample);
        let (verdict, at) = run_meter(&mut meter, 1, 100, sample);
        if reason == Reason::Chip {
            // no chip count at all (a chain being brought up) is not a missing chip
            assert!(matches!(verdict, Verdict::Finished(c) if c.state == CellState::Done));
            continue;
        }
        assert_eq!(at, 15, "{reason:?}");
        assert!(
            matches!(verdict, Verdict::Finished(c) if c.reason == reason && c.state == CellState::Failed),
            "{reason:?}: {verdict:?}"
        );
    }
    // two chips found of three
    let config = small_config();
    let mut meter = PointMeter::new(&config, 3, 1000.0, &steady(0));
    let fewer = |t: u64| Sample {
        chips: 2,
        ..steady(t)
    };
    let (verdict, at) = run_meter(&mut meter, 1, 100, fewer);
    assert_eq!(at, 1);
    assert!(matches!(verdict, Verdict::Finished(c) if c.reason == Reason::Chip));
}

#[test]
fn a_bring_up_after_a_rebase_does_not_fail_the_point() {
    // the chain counted a domain stop of the point before, then a restart the test asked for
    let counted = |t: u64| Sample {
        domain_stops: if t >= 3 { 2 } else { 1 },
        chain_restarts: if t >= 5 { 1 } else { 0 },
        ..steady(t)
    };
    let config = small_config();
    let mut meter = PointMeter::new(&config, 1, 1000.0, &counted(0));
    for t in 1..=5 {
        meter.rebase(&counted(t));
        assert_eq!(meter.tick(&counted(t)), Verdict::Continue, "{t}");
    }
    meter.applied();
    let (verdict, _) = run_meter(&mut meter, 6, 100, counted);
    assert!(matches!(verdict, Verdict::Finished(c) if c.state == CellState::Done));
    // a stop after the rebase still fails it
    let later = |t: u64| Sample {
        domain_stops: if t >= 20 { 3 } else { 2 },
        ..counted(t)
    };
    let mut meter = PointMeter::new(&config, 1, 1000.0, &later(0));
    meter.rebase(&later(6));
    meter.applied();
    let (verdict, at) = run_meter(&mut meter, 6, 100, later);
    assert_eq!(at, 20);
    assert!(matches!(verdict, Verdict::Finished(c) if c.reason == Reason::HashDomain));
}

#[test]
fn only_failures_that_may_leave_the_chips_bad_ask_for_a_bring_up() {
    for reason in [
        Reason::HashDomain,
        Reason::Chip,
        Reason::Chain,
        Reason::NoHashrate,
        Reason::RegulatorFault,
        Reason::NotApplied,
        Reason::LowHashrate,
    ] {
        assert!(reason.needs_bring_up(), "{reason:?}");
    }
    for reason in [
        Reason::None,
        Reason::Errors,
        Reason::Temperature,
        Reason::VrTemperature,
        Reason::Power,
        Reason::Current,
        Reason::InputVoltage,
    ] {
        assert!(!reason.needs_bring_up(), "{reason:?}");
    }
}

#[test]
fn a_chip_much_slower_than_the_others_fails_a_point() {
    let config = Config {
        measure_s: 600,
        ..small_config()
    };
    let slow = |t: u64| Sample {
        chips: 6,
        slowest_chip_ghs: if t >= 20 { 10.0 } else { 1000.0 },
        ..steady(t)
    };
    let mut meter = PointMeter::new(&config, 6, 1000.0, &slow(0));
    meter.applied();
    let (verdict, at) = run_meter(&mut meter, 1, 700, slow);
    // twelve counter readings, every 5 s, from 20 s
    assert_eq!(at, 75);
    assert!(matches!(verdict, Verdict::Finished(c) if c.reason == Reason::Chip));
}

#[test]
fn a_point_that_hashes_nothing_fails() {
    let idle = |t: u64| Sample {
        hashes: 0.0,
        ..steady(t)
    };
    let mut meter = started(idle);
    let (verdict, _) = run_meter(&mut meter, 1, 100, idle);
    assert!(matches!(verdict, Verdict::Finished(c) if c.reason == Reason::NoHashrate));
}

#[test]
fn a_running_point_shows_its_readings_once_measured() {
    let mut meter = started(steady);
    // settling: nothing yet
    assert_eq!(run_meter(&mut meter, 1, 9, steady).0, Verdict::Continue);
    let live = meter.live();
    assert_eq!(live.state, CellState::Running);
    assert!(live.hashrate_ghs.is_nan() && live.power_w.is_nan());
    // measured for 20 s of 30
    assert_eq!(run_meter(&mut meter, 10, 30, steady).0, Verdict::Continue);
    let live = meter.live();
    assert!((live.hashrate_ghs - 1000.0).abs() < 0.01, "{live:?}");
    assert_eq!(live.power_w, 18.0);
    assert!((live.efficiency_j_th() - 18.0).abs() < 1e-3);
    // in the run's running cell, its efficiency in the JSON
    let mut run = Run::new(small_config(), 1150, 525.0, on_heap);
    run.begin(0, 1);
    run.live(live);
    let c = run.cells[1];
    assert_eq!((c.state, c.power_w), (CellState::Running, 18.0));
    let out = json(Some(&run), None);
    assert!(
        out.contains(r#"["running",null,1000.0,18.00,18.00,"#),
        "{out}"
    );
}

#[test]
fn a_point_under_its_least_hashrate_fails() {
    // `steady` hashes 1000 GH/s; the least hashrate 70 % of the expected one
    let config = small_config();
    let measure = |expected: f32| {
        let mut meter = PointMeter::new(&config, 1, expected, &steady(0));
        meter.applied();
        run_meter(&mut meter, 1, 100, steady)
    };
    let (verdict, at) = measure(1500.0);
    // judged at the end of the measurement, the hashrate kept
    assert_eq!(at, 40);
    let Verdict::Finished(cell) = verdict else {
        panic!("not finished")
    };
    assert_eq!(
        (cell.state, cell.reason),
        (CellState::Failed, Reason::LowHashrate)
    );
    assert!((cell.hashrate_ghs - 1000.0).abs() < 0.01, "{cell:?}");
    for expected in [1400.0, f32::NAN] {
        let (verdict, _) = measure(expected);
        assert!(
            matches!(verdict, Verdict::Finished(c) if c.state == CellState::Done),
            "{expected}: {verdict:?}"
        );
    }
    // no least hashrate
    for least in [0.0, f32::NAN] {
        let config = Config {
            limits: Limits {
                min_hashrate_pct: least,
                ..limits()
            },
            ..small_config()
        };
        let mut meter = PointMeter::new(&config, 1, 1500.0, &steady(0));
        meter.applied();
        let (verdict, _) = run_meter(&mut meter, 1, 100, steady);
        assert!(
            matches!(verdict, Verdict::Finished(c) if c.state == CellState::Done),
            "{least}: {verdict:?}"
        );
    }
}

// ---- encodings

fn finished_run() -> Run {
    let mut run = Run::new(small_config(), 1150, 525.0, on_heap);
    run.finish(
        0,
        0,
        Cell {
            state: CellState::Done,
            reason: Reason::None,
            measured_s: 600,
            hashrate_ghs: 812.34,
            power_w: 14.56,
            temp_avg_c: 55.2,
            temp_max_c: 57.9,
            vr_temp_avg_c: f32::NAN,
            vr_temp_max_c: f32::NAN,
            vcore_mv: 1098.4,
            nonces: 512,
            errors: 3,
            fan_max_pct: 72.0,
        },
    );
    run.finish(
        0,
        1,
        Cell {
            measured_s: 12,
            errors: 21,
            nonces: 40,
            hashrate_ghs: 901.0,
            ..failed(Reason::Errors)
        },
    );
    run.begin(1, 0);
    run
}

/// The bytes before the cells of a stored test of three core voltages and three frequencies.
const STORED_HEADER: usize = 2 + 1 + 1 + 2 + 2 * 6 + 2 * 2 + 2 * 6 + 2 + 4;

#[test]
fn a_test_survives_its_storage() {
    let run = finished_run();
    let bytes = run.encode();
    assert_eq!(
        bytes.len(),
        STORED_HEADER + 3 * STORED_CELL + 6 * STORED_UNTESTED
    );
    let back = Run::decode(&bytes, on_heap).unwrap();
    assert_eq!(back.config, run.config);
    assert_eq!(back.end, None);
    assert_eq!((back.before_mv, back.before_mhz), (1150, 525.0));
    let c = back.cells[0];
    assert_eq!(
        (c.state, c.measured_s, c.nonces, c.errors),
        (CellState::Done, 600, 512, 3)
    );
    assert!((c.hashrate_ghs - 812.34).abs() < 0.01);
    assert!((c.power_w - 14.56).abs() < 0.01);
    assert!((c.temp_avg_c - 55.2).abs() < 0.05);
    assert!((c.vcore_mv - 1098.4).abs() < 0.05);
    assert!(c.vr_temp_avg_c.is_nan() && c.vr_temp_max_c.is_nan());
    assert_eq!(c.fan_max_pct, 72.0);
    assert!(back.cells[1].fan_max_pct.is_nan());
    assert_eq!(back.cells[1].reason, Reason::Errors);
    assert_eq!(back.cells[2].state, CellState::Skipped);
    assert_eq!(back.cells[3].state, CellState::Running);
    // read back after a restart: interrupted
    let restored = back.restored();
    assert_eq!(restored.end, Some(End::Interrupted));
    assert_eq!(restored.cells[3].state, CellState::Interrupted);
    // a 10 × 10 test measured whole fits one chunk of an NVS blob, 4000 bytes
    let mut full = Run::new(
        Config {
            voltages: Vec::from_slice(&[
                1000, 1010, 1020, 1030, 1040, 1050, 1060, 1070, 1080, 1090,
            ])
            .unwrap(),
            frequencies: Vec::from_slice(&[400, 410, 420, 430, 440, 450, 460, 470, 480, 490])
                .unwrap(),
            ..small_config()
        },
        1150,
        525.0,
        on_heap,
    );
    full.stop(End::Completed);
    let untested = full.encode().len();
    full.cells.fill(done());
    let bytes = full.encode();
    assert_eq!(
        bytes.len(),
        untested + 100 * (STORED_CELL - STORED_UNTESTED)
    );
    assert!(bytes.len() < 4000, "{}", bytes.len());
    assert_eq!(Run::decode(&bytes, on_heap).unwrap().encode(), bytes);
}

#[test]
fn a_test_stored_by_an_older_format_is_read() {
    let run = finished_run();
    let bytes = run.encode();
    // the least hashrate, after the other limits: not in versions 1 and 2
    let least = STORED_HEADER - 8;
    // every cell whole, those not tested too
    let older = |version: u8, cell: usize| {
        let mut out = bytes[..least].to_vec();
        out.extend_from_slice(&bytes[least + if version < 3 { 2 } else { 0 }..STORED_HEADER]);
        out[2] = version;
        let mut left = &bytes[STORED_HEADER..];
        while let Some(&state) = left.first() {
            let whole = state != 0 && state != 4;
            let (stored, rest) = left.split_at(if whole { STORED_CELL } else { 1 });
            left = rest;
            let mut full = stored.to_vec();
            if !whole {
                // no reason, no time; no reading; no nonce, no error; no fan
                full.extend([0; 3]);
                full.extend([0xff; 16]);
                full.extend([0; 8]);
                full.extend([0xff; 2]);
            }
            out.extend_from_slice(&full[..cell]);
        }
        out
    };
    // the first format: cells without their last two bytes, the fan
    let back = Run::decode(&older(1, STORED_CELL - 2), on_heap).unwrap();
    let c = back.cells[0];
    assert_eq!((c.state, c.nonces, c.errors), (CellState::Done, 512, 3));
    assert!((c.hashrate_ghs - 812.34).abs() < 0.01);
    assert!(c.fan_max_pct.is_nan());
    assert!(back.config.limits.min_hashrate_pct.is_nan());
    assert_eq!(back.cells[3].state, CellState::Running);
    // written again, in the current format
    assert_eq!(back.encode()[2], VERSION);
    // the second: the fan kept
    let back = Run::decode(&older(2, STORED_CELL), on_heap).unwrap();
    assert_eq!(back.cells[0].fan_max_pct, 72.0);
    assert!(back.config.limits.min_hashrate_pct.is_nan());
    assert_eq!(back.config.limits.max_power_w, 40.0);
    // the third: the least hashrate, the cells not tested whole
    let third = older(3, STORED_CELL);
    assert_eq!(third.len(), STORED_HEADER + 9 * STORED_CELL);
    assert_eq!(Run::decode(&third, on_heap).unwrap().encode(), bytes);
}

#[test]
fn bytes_that_are_not_a_test_are_refused() {
    let bytes = finished_run().encode();
    assert!(Run::decode(&bytes[..bytes.len() - 1], on_heap).is_none());
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(Run::decode(&longer, on_heap).is_none());
    let mut other = bytes.clone();
    other[2] = 9;
    assert!(Run::decode(&other, on_heap).is_none());
    assert!(Run::decode(b"", on_heap).is_none());
    assert!(Run::decode(b"ATx", on_heap).is_none());
}

fn json(run: Option<&Run>, progress: Option<&Progress>) -> StdString {
    let mut out = StdString::new();
    let mut j = JsonWriter::new(&mut out);
    write_json(&mut j, run, progress, &gamma(), (1150, 525.0));
    j.finish().unwrap();
    out
}

#[test]
fn the_json_without_a_test_gives_the_defaults_and_bounds() {
    let out = json(None, None);
    assert!(out.starts_with(r#"{"state":"idle","running":false,"settings":{"coreVoltage":1150,"frequency":525},"defaults":{"voltageMin":1000,"voltageMax":1250,"voltageStep":50,"frequencyMin":400,"frequencyMax":690,"frequencyStep":50,"maxTemp":70,"maxVrTemp":90,"maxPower":40,"minHashrate":70,"settle":60,"measure":600},"bounds":{"voltageMin":1000,"voltageMax":1250,"frequencyMin":400,"frequencyMax":690,"maxTemp":72,"maxVrTemp":100,"maxPower":40,"minHashrate":100,"vrTemp":true,"#), "{out}");
}

#[test]
fn the_json_of_a_running_test_has_every_cell() {
    let run = finished_run();
    let progress = Progress {
        voltage_mv: 1150,
        frequency_mhz: 490,
        phase: Phase::Measuring,
        waiting: false,
        elapsed_s: 12,
        duration_s: 30,
    };
    let out = json(Some(&run), Some(&progress));
    assert!(out.starts_with(
        r#"{"state":"running","running":true,"settings":{"coreVoltage":1150,"frequency":525},"voltages":[1100,1150,1200],"frequencies":[490,525,550],"settle":10,"measure":30,"limits":{"maxTemp":70.0,"maxVrTemp":90.0,"maxPower":40.0,"maxCurrent":22.5,"minInputVoltage":4.50,"minHashrate":70.0},"before":{"coreVoltage":1150,"frequency":525},"retest":null,"current":{"coreVoltage":1150,"frequency":490,"phase":"measuring","waiting":false,"elapsed":12,"duration":30},"remaining":368,"best":[0,0],"fields":["state","reason","hashrate","power","efficiency","tempAvg","tempMax","vrTempAvg","vrTempMax","coreVoltage","nonces","errors","seconds","fanMax"],"cells":[["done",null,812.3,14.56,17.92,55.2,57.9,null,null,1098,512,3,600,72],["failed","errors",901.0,null,null,null,null,null,null,null,40,21,12,null],["skipped",null,"#
    ), "{out}");
    assert_eq!(out.matches(r#"["pending""#).count(), 5);
    assert!(out.len() < json_capacity(9), "{}", out.len());
    // stopped, the settings coming back: still running
    let mut stopped = run;
    stopped.stop(End::Stopped);
    let restoring = Progress {
        phase: Phase::Restoring,
        voltage_mv: 1150,
        frequency_mhz: 525,
        elapsed_s: 2,
        duration_s: 0,
        waiting: false,
    };
    let out = json(Some(&stopped), Some(&restoring));
    assert!(out.contains(r#""state":"stopped","running":true"#), "{out}");
    assert!(out.contains(r#""phase":"restoring""#));
    assert!(out.contains(r#""remaining":0"#));
    // then finished: no current point
    let out = json(Some(&stopped), None);
    assert!(out.contains(r#""state":"stopped","running":false"#));
    assert!(out.contains(r#""current":null,"remaining":0"#));
    assert!(out.contains(r#"["interrupted",null,"#));
}

#[test]
fn the_json_of_a_full_grid_fits_its_capacity() {
    let mut run = Run::new(
        Config {
            voltages: (1000..1016).collect(),
            frequencies: (1100..1116).collect(),
            ..small_config()
        },
        1150,
        525.0,
        on_heap,
    );
    for v in 0..MAX_STEPS {
        for f in 0..MAX_STEPS {
            run.finish(
                v,
                f,
                Cell {
                    state: CellState::Failed,
                    reason: Reason::InputVoltage,
                    measured_s: 3600,
                    hashrate_ghs: 12345.6,
                    power_w: 123.45,
                    temp_avg_c: 65.4,
                    temp_max_c: 69.9,
                    vr_temp_avg_c: 85.1,
                    vr_temp_max_c: 99.9,
                    vcore_mv: 1234.5,
                    nonces: 4_000_000_000,
                    errors: 4_000_000_000,
                    fan_max_pct: 100.0,
                },
            );
        }
    }
    let out = json(Some(&run), None);
    assert!(
        out.len() <= json_capacity(MAX_STEPS * MAX_STEPS),
        "{}",
        out.len()
    );
}
