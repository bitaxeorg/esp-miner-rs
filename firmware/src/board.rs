//! Board variant, selected by exactly one board feature: a Bitaxe by its number (`bitaxe-401`) or
//! a family name for its latest revision (`bitaxe-supra`), a NerdAxe (`nerdaxe-5601`, 5000 plus
//! the number of the Bitaxe it is closest to), or a NerdQAxe, which has no number
//! (`nerdqaxe-plus`). The board feature enables the board's parts (`asic-*`, `vcore-*`, ...),
//! which the code below and the other modules select on.
//!
//! Pins are the same on every board (see `main`).

const BOARD_FEATURES: usize = cfg!(feature = "bitaxe-102") as usize
    + cfg!(feature = "bitaxe-201") as usize
    + cfg!(feature = "bitaxe-202") as usize
    + cfg!(feature = "bitaxe-204") as usize
    + cfg!(feature = "bitaxe-205") as usize
    + cfg!(feature = "bitaxe-207") as usize
    + cfg!(feature = "bitaxe-302") as usize
    + cfg!(feature = "bitaxe-303") as usize
    + cfg!(feature = "bitaxe-400") as usize
    + cfg!(feature = "bitaxe-401") as usize
    + cfg!(feature = "bitaxe-402") as usize
    + cfg!(feature = "bitaxe-403") as usize
    + cfg!(feature = "bitaxe-600") as usize
    + cfg!(feature = "bitaxe-601") as usize
    + cfg!(feature = "bitaxe-602") as usize
    + cfg!(feature = "bitaxe-603") as usize
    + cfg!(feature = "bitaxe-650") as usize
    + cfg!(feature = "bitaxe-701") as usize
    + cfg!(feature = "bitaxe-702") as usize
    + cfg!(feature = "bitaxe-801") as usize
    + cfg!(feature = "bitaxe-1201") as usize
    + cfg!(feature = "bitaxe-1300") as usize
    + cfg!(feature = "nerdaxe-5204") as usize
    + cfg!(feature = "nerdaxe-5601") as usize
    + cfg!(feature = "nerdaxe-6201") as usize
    + cfg!(feature = "nerdqaxe-plus") as usize
    + cfg!(feature = "nerdqaxe-plus-plus") as usize
    + cfg!(feature = "devkit") as usize;
const _: () = assert!(
    BOARD_FEATURES == 1,
    "You must activate exactly one board feature: a board number (bitaxe-102, bitaxe-201, \
     bitaxe-202, bitaxe-204, bitaxe-205, bitaxe-207, bitaxe-302, bitaxe-303, bitaxe-400, \
     bitaxe-401, bitaxe-402, bitaxe-403, bitaxe-600, bitaxe-601, bitaxe-602, bitaxe-603, \
     bitaxe-650, bitaxe-701, bitaxe-702, bitaxe-801, bitaxe-1201, bitaxe-1300) or a family \
     name (bitaxe-max, bitaxe-ultra, bitaxe-hex, bitaxe-supra, bitaxe-gamma, bitaxe-gamma-duo, \
     bitaxe-supra-hex, bitaxe-gamma-turbo, bitaxe-naja-duo, bitaxe-gamma-hex), a NerdAxe \
     (nerdaxe-5204, nerdaxe-5601, nerdaxe-6201, or nerdaxe, nerdaxe-gamma, nerdaxe-gaia), a \
     NerdQAxe (nerdqaxe-plus, nerdqaxe-plus-plus), or devkit (an ESP32-S3 module alone)"
);

/// ASIC driver.
#[cfg(feature = "asic-bm1397")]
pub type Asic = bm1397::BM1397;
#[cfg(feature = "asic-bm1366")]
pub type Asic = bm1366::BM1366;
#[cfg(feature = "asic-bm1368")]
pub type Asic = bm1368::BM1368;
#[cfg(feature = "asic-bm1370")]
pub type Asic = bm1370::BM1370;
#[cfg(feature = "asic-bm1372")]
pub type Asic = bm1372::BM1372;

/// Core voltage (V).
#[cfg(feature = "asic-bm1397")]
pub const VCORE: f32 = 1.4;
#[cfg(feature = "asic-bm1366")]
pub const VCORE: f32 = 1.2;
#[cfg(all(feature = "asic-bm1368", not(feature = "nerdqaxe-plus")))]
pub const VCORE: f32 = 1.166;
#[cfg(feature = "nerdqaxe-plus")]
pub const VCORE: f32 = 1.25;
#[cfg(all(feature = "asic-bm1370", not(feature = "bitaxe-1300")))]
pub const VCORE: f32 = 1.15;
#[cfg(feature = "bitaxe-1300")]
pub const VCORE: f32 = 1.2;
#[cfg(feature = "asic-bm1372")]
pub const VCORE: f32 = 1.0;

