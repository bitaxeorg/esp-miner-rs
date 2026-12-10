//! The settings of NerdOS, the firmware of the NerdAxe boards, read once so that a board moving to
//! this firmware keeps its network, its pools and its chip and fan settings. NerdOS keeps them as
//! one JSON document, a flat object of setting names to values, in the NVS blob [`NVS_KEY`] of
//! namespace `main`; its own individual keys there are factory values it never updates. Its C++
//! predecessor, and ESP-Miner before its pool slots, kept the pools in individual keys of the same
//! names ([`LEGACY_STR_KEYS`], [`LEGACY_U16_KEYS`], [`LEGACY_U64_KEYS`]), which [`document`] gathers
//! for [`read`].

use alloc::string::String;
use core::fmt::Write as _;

use crate::{
    json::JsonWriter,
    json_read::{key_is, members, string_into},
    pool_config::{PROTOCOL_V1, PROTOCOL_V2},
};

/// The NVS key of NerdOS's settings, in namespace `main`.
pub const NVS_KEY: &str = "json_cfg";

/// NerdOS's pool protocols: Stratum V1, Stratum V2, and its solo mining from a Bitcoin node's
/// `getblocktemplate`, which this firmware does not have.
const NERDOS_V1: u16 = 0;
const NERDOS_V2: u16 = 1;

/// NerdOS's fan modes that let the fan follow the temperature: its PID towards a target, and the
/// second fan linked to the first.
const NERDOS_FAN_PID: u16 = 2;
const NERDOS_FAN_LINKED: u16 = 3;

/// The individual NVS keys of the pools and the frequency, by type: strings, 16-bit numbers, and
/// 64-bit numbers (the suggested difficulty, a 16-bit number in ESP-Miner).
pub const LEGACY_STR_KEYS: [&str; 8] = [
    "stratumurl",
    "stratumuser",
    "stratumpass",
    "fbstratumurl",
    "fbstratumuser",
    "fbstratumpass",
    "sv2_auth_pk",
    "fbsv2_authpk",
];
pub const LEGACY_U16_KEYS: [&str; 11] = [
    "stratumport",
    "fbstratumport",
    "stratumtls",
    "fbstratumtls",
    "stratumesub",
    "fbstratumesub",
    "sv2_proto",
    "fbsv2_proto",
    "sv2_reqauth",
    "fbsv2_reqauth",
    "asicfrequency",
];
pub const LEGACY_U64_KEYS: [&str; 1] = ["stratumdiff"];

/// The document of individual keys found, by name: the input of [`read`].
pub fn document<'a>(
    strings: impl IntoIterator<Item = (&'a str, &'a str)>,
    numbers: impl IntoIterator<Item = (&'a str, u64)>,
) -> String {
    let mut out = String::new();
    let mut j = JsonWriter::new(&mut out);
    j.begin_object();
    for (key, value) in strings {
        j.field_str(key, value);
    }
    for (key, value) in numbers {
        j.field_num(key, value);
    }
    j.end_object();
    let _ = j.finish();
    out
}

/// What NerdOS's settings hold that this firmware takes; `None` or empty for what is not there.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Settings {
    pub ssid: Option<String>,
    pub wifi_pass: Option<String>,
    pub hostname: Option<String>,
    /// The primary and the fallback pool, as pool entries of the web API; empty when NerdOS has
    /// none or one this firmware cannot mine on.
    pub pools: [String; 2],
    pub frequency_mhz: Option<u16>,
    pub core_voltage_mv: Option<u16>,
    /// The fan following the temperature, its target (°C), and its speed otherwise (%).
    pub auto_fan: Option<bool>,
    pub temp_target_c: Option<u16>,
    pub manual_fan_percent: Option<u16>,
    pub best_diff: Option<u64>,
}

/// One of NerdOS's pools, as its settings name its members: the primary pool's, or the fallback's
/// with their own names.
struct PoolKeys {
    url: &'static str,
    port: &'static str,
    user: &'static str,
    password: &'static str,
    tls: &'static str,
    extranonce_subscribe: &'static str,
    protocol: &'static str,
    authority_key: &'static str,
    require_auth: &'static str,
}

const POOL_KEYS: [PoolKeys; 2] = [
    PoolKeys {
        url: "stratumurl",
        port: "stratumport",
        user: "stratumuser",
        password: "stratumpass",
        tls: "stratumtls",
        extranonce_subscribe: "stratumesub",
        protocol: "sv2_proto",
        authority_key: "sv2_auth_pk",
        require_auth: "sv2_reqauth",
    },
    PoolKeys {
        url: "fbstratumurl",
        port: "fbstratumport",
        user: "fbstratumuser",
        password: "fbstratumpass",
        tls: "fbstratumtls",
        extranonce_subscribe: "fbstratumesub",
        protocol: "fbsv2_proto",
        authority_key: "fbsv2_authpk",
        require_auth: "fbsv2_reqauth",
    },
];

