//! Persistent settings, in the NVS partition, namespace `main`, with the keys and value types of
//! the stock firmware, so that both read each other's settings.

use alloc::{format, string::String};
use core::cell::RefCell;

use defmt::{error, info, warn};
use embassy_sync::blocking_mutex::{raw::CriticalSectionRawMutex, Mutex};
use esp_nvs::{Get, Key, Nvs};
use miner_core::scoreboard::SCOREBOARD_SIZE;

use crate::{board, flash, pool};

pub const MAX_POOLS: usize = 8;
const NAMESPACE: Key = Key::from_str("main");

/// The settings. Strings hold what the web API accepts; `pools` holds each pool as the JSON
/// object the web API exchanges, empty for an unused slot.
#[derive(Clone, PartialEq)]
pub struct Settings {
    pub ssid: String,
    pub wifi_pass: String,
    pub hostname: String,
    pub use_ntp: bool,
    pub pools: [String; MAX_POOLS],
    pub primary_pool_index: u16,
    pub secondary_pool_index: u16,
    pub use_fallback_stratum: bool,
    /// ASIC frequency (MHz) and core voltage (mV).
    pub frequency: f32,
    pub core_voltage: u16,
    pub overclock_enabled: bool,
    pub display: String,
    /// Rotation in degrees: 0, 90, 180 or 270.
    pub rotation: u16,
    pub invert_screen: bool,
    pub display_offset: u16,
    /// Whether `displayOffset` was ever set: an SH1107 takes 0x60 otherwise.
    pub display_offset_set: bool,
    /// Minutes without a button press before the display turns off; 0 after 5 s, -1 never.
    pub display_timeout: i32,
    pub auto_fan_speed: bool,
    /// Fan duty cycle (%) when not automatic, and the lowest the automatic control goes to.
    pub manual_fan_speed: u16,
    pub min_fan_speed: u16,
    /// Chip temperature the automatic fan control holds (°C).
    pub temp_target: u16,
    /// Set when the core power was cut on overheat: the chips stay off until it is cleared.
    pub overheat_mode: bool,
    /// The version of the last debug report the device published, 0 for none: each version is
    /// published once (`debug`). Not in the API.
    pub debug_report: u16,
    /// Seconds between statistics samples, 0 for none.
    pub stats_frequency: u16,
    /// Best share difficulty ever.
    pub best_diff: u64,
    /// Uptime and hashes across restarts, saved once an hour (the hashes as two 64-bit halves).
    pub total_uptime: u64,
    pub cum_hashes_hi: u64,
    pub cum_hashes_lo: u64,
    pub theme_scheme: String,
    pub theme_color: String,
    /// The firmware the device last started: the SHA-256 of its image, in hex.
    pub last_firmware: String,
    /// The board's values a board maker may set in the NVS; read only.
    pub board: BoardValues,
    /// The scoreboard entries, in their stored form, empty when unused.
    pub scoreboard: [String; SCOREBOARD_SIZE],
    /// Set on a factory image: the self-test runs at boot until it passes.
    pub self_test: bool,
    /// The web interface comes from the `www` partition's files instead of the firmware.
    pub use_custom_www: bool,
    /// Updates and boot partition changes need a short press of the BOOT button in the
    /// [`crate::ota::UNLOCK_S`] seconds before.
    pub ota_button_required: bool,
    /// The self-test's chip temperatures (°C): held by the fan, reached before measuring, and
    /// the most it accepts; and the least fan speed it accepts (RPM).
    pub self_test_temp: u16,
    pub self_test_warmup: u16,
    pub self_test_max_temp: u16,
    pub self_test_fan_rpm: u16,
}