/// Voltage domains in series on the core supply, each holding the same number of chips.
#[cfg(any(feature = "bitaxe-1201", feature = "bitaxe-1300"))]
pub const VOLTAGE_DOMAINS: usize = 2;
#[cfg(any(
    feature = "bitaxe-302",
    feature = "bitaxe-303",
    feature = "bitaxe-701",
    feature = "bitaxe-702"
))]
pub const VOLTAGE_DOMAINS: usize = 3;
#[cfg(not(any(
    feature = "bitaxe-1201",
    feature = "bitaxe-1300",
    feature = "bitaxe-302",
    feature = "bitaxe-303",
    feature = "bitaxe-701",
    feature = "bitaxe-702"
)))]
pub const VOLTAGE_DOMAINS: usize = 1;

/// Hash frequency (MHz).
#[cfg(feature = "asic-bm1397")]
pub const HASH_FREQ_MHZ: u64 = 425;
#[cfg(feature = "asic-bm1366")]
pub const HASH_FREQ_MHZ: u64 = 485;
#[cfg(feature = "asic-bm1368")]
pub const HASH_FREQ_MHZ: u64 = 490;
#[cfg(all(
    feature = "asic-bm1370",
    not(any(
        feature = "bitaxe-650",
        feature = "bitaxe-1300",
        feature = "nerdqaxe-plus-plus"
    ))
))]
pub const HASH_FREQ_MHZ: u64 = 525;
#[cfg(feature = "nerdqaxe-plus-plus")]
pub const HASH_FREQ_MHZ: u64 = 600;
#[cfg(feature = "bitaxe-650")]
pub const HASH_FREQ_MHZ: u64 = 400;
#[cfg(feature = "bitaxe-1300")]
pub const HASH_FREQ_MHZ: u64 = 690;
#[cfg(feature = "asic-bm1372")]
pub const HASH_FREQ_MHZ: u64 = 327;

/// Whether the chip rolls the version itself. Without it (BM1397) the host must send midstates.
#[cfg(feature = "asic-bm1397")]
pub const HW_VERSION_ROLLING: bool = false;
#[cfg(not(feature = "asic-bm1397"))]
pub const HW_VERSION_ROLLING: bool = true;

/// Whether the chips count their hashes (`GotNonceCounter`, one count per 2^32 hashes). The BM1397
/// has no such counter.
pub const HASH_COUNTERS: bool = cfg!(not(feature = "asic-bm1397"));

/// The least core voltage (mV) the chips are brought up at, the regulator moving to the settings'
/// once they run: a BM1397 hashes with the cores its bring-up's core voltage woke (at 1450 mV all
/// of them, at 1400 mV about three quarters), and keeps them when the voltage is then lowered.
/// The four chips of a NerdQAxe start at the voltage their board is designed for.
#[cfg(feature = "asic-bm1397")]
pub const BRING_UP_MV: Option<u16> = Some(1450);
#[cfg(feature = "nerdqaxe-plus")]
pub const BRING_UP_MV: Option<u16> = Some(1250);
#[cfg(feature = "nerdqaxe-plus-plus")]
pub const BRING_UP_MV: Option<u16> = Some(1200);
#[cfg(not(any(
    feature = "asic-bm1397",
    feature = "nerdqaxe-plus",
    feature = "nerdqaxe-plus-plus"
)))]
pub const BRING_UP_MV: Option<u16> = None;

/// The core voltages (mV) and frequencies (MHz) an auto-tune may test beyond the settings'
/// options, `((least, most), (least, most))`: a BM1397 from 300 MHz and up to 1550 mV.
#[cfg(feature = "asic-bm1397")]
pub const AUTOTUNE_BOUNDS: Option<((u16, u16), (u16, u16))> = Some(((1100, 1550), (300, 600)));
#[cfg(not(feature = "asic-bm1397"))]
pub const AUTOTUNE_BOUNDS: Option<((u16, u16), (u16, u16))> = None;

/// Whether the chips ramp to a new frequency while they mine. A BM1397 whose frequency is raised
/// live loses cores: its chain is brought up again at the new frequency instead.
pub const LIVE_FREQUENCY: bool = cfg!(not(feature = "asic-bm1397"));

/// The ASIC temperature comes from the EMC2101 internal sensor plus an offset, or from the chip's
/// diode on the EMC2101 external channel.
#[cfg(feature = "fan-emc2101")]
pub const ASIC_TEMP_INTERNAL: bool = cfg!(feature = "asic-temp-internal");
#[cfg(feature = "asic-temp-internal")]
pub const ASIC_TEMP_OFFSET_C: f32 = 5.0;
#[cfg(all(feature = "fan-emc2101", not(feature = "asic-temp-internal")))]
pub const ASIC_TEMP_OFFSET_C: f32 = 0.0;

/// EMC2101 external diode settings for the chip's diode: ideality factor and beta compensation
/// register values. `None` keeps the device defaults.
#[cfg(any(
    feature = "bitaxe-600",
    feature = "bitaxe-601",
    feature = "bitaxe-602",
    feature = "bitaxe-603",
    feature = "bitaxe-650",
    feature = "nerdaxe-5601",
    feature = "nerdaxe-6201"
))]
pub const EMC2101_DIODE: Option<(u8, u8)> = Some((0x24, 0x00));
#[cfg(all(
    feature = "fan-emc2101",
    not(any(
        feature = "bitaxe-600",
        feature = "bitaxe-601",
        feature = "bitaxe-602",
        feature = "bitaxe-603",
        feature = "bitaxe-650",
        feature = "nerdaxe-5601",
        feature = "nerdaxe-6201"
    ))
))]
pub const EMC2101_DIODE: Option<(u8, u8)> = None;

