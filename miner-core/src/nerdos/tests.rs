use super::*;
use crate::pool_config::PoolConfig;

/// A NerdAxe Gamma's settings as NerdOS writes them: Stratum V2 on its primary pool with TLS off,
/// a Stratum V1 fallback over TLS, the PID fan.
const NERDAXE_GAMMA: &str = r#"{"wifissid":"home","wifipass":"p\"ss","hostname":"nerdaxe-gamma",
"stratumurl":"192.168.1.81","stratumport":49858,"stratumuser":"tb1qkz.gamma","stratumpass":"x",
"stratumtls":0,"stratumesub":0,"sv2_proto":1,"sv2_auth_pk":"9auqWEzQDVyd2oe1JVGFLMLHZtCo2FFqZwtKA5gd9xbuEu7PH72",
"sv2_chan_type":0,"sv2_reqauth":1,"fbstratumurl":"public-pool.io","fbstratumport":4333,
"fbstratumuser":"bc1q.gamma","fbstratumpass":"x","fbstratumtls":1,"fbstratumesub":1,"fbsv2_proto":0,
"stratumdiff":1000,"pool_mode":0,"pool_balance":50,"asicfrequency":515,"asicvoltage":1150,
"asicjobinterval":500,"vr_frequency":35000,"fanspeed":70,"autofanspeed":2,"pid_temp":60,
"pid_p":600,"flipscreen":1,"invertscreen":0,"bestdiff":123456789012,"selftest":0,
"otp_enabled":0,"influx_enable":0}"#;

#[test]
fn a_nerdaxe_gammas_settings_are_read() {
    let s = read(NERDAXE_GAMMA).unwrap();
    assert_eq!(s.ssid.as_deref(), Some("home"));
    assert_eq!(s.wifi_pass.as_deref(), Some("p\"ss"));
    assert_eq!(s.hostname.as_deref(), Some("nerdaxe-gamma"));
    assert_eq!(
        (s.frequency_mhz, s.core_voltage_mv),
        (Some(515), Some(1150))
    );
    assert_eq!(
        (s.auto_fan, s.temp_target_c, s.manual_fan_percent),
        (Some(true), Some(60), Some(70))
    );
    assert_eq!(s.best_diff, Some(123_456_789_012));

    let primary = PoolConfig::parse(&s.pools[0]).unwrap();
    assert_eq!(primary.protocol.as_str(), "SV2");
    assert_eq!(
        (primary.url.as_str(), primary.port),
        ("192.168.1.81", 49858)
    );
    assert_eq!(primary.user.as_str(), "tb1qkz.gamma");
    assert_eq!(
        primary.sv2_authority_key.as_str(),
        "9auqWEzQDVyd2oe1JVGFLMLHZtCo2FFqZwtKA5gd9xbuEu7PH72"
    );
    assert!(primary.sv2_require_auth);
    assert_eq!((primary.tls, primary.suggested_difficulty), (0, 1000));
    assert!(!primary.extranonce_subscribe);

    let fallback = PoolConfig::parse(&s.pools[1]).unwrap();
    assert_eq!(fallback.protocol.as_str(), "SV1");
    assert_eq!(
        (fallback.url.as_str(), fallback.port),
        ("public-pool.io", 4333)
    );
    assert_eq!(fallback.tls, 1);
    assert!(fallback.extranonce_subscribe);
    assert_eq!(
        summary(&s).as_str(),
        "wifi yes, 2 pool(s), 515 MHz, 1150 mV"
    );
}

#[test]
fn solo_mining_and_missing_pools_leave_their_slot_empty() {
    // NerdOS's getblocktemplate solo mining, and no fallback at all
    let s = read(r#"{"stratumurl":"10.0.0.2","stratumport":8332,"sv2_proto":2}"#).unwrap();
    assert!(s.pools[0].is_empty() && s.pools[1].is_empty());
    // a fallback equal to the primary
    let same =
        r#"{"stratumurl":"pool","stratumport":3333,"fbstratumurl":"pool","fbstratumport":3333}"#;
    let s = read(same).unwrap();
    assert!(!s.pools[0].is_empty());
    assert!(s.pools[1].is_empty());
}

#[test]
fn manual_fan_modes_and_out_of_range_values() {
    let s = read(r#"{"autofanspeed":0,"fanspeed":40,"asicfrequency":0,"asicvoltage":-5}"#).unwrap();
    assert_eq!((s.auto_fan, s.manual_fan_percent), (Some(false), Some(40)));
    assert_eq!((s.frequency_mhz, s.core_voltage_mv), (None, None));
    // NerdOS's former automatic mode became its manual one
    assert_eq!(read(r#"{"autofanspeed":1}"#).unwrap().auto_fan, Some(false));
    assert_eq!(
        read(r#"{"fanspeed":250}"#).unwrap().manual_fan_percent,
        None
    );
    assert_eq!(read(r#"{"hostname":""}"#).unwrap().hostname, None);
}

#[test]
fn what_is_not_a_json_object_is_refused() {
    assert_eq!(read(""), None);
    assert_eq!(read("[1,2]"), None);
    assert_eq!(read(r#"{"wifissid":"x""#), None);
    assert_eq!(read("{}"), Some(Settings::default()));
}

#[test]
fn the_individual_keys_of_the_older_firmware_give_its_pools() {
    // the NVS of a NerdQAxe+ running NerdOS's C++ predecessor: no fallback pool (empty strings)
    let json = document(
        [
            ("stratumurl", "public-pool.io"),
            ("stratumuser", "bc1q.nqp"),
            ("stratumpass", "x"),
            ("fbstratumurl", ""),
            ("fbstratumuser", ""),
        ],
        [
            ("stratumport", 2018),
            ("fbstratumport", 0),
            ("asicfrequency", 490),
            ("stratumdiff", 512),
        ],
    );
    let s = read(&json).unwrap();
    let pool = PoolConfig::parse(&s.pools[0]).unwrap();
    assert_eq!(
        (pool.protocol.as_str(), pool.url.as_str(), pool.port),
        ("SV1", "public-pool.io", 2018)
    );
    assert_eq!(
        (pool.user.as_str(), pool.suggested_difficulty),
        ("bc1q.nqp", 512)
    );
    assert!(s.pools[1].is_empty());
    assert_eq!(s.frequency_mhz, Some(490));
    // a string to escape
    let odd = read(&document([("wifissid", "a\"b")], [])).unwrap();
    assert_eq!(odd.ssid.as_deref(), Some("a\"b"));
}