impl Settings {
    fn defaults() -> Self {
        let mut pools: [String; MAX_POOLS] = Default::default();
        let entry = |url: &str, port: u16, user: &str| {
            format!(
                concat!(
                    r#"{{"stratumProtocol":"SV1","stratumURL":"{}","stratumPort":{},"#,
                    r#""stratumUser":"{}","stratumPassword":"{}","stratumSuggestedDifficulty":{},"#,
                    r#""stratumExtranonceSubscribe":false,"stratumTLS":0,"stratumCert":"x","#,
                    r#""stratumDecodeCoinbase":true,"stratumShareWarning":true,"#,
                    r#""stratumV2ChannelType":"extended","stratumV2AuthorityPubkey":"","#,
                    r#""stratumV2RequireAuth":false}}"#
                ),
                url,
                port,
                user,
                pool::DEFAULT_PASSWORD,
                pool::DEFAULT_DIFFICULTY,
            )
        };
        pools[0] = entry(pool::DEFAULT_URL, pool::DEFAULT_PORT, pool::DEFAULT_USER);
        pools[1] = entry(
            pool::DEFAULT_FALLBACK_URL,
            pool::DEFAULT_FALLBACK_PORT,
            pool::DEFAULT_FALLBACK_USER,
        );
        Self {
            ssid: option_env!("WIFI_SSID").unwrap_or("").into(),
            wifi_pass: option_env!("WIFI_PASSWORD").unwrap_or("").into(),
            hostname: env!("BOARD_PREFIX").into(),
            use_ntp: false,
            pools,
            primary_pool_index: 0,
            secondary_pool_index: 1,
            use_fallback_stratum: false,
            frequency: board::HASH_FREQ_MHZ as f32,
            core_voltage: (board::VCORE * 1000.0 + 0.5) as u16,
            overclock_enabled: false,
            display: board::DISPLAY.into(),
            rotation: 0,
            invert_screen: false,
            display_offset: 0,
            display_offset_set: false,
            display_timeout: -1,
            auto_fan_speed: true,
            manual_fan_speed: 100,
            min_fan_speed: 25,
            temp_target: 60,
            overheat_mode: false,
            debug_report: 0,
            stats_frequency: 0,
            best_diff: 0,
            total_uptime: 0,
            cum_hashes_hi: 0,
            cum_hashes_lo: 0,
            theme_scheme: "dark".into(),
            theme_color: "#F80421".into(),
            last_firmware: String::new(),
            board: BoardValues::default(),
            scoreboard: Default::default(),
            self_test: false,
            use_custom_www: false,
            ota_button_required: true,
            self_test_temp: 65,
            self_test_warmup: 55,
            self_test_max_temp: 70,
            self_test_fan_rpm: 1000,
        }
    }
}

static SETTINGS: Mutex<CriticalSectionRawMutex, RefCell<Option<Settings>>> =
    Mutex::new(RefCell::new(None));

/// The settings, read with `f`. Panics before [`load`].
pub fn with<R>(f: impl FnOnce(&Settings) -> R) -> R {
    SETTINGS.lock(|s| f(s.borrow().as_ref().expect("settings not loaded")))
}

/// A copy of the settings.
pub fn get() -> Settings {
    with(Settings::clone)
}

/// Changes the settings with `f` and saves what changed. The new settings are in use even if
/// saving fails, which is reported.
pub async fn update(f: impl FnOnce(&mut Settings)) -> Result<(), ()> {
    let (old, new) = SETTINGS.lock(|s| {
        let mut s = s.borrow_mut();
        let current = s.as_mut().expect("settings not loaded");
        let old = current.clone();
        f(current);
        (old, current.clone())
    });
    if old == new {
        return Ok(());
    }
    save(&old, &new).await
}

/// Value types of the settings, as they are stored.
enum Value<'a> {
    Str(&'a str),
    U16(u16),
    I32(i32),
    U64(u64),
    /// Stored as a `u16`, 0 or 1.
    Bool(bool),
    /// Stored as a string, `%f`.
    Float(f32),
}