/// I2C addresses of the EMC2302 and of the TMP1075 board sensors by the chips: two, or one on the
/// NerdQAxe, whose other sensor (0x49) is under the regulator, which measures its own temperature.
#[cfg(all(feature = "fan-emc2302", not(feature = "vcore-tps53647")))]
pub const EMC2302_ADDRESS: u8 = 0x2F;
#[cfg(feature = "vcore-tps53647")]
pub const EMC2302_ADDRESS: u8 = 0x2E;
#[cfg(all(feature = "fan-emc2302", not(feature = "vcore-tps53647")))]
pub const TMP1075_ADDRESSES: [u8; 2] = [0x4A, 0x4B];
#[cfg(feature = "vcore-tps53647")]
pub const TMP1075_ADDRESSES: [u8; 1] = [0x48];
/// Whether the EMC2302 PWM outputs are push-pull (they drive a level translator), instead of open
/// drain.
#[cfg(feature = "fan-emc2302")]
pub const EMC2302_PUSH_PULL: bool = cfg!(feature = "vcore-tps53647");
/// The ASIC temperature is the hotter TMP1075 board sensor plus this offset.
#[cfg(feature = "fan-emc2302")]
pub const TMP1075_OFFSET_C: f32 = 10.0;

/// Whether the EMC2103 PWM output is push-pull at 26 kHz, instead of open drain at the default
/// base frequency.
#[cfg(feature = "bitaxe-1300")]
pub const EMC2103_PUSH_PULL_26KHZ: bool = true;
#[cfg(all(feature = "fan-emc2103", not(feature = "bitaxe-1300")))]
pub const EMC2103_PUSH_PULL_26KHZ: bool = false;

/// EMC2103 settings for the chips' diodes, on both external channels: ideality factor register
/// value and beta compensation. `None` keeps the device defaults.
#[cfg(any(feature = "bitaxe-801", feature = "bitaxe-1300"))]
pub const EMC2103_DIODE: Option<(u8, emc2103::BetaCompensation)> = None;
#[cfg(feature = "bitaxe-1201")]
pub const EMC2103_DIODE: Option<(u8, emc2103::BetaCompensation)> =
    Some((0x17, emc2103::BetaCompensation::Auto));

/// Whether the ST7789 is mounted upside down.
#[cfg(any(
    feature = "bitaxe-1201",
    feature = "nerdaxe-5204",
    feature = "nerdaxe-5601"
))]
pub const ST7789_FLIP: bool = false;
#[cfg(any(
    feature = "bitaxe-1300",
    feature = "nerdaxe-6201",
    feature = "nerdqaxe-plus",
    feature = "nerdqaxe-plus-plus"
))]
pub const ST7789_FLIP: bool = true;

/// The display, as the settings name it.
#[cfg(feature = "display-st7789")]
pub const DISPLAY: &str = "ST7789 (320x170)";
#[cfg(not(feature = "display-st7789"))]
pub const DISPLAY: &str = "SSD1306 (128x32)";

/// TPS40305 feedback divider: RA (R14) and RB (R15).
#[cfg(feature = "vcore-dac")]
pub const VCORE_RA_OHM: f32 = 4990.0;
#[cfg(feature = "vcore-dac")]
pub const VCORE_RB_OHM: f32 = 3320.0;
/// DS4432 output 0 full-scale resistor (R16). Output 1 is not populated.
#[cfg(any(
    feature = "bitaxe-102",
    feature = "bitaxe-201",
    feature = "nerdaxe-5204"
))]
pub const DS4432_RFS0_OHM: u32 = 80_000;
#[cfg(any(
    feature = "bitaxe-202",
    feature = "bitaxe-204",
    feature = "bitaxe-205",
    feature = "bitaxe-400",
    feature = "bitaxe-401"
))]
pub const DS4432_RFS0_OHM: u32 = 80_600;