/// A string member of NerdOS's settings.
fn text(json: &str, name: &str) -> Option<String> {
    let (_, raw) = members(json).flatten().find(|(key, _)| key_is(key, name))?;
    let mut out = String::new();
    string_into(raw, &mut out).ok()?;
    Some(out)
}

/// A whole number member of NerdOS's settings, in the range of `T`.
fn whole<T: TryFrom<u64>>(json: &str, name: &str) -> Option<T> {
    let (_, raw) = members(json).flatten().find(|(key, _)| key_is(key, name))?;
    T::try_from(raw.trim().parse::<u64>().ok()?).ok()
}

/// The pool entry of NerdOS's pool `keys`, empty without a host or for its solo mining.
fn pool_entry(json: &str, keys: &PoolKeys, difficulty: Option<u32>) -> String {
    let Some(url) = text(json, keys.url).filter(|u| !u.trim().is_empty()) else {
        return String::new();
    };
    let protocol = match whole::<u16>(json, keys.protocol).unwrap_or(NERDOS_V1) {
        NERDOS_V1 => PROTOCOL_V1,
        NERDOS_V2 => PROTOCOL_V2,
        _ => return String::new(),
    };
    let flag = |name| whole::<u16>(json, name).is_some_and(|v| v != 0);
    let mut out = String::new();
    let mut j = JsonWriter::new(&mut out);
    j.begin_object()
        .field_str("stratumProtocol", protocol)
        .field_str("stratumURL", url.trim())
        .field_num("stratumPort", whole::<u16>(json, keys.port).unwrap_or(3333))
        .field_str("stratumUser", &text(json, keys.user).unwrap_or_default())
        .field_str(
            "stratumPassword",
            &text(json, keys.password).unwrap_or_else(|| "x".into()),
        );
    if let Some(difficulty) = difficulty {
        j.field_num("stratumSuggestedDifficulty", difficulty);
    }
    j.field_bool(
        "stratumExtranonceSubscribe",
        flag(keys.extranonce_subscribe),
    )
    .field_num("stratumTLS", u16::from(flag(keys.tls)))
    .field_str("stratumV2ChannelType", "extended")
    .field_str(
        "stratumV2AuthorityPubkey",
        &text(json, keys.authority_key).unwrap_or_default(),
    )
    .field_bool("stratumV2RequireAuth", flag(keys.require_auth))
    .end_object();
    if j.finish().is_err() {
        return String::new();
    }
    out
}

/// NerdOS's settings from its JSON document; `None` when it is not a JSON object.
pub fn read(json: &str) -> Option<Settings> {
    if !json.trim_start().starts_with('{') || members(json).any(|m| m.is_err()) {
        return None;
    }
    let difficulty = whole::<u32>(json, "stratumdiff");
    let fan_mode = whole::<u16>(json, "autofanspeed");
    let mut settings = Settings {
        ssid: text(json, "wifissid"),
        wifi_pass: text(json, "wifipass"),
        hostname: text(json, "hostname").filter(|h| !h.is_empty()),
        pools: [
            pool_entry(json, &POOL_KEYS[0], difficulty),
            pool_entry(json, &POOL_KEYS[1], difficulty),
        ],
        frequency_mhz: whole(json, "asicfrequency").filter(|&f: &u16| f > 0),
        core_voltage_mv: whole(json, "asicvoltage").filter(|&v: &u16| v > 0),
        auto_fan: fan_mode.map(|m| m == NERDOS_FAN_PID || m == NERDOS_FAN_LINKED),
        temp_target_c: whole(json, "pid_temp").filter(|&t: &u16| t > 0),
        manual_fan_percent: whole(json, "fanspeed").filter(|&p: &u16| p <= 100),
        best_diff: whole(json, "bestdiff"),
    };
    // a fallback pool equal to the primary is no fallback
    if settings.pools[1] == settings.pools[0] {
        settings.pools[1].clear();
    }
    Some(settings)
}

/// A short account of what `settings` holds, for the log.
pub fn summary(settings: &Settings) -> heapless::String<96> {
    let mut out = heapless::String::new();
    let _ = write!(
        out,
        "wifi {}, {} pool(s), {} MHz, {} mV",
        if settings.ssid.as_deref().is_some_and(|s| !s.is_empty()) {
            "yes"
        } else {
            "no"
        },
        settings.pools.iter().filter(|p| !p.is_empty()).count(),
        settings.frequency_mhz.unwrap_or(0),
        settings.core_voltage_mv.unwrap_or(0),
    );
    out
}

#[cfg(test)]
mod tests;