/// Calls `f` with the NVS key and value of each setting.
fn for_each(s: &Settings, mut f: impl FnMut(&str, Value)) {
    f("wifissid", Value::Str(&s.ssid));
    f("wifipass", Value::Str(&s.wifi_pass));
    f("hostname", Value::Str(&s.hostname));
    f("usentp", Value::Bool(s.use_ntp));
    for (i, p) in s.pools.iter().enumerate() {
        f(&pool_key(i), Value::Str(p));
    }
    f("prim_idx", Value::U16(s.primary_pool_index));
    f("sec_idx", Value::U16(s.secondary_pool_index));
    f("usefbstartum", Value::Bool(s.use_fallback_stratum));
    f("asicfrequency_f", Value::Float(s.frequency));
    f("asicvoltage", Value::U16(s.core_voltage));
    f("oc_enabled", Value::Bool(s.overclock_enabled));
    f("display", Value::Str(&s.display));
    f("rotation", Value::U16(s.rotation));
    f("invertscreen", Value::Bool(s.invert_screen));
    f("displayOffset", Value::U16(s.display_offset));
    f("displayTimeout", Value::I32(s.display_timeout));
    f("autofanspeed", Value::Bool(s.auto_fan_speed));
    f("manualfanspeed", Value::U16(s.manual_fan_speed));
    f("minfanspeed", Value::U16(s.min_fan_speed));
    f("temptarget", Value::U16(s.temp_target));
    f("overheat_mode", Value::Bool(s.overheat_mode));
    f("debug_report", Value::U16(s.debug_report));
    f("statsFrequency", Value::U16(s.stats_frequency));
    f("bestdiff", Value::U64(s.best_diff));
    f("total_uptime", Value::U64(s.total_uptime));
    f("cum_hashes_hi", Value::U64(s.cum_hashes_hi));
    f("cum_hashes_lo", Value::U64(s.cum_hashes_lo));
    f("themescheme", Value::Str(&s.theme_scheme));
    f("themecolor", Value::Str(&s.theme_color));
    f("last_fw_fp", Value::Str(&s.last_firmware));
    for (i, e) in s.scoreboard.iter().enumerate() {
        f(&indexed_key("scoreboard", i, 2), Value::Str(e));
    }
    f("selftest", Value::Bool(s.self_test));
    f("use_custom_www", Value::Bool(s.use_custom_www));
    f("otabtnreq", Value::Bool(s.ota_button_required));
    f("selftest_temp", Value::U16(s.self_test_temp));
    f("selftest_warm", Value::U16(s.self_test_warmup));
    f("selftest_max", Value::U16(s.self_test_max_temp));
    f("selftest_fan", Value::U16(s.self_test_fan_rpm));
}

/// Key of pool slot `i`: `pool_1` to `pool_8`.
fn pool_key(i: usize) -> heapless::String<16> {
    indexed_key("pool", i, 1)
}

/// Key of entry `i` of an array setting: `name_` then `i + 1` on `width` digits.
fn indexed_key(name: &str, i: usize, width: usize) -> heapless::String<16> {
    let mut key = heapless::String::new();
    let _ = core::fmt::write(&mut key, format_args!("{name}_{:0width$}", i + 1));
    key
}