/// TPS546 settings for the 12 V input, single phase, for three voltage domains.
#[cfg(any(
    feature = "bitaxe-302",
    feature = "bitaxe-303",
    feature = "bitaxe-701",
    feature = "bitaxe-702"
))]
pub const TPS546: crate::vcore::Tps546Config = crate::vcore::Tps546Config {
    phase: 0x00,
    stack: crate::vcore::PhaseCount::Single,
    sync: 0x10,
    compensation: None,
    vin_on: 11.5,
    vin_off: 11.0,
    vin_uv_warn: Some(11.0),
    vin_ov_fault: 14.8,
    vout_scale_loop: 0.125,
    vout_min: 2.5,
    vout_max: 4.5,
    iout_oc_warn: 25.0,
    iout_oc_fault: 30.0,
};
/// TPS546 settings for the 5 V input, single phase.
#[cfg(all(
    feature = "vcore-tps546",
    not(any(
        feature = "bitaxe-302",
        feature = "bitaxe-303",
        feature = "bitaxe-701",
        feature = "bitaxe-702",
        feature = "bitaxe-801",
        feature = "bitaxe-1201",
        feature = "bitaxe-1300",
        feature = "nerdaxe-6201"
    ))
))]
pub const TPS546: crate::vcore::Tps546Config = crate::vcore::Tps546Config {
    phase: 0x00,
    stack: crate::vcore::PhaseCount::Single,
    sync: 0x10,
    compensation: None,
    vin_on: 4.8,
    vin_off: 4.5,
    vin_uv_warn: None,
    vin_ov_fault: 6.5,
    vout_scale_loop: 0.25,
    vout_min: 1.0,
    vout_max: 2.0,
    iout_oc_warn: 25.0,
    iout_oc_fault: 30.0,
};
/// TPS546 settings for the 12 V input, two phases with SYNC auto-detected.
#[cfg(feature = "bitaxe-801")]
pub const TPS546: crate::vcore::Tps546Config = crate::vcore::Tps546Config {
    phase: 0xFF,
    stack: crate::vcore::PhaseCount::TwoPhase,
    sync: 0xD0,
    compensation: Some([0x12, 0x34, 0x42, 0x21, 0x04]),
    vin_on: 11.0,
    vin_off: 10.5,
    vin_uv_warn: Some(11.0),
    vin_ov_fault: 14.8,
    vout_scale_loop: 0.25,
    vout_min: 1.0,
    vout_max: 3.0,
    iout_oc_warn: 50.0,
    iout_oc_fault: 55.0,
};

/// TPS546 settings for the 12 V input, two phases with SYNC auto-detected, for two voltage domains.
#[cfg(feature = "bitaxe-1201")]
pub const TPS546: crate::vcore::Tps546Config = crate::vcore::Tps546Config {
    phase: 0xFF,
    stack: crate::vcore::PhaseCount::TwoPhase,
    sync: 0xD0,
    compensation: Some([0x12, 0x34, 0x42, 0x25, 0x04]),
    vin_on: 11.0,
    vin_off: 10.5,
    vin_uv_warn: Some(11.0),
    vin_ov_fault: 14.0,
    vout_scale_loop: 0.125,
    vout_min: 1.8,
    vout_max: 3.0,
    iout_oc_warn: 61.0,
    iout_oc_fault: 68.0,
};

/// TPS546 settings for the 12 V input, four phases with SYNC auto-detected, for two voltage domains.
#[cfg(feature = "bitaxe-1300")]
pub const TPS546: crate::vcore::Tps546Config = crate::vcore::Tps546Config {
    phase: 0xFF,
    stack: crate::vcore::PhaseCount::FourPhase,
    sync: 0xD0,
    compensation: Some([0x02, 0x64, 0x82, 0x11, 0x06]),
    vin_on: 11.0,
    vin_off: 10.5,
    vin_uv_warn: Some(11.0),
    vin_ov_fault: 14.0,
    vout_scale_loop: 0.125,
    vout_min: 2.0,
    vout_max: 3.0,
    iout_oc_warn: 150.0,
    iout_oc_fault: 160.0,
};

/// TPS546 settings for the 12 V input, single phase, one chip at about 1 V: VOUT_SCALE_LOOP 0.5
/// puts its output inside the range of VOUT_COMMAND.
#[cfg(feature = "nerdaxe-6201")]
pub const TPS546: crate::vcore::Tps546Config = crate::vcore::Tps546Config {
    phase: 0x00,
    stack: crate::vcore::PhaseCount::Single,
    sync: 0x10,
    compensation: None,
    vin_on: 10.5,
    vin_off: 9.5,
    vin_uv_warn: Some(10.5),
    vin_ov_fault: 14.0,
    vout_scale_loop: 0.5,
    vout_min: 0.8,
    vout_max: 1.4,
    iout_oc_warn: 28.0,
    iout_oc_fault: 33.0,
};

/// TPS546 switching frequency (kHz).
#[cfg(feature = "nerdaxe-6201")]
pub const TPS546_SWITCH_FREQ_KHZ: f32 = 400.0;
#[cfg(all(feature = "vcore-tps546", not(feature = "nerdaxe-6201")))]
pub const TPS546_SWITCH_FREQ_KHZ: f32 = 650.0;

/// TPS53647 settings: two phases of 30 A for four BM1368.
#[cfg(feature = "nerdqaxe-plus")]
pub const TPS53647: crate::vcore::Tps53647Config = crate::vcore::Tps53647Config {
    phases: crate::vcore::PhaseCount::Two,
    imax: 60,
    iout_oc: 55.0,
    vout_min_mv: 1000,
    vout_max_mv: 1400,
};
/// TPS53647 settings: three phases of 30 A for four BM1370.
#[cfg(feature = "nerdqaxe-plus-plus")]
pub const TPS53647: crate::vcore::Tps53647Config = crate::vcore::Tps53647Config {
    phases: crate::vcore::PhaseCount::Three,
    imax: 90,
    iout_oc: 95.0,
    vout_min_mv: 1000,
    vout_max_mv: 1400,
};