/// Reads the settings, keeping the default of each one missing or unreadable. A board whose
/// settings this firmware has never written (no pool slot) takes NerdOS's (see [`take_nerdos`]), or
/// else the pools of the individual keys of NerdOS's C++ predecessor and of ESP-Miner before its
/// pool slots (see [`take_legacy`]), and saves them as its own.
pub async fn load() {
    let mut s = Settings::defaults();
    // the settings as read, before NerdOS's were taken; on the heap, as what this future holds
    // across its awaits stays in main's, whose room the main stack loses
    let mut before_nerdos: Option<alloc::boxed::Box<Settings>> = None;
    if let Some(region) = flash::nvs_partition() {
        let mut guard = flash::lock().await;
        let storage = guard.as_mut().expect("flash not initialized");
        match Nvs::new(
            region.offset as usize,
            region.size as usize,
            flash::NvsFlash(storage),
        ) {
            Ok(mut nvs) => {
                let mut found = 0;
                let mut pool_found = false;
                let mut frequency_found = false;
                let defaults = s.clone();
                // read into a copy, then write each value found into `s`
                let mut read = |key: &str, value: Value| {
                    let k = Key::from_str(key);
                    let ok = match value {
                        Value::Str(_) => Get::<String>::get(&mut nvs, &NAMESPACE, &k)
                            .map(|v| set_str(&mut s, key, v))
                            .is_ok(),
                        Value::U16(_) | Value::Bool(_) => Get::<u16>::get(&mut nvs, &NAMESPACE, &k)
                            .map(|v| set_u16(&mut s, key, v))
                            .is_ok(),
                        Value::I32(_) => Get::<i32>::get(&mut nvs, &NAMESPACE, &k)
                            .map(|v| set_i32(&mut s, key, v))
                            .is_ok(),
                        Value::U64(_) => Get::<u64>::get(&mut nvs, &NAMESPACE, &k)
                            .map(|v| set_u64(&mut s, key, v))
                            .is_ok(),
                        Value::Float(_) => Get::<String>::get(&mut nvs, &NAMESPACE, &k)
                            .ok()
                            .and_then(|v| v.trim().parse::<f32>().ok())
                            .map(|v| set_f32(&mut s, key, v))
                            .is_some(),
                    };
                    found += ok as usize;
                    pool_found |= ok && key.starts_with("pool_");
                    frequency_found |= ok && key == "asicfrequency_f";
                };
                for_each(&defaults, &mut read);
                s.board = BoardValues::read(&mut nvs);
                info!("settings: {} values read", found);
                if !pool_found {
                    let blob = Get::<alloc::vec::Vec<u8>>::get(
                        &mut nvs,
                        &NAMESPACE,
                        &Key::from_str(miner_core::nerdos::NVS_KEY),
                    );
                    let nerdos = blob.ok().and_then(|b| {
                        core::str::from_utf8(&b)
                            .ok()
                            .and_then(miner_core::nerdos::read)
                    });
                    if let Some(nerdos) = nerdos {
                        info!(
                            "settings: NerdOS's taken ({})",
                            miner_core::nerdos::summary(&nerdos).as_str()
                        );
                        before_nerdos = Some(alloc::boxed::Box::new(s.clone()));
                        take_nerdos(&mut s, &nerdos);
                    } else if let Some(legacy) = legacy_document(&mut nvs)
                        .as_deref()
                        .and_then(miner_core::nerdos::read)
                        .filter(|l| !l.pools[0].is_empty())
                    {
                        info!(
                            "settings: the individual pool keys taken ({} pool(s), {} MHz)",
                            legacy.pools.iter().filter(|p| !p.is_empty()).count(),
                            legacy.frequency_mhz.unwrap_or(0)
                        );
                        before_nerdos = Some(alloc::boxed::Box::new(s.clone()));
                        take_legacy(&mut s, &legacy, !frequency_found);
                    }
                }
            }
            Err(e) => error!("NVS unreadable, default settings: {}", e),
        }
    } else {
        warn!("no NVS partition, default settings");
    }
    let taken = before_nerdos.map(|before| (before, alloc::boxed::Box::new(s.clone())));
    SETTINGS.lock(|cell| *cell.borrow_mut() = Some(s));
    if let Some((before, after)) = taken {
        if alloc::boxed::Box::pin(save(&before, &after)).await.is_err() {
            warn!("settings: the former firmware's taken but not saved");
        }
    }
}