/// Power of the rest of the board, added to the TPS546 output power (W).
#[cfg(any(
    feature = "bitaxe-207",
    feature = "bitaxe-402",
    feature = "bitaxe-403",
    feature = "bitaxe-600",
    feature = "bitaxe-601",
    feature = "bitaxe-602",
    feature = "bitaxe-603",
    feature = "bitaxe-650",
    feature = "nerdaxe-5601",
    feature = "nerdaxe-6201"
))]
pub const POWER_OFFSET_W: f32 = 5.0;
#[cfg(any(feature = "bitaxe-302", feature = "bitaxe-303"))]
pub const POWER_OFFSET_W: f32 = 12.0;
#[cfg(any(
    feature = "bitaxe-701",
    feature = "bitaxe-702",
    feature = "bitaxe-1300"
))]
pub const POWER_OFFSET_W: f32 = 25.0;
#[cfg(feature = "bitaxe-801")]
pub const POWER_OFFSET_W: f32 = 10.0;
#[cfg(any(feature = "bitaxe-1201", feature = "devkit"))]
pub const POWER_OFFSET_W: f32 = 0.0;

/// ASIC difficulty (ticket mask) until a chain is up, which takes its own from its expected
/// hashrate.
pub const ASIC_DIFFICULTY: u32 = 256;

/// Serial baudrate to the chips once they are initialized.
pub const ASIC_BAUDRATE: u32 = 1_000_000;

/// ASIC model name, cores per chip and hash domains per chip.
#[cfg(feature = "asic-bm1397")]
pub const ASIC_MODEL: &str = "BM1397";
#[cfg(feature = "asic-bm1366")]
pub const ASIC_MODEL: &str = "BM1366";
#[cfg(feature = "asic-bm1368")]
pub const ASIC_MODEL: &str = "BM1368";
#[cfg(all(feature = "asic-bm1370", not(feature = "bitaxe-1201")))]
pub const ASIC_MODEL: &str = "BM1370";
#[cfg(feature = "bitaxe-1201")]
pub const ASIC_MODEL: &str = "BM1372/BM1373";
#[cfg(feature = "nerdaxe-6201")]
pub const ASIC_MODEL: &str = "BM1373";

#[cfg(feature = "asic-bm1397")]
pub const SMALL_CORE_COUNT: u16 = 672;
#[cfg(feature = "asic-bm1366")]
pub const SMALL_CORE_COUNT: u16 = 894;
#[cfg(feature = "asic-bm1368")]
pub const SMALL_CORE_COUNT: u16 = 1276;
#[cfg(all(feature = "asic-bm1370", not(feature = "bitaxe-1201")))]
pub const SMALL_CORE_COUNT: u16 = 2040;
#[cfg(feature = "asic-bm1372")]
pub const SMALL_CORE_COUNT: u16 = 6725;

#[cfg(feature = "asic-bm1397")]
pub const HASH_DOMAINS: u8 = 1;
#[cfg(any(feature = "asic-bm1366", feature = "asic-bm1368"))]
pub const HASH_DOMAINS: u8 = 4;
#[cfg(all(feature = "asic-bm1370", not(feature = "bitaxe-1201")))]
pub const HASH_DOMAINS: u8 = 4;
#[cfg(feature = "asic-bm1372")]
pub const HASH_DOMAINS: u8 = 8;

/// Frequencies (MHz) and core voltages (mV) offered in the settings.
#[cfg(feature = "asic-bm1397")]
pub const FREQUENCY_OPTIONS: &[u16] = &[
    300, 325, 350, 375, 400, 425, 450, 475, 485, 500, 525, 550, 575, 600,
];
#[cfg(feature = "asic-bm1366")]
pub const FREQUENCY_OPTIONS: &[u16] = &[400, 425, 450, 475, 485, 500, 525, 550, 575];
#[cfg(feature = "asic-bm1368")]
pub const FREQUENCY_OPTIONS: &[u16] = &[400, 425, 450, 475, 485, 490, 500, 525, 550, 575];
#[cfg(all(
    feature = "asic-bm1370",
    not(any(feature = "bitaxe-650", feature = "bitaxe-1201"))
))]
pub const FREQUENCY_OPTIONS: &[u16] = &[400, 490, 525, 550, 600, 625, 690];
#[cfg(feature = "bitaxe-650")]
pub const FREQUENCY_OPTIONS: &[u16] = &[350, 375, 380, 400, 410];
#[cfg(feature = "asic-bm1372")]
pub const FREQUENCY_OPTIONS: &[u16] = &[327, 350, 375, 380, 400, 410];

#[cfg(feature = "asic-bm1397")]
pub const VOLTAGE_OPTIONS: &[u16] = &[1100, 1150, 1200, 1250, 1300, 1350, 1400, 1450, 1500];
#[cfg(feature = "asic-bm1366")]
pub const VOLTAGE_OPTIONS: &[u16] = &[1100, 1150, 1200, 1250, 1300];
#[cfg(feature = "asic-bm1368")]
pub const VOLTAGE_OPTIONS: &[u16] = &[1100, 1150, 1166, 1200, 1250, 1300];
#[cfg(any(feature = "asic-bm1370", feature = "asic-bm1372"))]
pub const VOLTAGE_OPTIONS: &[u16] = &[1000, 1060, 1100, 1150, 1200, 1250];