/// The document of the individual pool keys of the NVS (see [`miner_core::nerdos::document`]),
/// `None` without a pool's address among them.
fn legacy_document<F: esp_nvs::platform::Platform>(nvs: &mut Nvs<F>) -> Option<String> {
    use miner_core::nerdos::{LEGACY_STR_KEYS, LEGACY_U16_KEYS, LEGACY_U64_KEYS};
    let mut strings = alloc::vec::Vec::new();
    for key in LEGACY_STR_KEYS {
        if let Ok(value) = Get::<String>::get(nvs, &NAMESPACE, &Key::from_str(key)) {
            strings.push((key, value));
        }
    }
    if !strings
        .iter()
        .any(|(k, v)| *k == "stratumurl" && !v.trim().is_empty())
    {
        return None;
    }
    let mut numbers = alloc::vec::Vec::new();
    for key in LEGACY_U16_KEYS {
        if let Ok(value) = Get::<u16>::get(nvs, &NAMESPACE, &Key::from_str(key)) {
            numbers.push((key, u64::from(value)));
        }
    }
    for key in LEGACY_U64_KEYS {
        let k = Key::from_str(key);
        let value = Get::<u64>::get(nvs, &NAMESPACE, &k)
            .ok()
            .or_else(|| Get::<u16>::get(nvs, &NAMESPACE, &k).ok().map(u64::from));
        if let Some(value) = value {
            numbers.push((key, value));
        }
    }
    Some(miner_core::nerdos::document(
        strings.iter().map(|(k, v)| (*k, v.as_str())),
        numbers,
    ))
}

/// Takes the pools of the individual keys as the primary and fallback ones, and their frequency
/// when the settings have none of their own (`frequency`). The rest of these firmwares' settings
/// have the keys this firmware reads.
fn take_legacy(s: &mut Settings, n: &miner_core::nerdos::Settings, frequency: bool) {
    for (slot, pool) in s.pools.iter_mut().zip(&n.pools) {
        if !pool.is_empty() {
            *slot = pool.clone();
        }
    }
    s.primary_pool_index = 0;
    s.secondary_pool_index = 1;
    if let Some(mhz) = n.frequency_mhz.filter(|_| frequency) {
        s.frequency = f32::from(mhz);
    }
}

/// Takes NerdOS's settings: the network, its pools as the primary and fallback ones, the chip's
/// frequency and core voltage, the fan and the best difficulty. Its self-test flag (a factory
/// value NerdOS never updates) is not taken: the self-test does not run.
fn take_nerdos(s: &mut Settings, n: &miner_core::nerdos::Settings) {
    if let Some(ssid) = n.ssid.as_ref().filter(|ssid| !ssid.is_empty()) {
        s.ssid = ssid.clone();
        s.wifi_pass = n.wifi_pass.clone().unwrap_or_default();
    }
    if let Some(hostname) = &n.hostname {
        s.hostname = hostname.clone();
    }
    for (slot, pool) in s.pools.iter_mut().zip(&n.pools) {
        if !pool.is_empty() {
            *slot = pool.clone();
        }
    }
    s.primary_pool_index = 0;
    s.secondary_pool_index = 1;
    if let Some(mhz) = n.frequency_mhz {
        s.frequency = f32::from(mhz);
    }
    if let Some(mv) = n.core_voltage_mv {
        s.core_voltage = mv;
    }
    if let Some(auto) = n.auto_fan {
        s.auto_fan_speed = auto;
    }
    if let Some(target) = n.temp_target_c {
        s.temp_target = target;
    }
    if let Some(percent) = n.manual_fan_percent {
        s.manual_fan_speed = percent;
    }
    if let Some(best) = n.best_diff {
        s.best_diff = best;
    }
    s.self_test = false;
}

/// Values of the board's description that the NVS may hold in place of the board's own (a board
/// maker's settings; never written here). `None` when not set.
#[derive(Clone, Default, PartialEq)]
pub struct BoardValues {
    /// Added to the ASIC temperature (°C).
    pub temp_offset: Option<i32>,
    /// The self-test's power target (W).
    pub power_target: Option<u16>,
    /// The input voltage (V).
    pub nominal_voltage: Option<u16>,
    /// The EMC2101's internal sensor as the ASIC temperature.
    pub emc_internal_temp: Option<bool>,
    /// The fan controller's ideality factor and beta compensation for the chips' diodes.
    pub emc_ideality: Option<u16>,
    pub emc_beta: Option<u16>,
    /// The ASIC power enable on, and the DC jack's sense that turns it on.
    pub asic_enable: Option<bool>,
    pub plug_sense: Option<bool>,
    pub tps546: Tps546Values,
}

/// TPS546 values the NVS may set.
#[derive(Clone, Default, PartialEq)]
pub struct Tps546Values {
    pub phase: Option<u16>,
    pub vin_on: Option<f32>,
    pub vin_off: Option<f32>,
    pub vin_uv_warn: Option<f32>,
    pub vin_ov_fault: Option<f32>,
    pub vout_scale_loop: Option<f32>,
    pub vout_min: Option<f32>,
    pub vout_max: Option<f32>,
    pub vout_command: Option<f32>,
    pub iout_oc_warn: Option<f32>,
    pub iout_oc_fault: Option<f32>,
    pub stack: Option<u16>,
    pub sync: Option<u16>,
    /// Switching frequency (kHz).
    pub frequency: Option<u16>,
}

impl BoardValues {
    fn read<F: esp_nvs::platform::Platform>(nvs: &mut Nvs<F>) -> Self {
        let temp_offset = Get::<i32>::get(nvs, &NAMESPACE, &Key::from_str("temp_offset")).ok();
        let mut u16_of = |key: &str| Get::<u16>::get(nvs, &NAMESPACE, &Key::from_str(key)).ok();
        let mut values = Self {
            temp_offset,
            power_target: u16_of("power_cons_tgt"),
            nominal_voltage: u16_of("nominal_voltage"),
            emc_internal_temp: u16_of("emc_int_temp").map(|v| v != 0),
            emc_ideality: u16_of("emc_ideality_f"),
            emc_beta: u16_of("emc_beta_comp"),
            asic_enable: u16_of("asic_enable").map(|v| v != 0),
            plug_sense: u16_of("plug_sense").map(|v| v != 0),
            tps546: Tps546Values::default(),
        };
        let t = &mut values.tps546;
        t.phase = u16_of("tps546_phase");
        t.stack = u16_of("tps546_stack");
        t.sync = u16_of("tps546_sync");
        t.frequency = u16_of("tps546_freq");
        let mut float = |key: &str| {
            Get::<String>::get(nvs, &NAMESPACE, &Key::from_str(key))
                .ok()
                .and_then(|v| v.trim().parse::<f32>().ok())
        };
        t.vin_on = float("tps546_vin_on");
        t.vin_off = float("tps546_vin_off");
        t.vin_uv_warn = float("tps546_vin_uvw");
        t.vin_ov_fault = float("tps546_vin_ovf");
        t.vout_scale_loop = float("tps546_scale");
        t.vout_min = float("tps546_vout_min");
        t.vout_max = float("tps546_vout_max");
        t.vout_command = float("tps546_vout_cmd");
        t.iout_oc_warn = float("tps546_oc_warn");
        t.iout_oc_fault = float("tps546_oc_fault");
        values
    }
}

/// Writes the settings of `new` that differ from `old`.
async fn save(old: &Settings, new: &Settings) -> Result<(), ()> {
    let Some(region) = flash::nvs_partition() else {
        return Err(());
    };
    let mut old_values = heapless::Vec::<(heapless::String<16>, u64), 64>::new();
    for_each(old, |key, value| {
        let mut k = heapless::String::new();
        let _ = k.push_str(key);
        let _ = old_values.push((k, fingerprint(&value)));
    });
    let mut guard = flash::lock().await;
    let storage = guard.as_mut().expect("flash not initialized");
    let mut nvs = Nvs::new(
        region.offset as usize,
        region.size as usize,
        flash::NvsFlash(storage),
    )
    .map_err(|e| error!("NVS unreadable: {}", e))?;
    let mut result = Ok(());
    for_each(new, |key, value| {
        let unchanged = old_values
            .iter()
            .any(|(k, f)| k.as_str() == key && *f == fingerprint(&value));
        if unchanged {
            return;
        }
        let k = Key::from_str(key);
        let written = match value {
            Value::Str(v) => nvs.set(&NAMESPACE, &k, v),
            Value::U16(v) => nvs.set(&NAMESPACE, &k, v),
            Value::Bool(v) => nvs.set(&NAMESPACE, &k, v as u16),
            Value::I32(v) => nvs.set(&NAMESPACE, &k, v),
            Value::U64(v) => nvs.set(&NAMESPACE, &k, v),
            Value::Float(v) => nvs.set(&NAMESPACE, &k, format!("{v:.6}").as_str()),
        };
        match written {
            Ok(()) => info!("setting {} saved", key),
            Err(e) => {
                error!("setting {} not saved: {}", key, e);
                result = Err(());
            }
        }
    });
    result
}