/// Chips on the board, the most power it draws (W), its nominal input voltage (V), and the
/// colour of its family in the swarm view.
#[cfg(any(
    feature = "bitaxe-102",
    feature = "bitaxe-201",
    feature = "bitaxe-202",
    feature = "bitaxe-204",
    feature = "bitaxe-205",
    feature = "bitaxe-207",
    feature = "bitaxe-400",
    feature = "bitaxe-401",
    feature = "bitaxe-402",
    feature = "bitaxe-403",
    feature = "bitaxe-600",
    feature = "bitaxe-601",
    feature = "bitaxe-602",
    feature = "bitaxe-603",
    feature = "nerdaxe-5204",
    feature = "nerdaxe-5601",
    feature = "nerdaxe-6201",
    feature = "devkit"
))]
pub const ASIC_COUNT: u8 = 1;
#[cfg(any(
    feature = "bitaxe-650",
    feature = "bitaxe-801",
    feature = "bitaxe-1201"
))]
pub const ASIC_COUNT: u8 = 2;
#[cfg(any(
    feature = "bitaxe-302",
    feature = "bitaxe-303",
    feature = "bitaxe-701",
    feature = "bitaxe-702",
    feature = "bitaxe-1300"
))]
pub const ASIC_COUNT: u8 = 6;
#[cfg(any(feature = "nerdqaxe-plus", feature = "nerdqaxe-plus-plus"))]
pub const ASIC_COUNT: u8 = 4;

#[cfg(any(
    feature = "bitaxe-102",
    feature = "bitaxe-201",
    feature = "bitaxe-202",
    feature = "bitaxe-204",
    feature = "bitaxe-205",
    feature = "bitaxe-207",
    feature = "nerdaxe-5204",
    feature = "nerdaxe-5601"
))]
pub const MAX_POWER_W: u16 = 25;
#[cfg(any(
    feature = "bitaxe-400",
    feature = "bitaxe-401",
    feature = "bitaxe-402",
    feature = "bitaxe-403",
    feature = "bitaxe-600",
    feature = "bitaxe-601",
    feature = "bitaxe-602",
    feature = "bitaxe-603",
    feature = "bitaxe-650",
    feature = "nerdaxe-6201",
    feature = "devkit"
))]
pub const MAX_POWER_W: u16 = 40;
#[cfg(any(feature = "bitaxe-801", feature = "bitaxe-1201"))]
pub const MAX_POWER_W: u16 = 60;
#[cfg(feature = "nerdqaxe-plus")]
pub const MAX_POWER_W: u16 = 70;
#[cfg(any(feature = "bitaxe-302", feature = "bitaxe-303"))]
pub const MAX_POWER_W: u16 = 90;
#[cfg(feature = "nerdqaxe-plus-plus")]
pub const MAX_POWER_W: u16 = 100;
#[cfg(any(feature = "bitaxe-701", feature = "bitaxe-702"))]
pub const MAX_POWER_W: u16 = 120;
#[cfg(feature = "bitaxe-1300")]
pub const MAX_POWER_W: u16 = 180;

#[cfg(any(
    feature = "bitaxe-302",
    feature = "bitaxe-303",
    feature = "bitaxe-701",
    feature = "bitaxe-702",
    feature = "bitaxe-801",
    feature = "bitaxe-1201",
    feature = "bitaxe-1300",
    feature = "nerdaxe-6201",
    feature = "nerdqaxe-plus",
    feature = "nerdqaxe-plus-plus"
))]
pub const NOMINAL_VOLTAGE_V: u8 = 12;
#[cfg(not(any(
    feature = "bitaxe-302",
    feature = "bitaxe-303",
    feature = "bitaxe-701",
    feature = "bitaxe-702",
    feature = "bitaxe-801",
    feature = "bitaxe-1201",
    feature = "bitaxe-1300",
    feature = "nerdaxe-6201",
    feature = "nerdqaxe-plus",
    feature = "nerdqaxe-plus-plus"
)))]
pub const NOMINAL_VOLTAGE_V: u8 = 5;

#[cfg(feature = "bitaxe-102")]
pub const SWARM_COLOR: &str = "red";
#[cfg(any(
    feature = "bitaxe-201",
    feature = "bitaxe-202",
    feature = "bitaxe-204",
    feature = "bitaxe-205",
    feature = "bitaxe-207"
))]
pub const SWARM_COLOR: &str = "purple";
#[cfg(any(feature = "bitaxe-302", feature = "bitaxe-303"))]
pub const SWARM_COLOR: &str = "orange";
#[cfg(any(
    feature = "bitaxe-400",
    feature = "bitaxe-401",
    feature = "bitaxe-402",
    feature = "bitaxe-403"
))]
pub const SWARM_COLOR: &str = "blue";
#[cfg(any(
    feature = "bitaxe-600",
    feature = "bitaxe-601",
    feature = "bitaxe-602",
    feature = "bitaxe-603",
    feature = "bitaxe-650"
))]
pub const SWARM_COLOR: &str = "green";
#[cfg(any(feature = "bitaxe-701", feature = "bitaxe-702"))]
pub const SWARM_COLOR: &str = "darkblue";
#[cfg(any(feature = "bitaxe-801", feature = "bitaxe-1300"))]
pub const SWARM_COLOR: &str = "cyan";
#[cfg(feature = "bitaxe-1201")]
pub const SWARM_COLOR: &str = "magenta";
#[cfg(any(
    feature = "nerdaxe-5204",
    feature = "nerdaxe-5601",
    feature = "nerdaxe-6201"
))]
pub const SWARM_COLOR: &str = "#e7cf00";
#[cfg(any(feature = "nerdqaxe-plus", feature = "nerdqaxe-plus-plus"))]
pub const SWARM_COLOR: &str = "#e700d8";
#[cfg(feature = "devkit")]
pub const SWARM_COLOR: &str = "gray";

/// The most power the self-test accepts while the chips mine (W): the board's target plus its
/// margin.
#[cfg(any(
    feature = "bitaxe-102",
    feature = "bitaxe-201",
    feature = "bitaxe-202",
    feature = "bitaxe-204",
    feature = "bitaxe-205",
    feature = "bitaxe-207",
    feature = "bitaxe-400",
    feature = "bitaxe-401",
    feature = "nerdaxe-5204"
))]
pub const POWER_TARGET_W: u16 = 12;
#[cfg(any(feature = "bitaxe-402", feature = "bitaxe-403"))]
pub const POWER_TARGET_W: u16 = 8;
#[cfg(any(
    feature = "bitaxe-600",
    feature = "bitaxe-601",
    feature = "nerdaxe-5601"
))]
pub const POWER_TARGET_W: u16 = 19;
#[cfg(any(feature = "bitaxe-602", feature = "bitaxe-603"))]
pub const POWER_TARGET_W: u16 = 22;
#[cfg(feature = "bitaxe-650")]
pub const POWER_TARGET_W: u16 = 35;
#[cfg(any(feature = "bitaxe-302", feature = "bitaxe-303"))]
pub const POWER_TARGET_W: u16 = 40;
#[cfg(any(feature = "bitaxe-701", feature = "bitaxe-702"))]
pub const POWER_TARGET_W: u16 = 90;
#[cfg(feature = "bitaxe-801")]
pub const POWER_TARGET_W: u16 = 36;
#[cfg(feature = "bitaxe-1201")]
pub const POWER_TARGET_W: u16 = 50;
#[cfg(feature = "nerdaxe-6201")]
pub const POWER_TARGET_W: u16 = 25;
#[cfg(feature = "nerdqaxe-plus")]
pub const POWER_TARGET_W: u16 = 55;
#[cfg(feature = "nerdqaxe-plus-plus")]
pub const POWER_TARGET_W: u16 = 76;
#[cfg(feature = "bitaxe-1300")]
pub const POWER_TARGET_W: u16 = 140;
#[cfg(feature = "devkit")]
pub const POWER_TARGET_W: u16 = 0;
#[cfg(any(
    feature = "bitaxe-801",
    feature = "bitaxe-1201",
    feature = "nerdaxe-6201",
    feature = "nerdqaxe-plus",
    feature = "nerdqaxe-plus-plus"
))]
pub const POWER_MARGIN_W: u16 = 10;
#[cfg(feature = "bitaxe-1300")]
pub const POWER_MARGIN_W: u16 = 21;
#[cfg(not(any(
    feature = "bitaxe-801",
    feature = "bitaxe-1201",
    feature = "bitaxe-1300",
    feature = "nerdaxe-6201",
    feature = "nerdqaxe-plus",
    feature = "nerdqaxe-plus-plus"
)))]
pub const POWER_MARGIN_W: u16 = 3;

/// The least fan speed the self-test accepts (RPM), when the board sets one (else the
/// settings').
#[cfg(any(
    feature = "bitaxe-801",
    feature = "bitaxe-1201",
    feature = "bitaxe-1300"
))]
pub const SELF_TEST_FAN_RPM: Option<u16> = Some(500);
#[cfg(not(any(
    feature = "bitaxe-801",
    feature = "bitaxe-1201",
    feature = "bitaxe-1300"
)))]
pub const SELF_TEST_FAN_RPM: Option<u16> = None;

/// The share of the theoretical hashrate the self-test expects.
#[cfg(feature = "asic-bm1368")]
pub const HASHRATE_TEST_TARGET: f32 = 0.80;
#[cfg(not(feature = "asic-bm1368"))]
pub const HASHRATE_TEST_TARGET: f32 = 0.85;

/// Phases of the core regulator.
#[cfg(feature = "vcore-tps546")]
pub const VCORE_PHASES: u8 = match TPS546.stack {
    crate::vcore::PhaseCount::Single => 1,
    crate::vcore::PhaseCount::TwoPhase => 2,
    crate::vcore::PhaseCount::ThreePhase => 3,
    crate::vcore::PhaseCount::FourPhase => 4,
};
#[cfg(feature = "vcore-tps53647")]
pub const VCORE_PHASES: u8 = match TPS53647.phases {
    crate::vcore::PhaseCount::One => 1,
    crate::vcore::PhaseCount::Two => 2,
    crate::vcore::PhaseCount::Three => 3,
    crate::vcore::PhaseCount::Four => 4,
    crate::vcore::PhaseCount::Five => 5,
    crate::vcore::PhaseCount::Six => 6,
};
#[cfg(feature = "vcore-dac")]
pub const VCORE_PHASES: u8 = 1;