/// A value reduced to a number that changes when the value does.
fn fingerprint(value: &Value) -> u64 {
    match *value {
        Value::Str(s) => {
            // FNV-1a
            s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
            })
        }
        Value::U16(v) => v.into(),
        Value::Bool(v) => v.into(),
        Value::I32(v) => v as u32 as u64,
        Value::U64(v) => v,
        Value::Float(v) => v.to_bits().into(),
    }
}

fn set_str(s: &mut Settings, key: &str, v: String) {
    match key {
        "wifissid" => s.ssid = v,
        "wifipass" => s.wifi_pass = v,
        "hostname" => s.hostname = v,
        "display" => s.display = v,
        "themescheme" => s.theme_scheme = v,
        "themecolor" => s.theme_color = v,
        "last_fw_fp" => s.last_firmware = v,
        _ => {
            if let Some(i) = key
                .strip_prefix("scoreboard_")
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|n| (1..=SCOREBOARD_SIZE).contains(n))
            {
                s.scoreboard[i - 1] = v;
            } else if let Some(i) = key
                .strip_prefix("pool_")
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|n| (1..=MAX_POOLS).contains(n))
            {
                s.pools[i - 1] = v;
            }
        }
    }
}

fn set_u16(s: &mut Settings, key: &str, v: u16) {
    match key {
        "usentp" => s.use_ntp = v != 0,
        "prim_idx" => s.primary_pool_index = v,
        "sec_idx" => s.secondary_pool_index = v,
        "usefbstartum" => s.use_fallback_stratum = v != 0,
        "asicvoltage" => s.core_voltage = v,
        "oc_enabled" => s.overclock_enabled = v != 0,
        "rotation" => s.rotation = v,
        "invertscreen" => s.invert_screen = v != 0,
        "displayOffset" => {
            s.display_offset = v;
            s.display_offset_set = true;
        }
        "autofanspeed" => s.auto_fan_speed = v != 0,
        "manualfanspeed" => s.manual_fan_speed = v,
        "minfanspeed" => s.min_fan_speed = v,
        "temptarget" => s.temp_target = v,
        "overheat_mode" => s.overheat_mode = v != 0,
        "debug_report" => s.debug_report = v,
        "statsFrequency" => s.stats_frequency = v,
        "selftest" => s.self_test = v != 0,
        "use_custom_www" => s.use_custom_www = v != 0,
        "otabtnreq" => s.ota_button_required = v != 0,
        "selftest_temp" => s.self_test_temp = v,
        "selftest_warm" => s.self_test_warmup = v,
        "selftest_max" => s.self_test_max_temp = v,
        "selftest_fan" => s.self_test_fan_rpm = v,
        _ => {}
    }
}

fn set_i32(s: &mut Settings, key: &str, v: i32) {
    if key == "displayTimeout" {
        s.display_timeout = v;
    }
}

fn set_u64(s: &mut Settings, key: &str, v: u64) {
    match key {
        "bestdiff" => s.best_diff = v,
        "total_uptime" => s.total_uptime = v,
        "cum_hashes_hi" => s.cum_hashes_hi = v,
        "cum_hashes_lo" => s.cum_hashes_lo = v,
        _ => {}
    }
}

fn set_f32(s: &mut Settings, key: &str, v: f32) {
    if key == "asicfrequency_f" {
        s.frequency = v;
    }
}