// The board's values the NVS may replace (`settings::BoardValues`), as a board maker sets them.

/// The temperature offset (°C) of the board's sensor: the NVS's, else `board`'s.
pub fn temp_offset_c(board: f32) -> f32 {
    crate::settings::with(|s| s.board.temp_offset).map_or(board, |v| v as f32)
}

/// The self-test's power target (W).
pub fn power_target_w() -> u16 {
    crate::settings::with(|s| s.board.power_target).unwrap_or(POWER_TARGET_W)
}

/// The nominal input voltage (V).
pub fn nominal_voltage_v() -> u16 {
    crate::settings::with(|s| s.board.nominal_voltage).unwrap_or(NOMINAL_VOLTAGE_V.into())
}

/// Whether the ASIC temperature is the EMC2101's internal sensor.
#[cfg(feature = "fan-emc2101")]
pub fn asic_temp_internal() -> bool {
    crate::settings::with(|s| s.board.emc_internal_temp).unwrap_or(ASIC_TEMP_INTERNAL)
}

/// The EMC2101's ideality factor and beta compensation, each when set.
#[cfg(feature = "fan-emc2101")]
pub fn emc2101_diode() -> (Option<u8>, Option<u8>) {
    let (ideality, beta) = crate::settings::with(|s| (s.board.emc_ideality, s.board.emc_beta));
    (
        ideality.map(|v| v as u8).or(EMC2101_DIODE.map(|d| d.0)),
        beta.map(|v| v as u8).or(EMC2101_DIODE.map(|d| d.1)),
    )
}

/// The EMC2103's ideality factor and beta compensation, each when set.
#[cfg(feature = "fan-emc2103")]
pub fn emc2103_diode() -> (Option<u8>, Option<emc2103::BetaCompensation>) {
    use emc2103::BetaCompensation as Beta;
    let (ideality, beta) = crate::settings::with(|s| (s.board.emc_ideality, s.board.emc_beta));
    let beta = beta.and_then(|raw| match raw {
        0 => Some(Beta::Min0_08),
        1 => Some(Beta::Min0_111),
        2 => Some(Beta::Min0_176),
        3 => Some(Beta::Min0_29),
        4 => Some(Beta::Min0_48),
        5 => Some(Beta::Min0_9),
        6 => Some(Beta::Min2_33),
        7 => Some(Beta::Disabled),
        0x10 => Some(Beta::Auto),
        _ => None,
    });
    (
        ideality.map(|v| v as u8).or(EMC2103_DIODE.map(|d| d.0)),
        beta.or(EMC2103_DIODE.map(|d| d.1)),
    )
}

/// The TPS546 settings and switching frequency (kHz).
#[cfg(feature = "vcore-tps546")]
pub fn tps546() -> (crate::vcore::Tps546Config, f32) {
    let mut config = TPS546;
    let mut frequency = TPS546_SWITCH_FREQ_KHZ;
    crate::settings::with(|s| {
        let t = &s.board.tps546;
        if let Some(v) = t.phase {
            config.phase = v as u8;
        }
        if let Some(v) = t.stack {
            config.stack = tps546::StackConfig::from_raw(v).phase_count;
        }
        if let Some(v) = t.sync {
            config.sync = v as u8;
        }
        let set = |field: &mut f32, value: Option<f32>| {
            if let Some(v) = value {
                *field = v;
            }
        };
        set(&mut config.vin_on, t.vin_on);
        set(&mut config.vin_off, t.vin_off);
        if t.vin_uv_warn.is_some() {
            config.vin_uv_warn = t.vin_uv_warn;
        }
        set(&mut config.vin_ov_fault, t.vin_ov_fault);
        set(&mut config.vout_scale_loop, t.vout_scale_loop);
        set(&mut config.vout_min, t.vout_min);
        set(&mut config.vout_max, t.vout_max);
        set(&mut config.iout_oc_warn, t.iout_oc_warn);
        set(&mut config.iout_oc_fault, t.iout_oc_fault);
        if let Some(v) = t.frequency {
            frequency = f32::from(v);
        }
    });
    (config, frequency)
}

/// The ASIC power enable's defaults when the NVS has no `asic_enable` or `plug_sense`: the 204
/// feeds its 5 V rail from the USB port too, so it powers the chips only with the DC jack sensed.
const ASIC_ENABLE: bool = !cfg!(feature = "bitaxe-204");
const PLUG_SENSE: bool = cfg!(feature = "bitaxe-204");

/// Whether the ASIC power enable may turn on: the NVS's `asic_enable`, or the DC jack sensed when
/// its `plug_sense` asks for it; on by default except on the 204 (see `ASIC_ENABLE`).
pub fn asic_power_allowed(jack_plugged: impl FnOnce() -> bool) -> bool {
    let (enable, sense) = crate::settings::with(|s| (s.board.asic_enable, s.board.plug_sense));
    enable.unwrap_or(ASIC_ENABLE) || (sense.unwrap_or(PLUG_SENSE) && jack_plugged())
}
