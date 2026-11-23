//! The setup service over Bluetooth LE: the Wi-Fi network and the first pool, each value a
//! characteristic written as text, staged, then saved by the `APPLY` command; `RESTART` restarts
//! the device and `STATUS` tells whether the setup access point is on. The status characteristic
//! follows the state: `READY`, `PENDING_APPLY`, `APPLIED_RESTART_REQUIRED`, `RESTARTING`,
//! `READY_AP_<0|1>`, or an `ERROR_…`.

use alloc::string::String;

use crate::json::JsonWriter;
use crate::json_read::{key_is, members, number, string_into};

/// The characteristics, in the service's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    WifiSsid,
    WifiPassword,
    PoolUrl,
    PoolPort,
    PoolUser,
    PoolPassword,
    Status,
    Command,
}

pub const FIELDS: [Field; 8] = [
    Field::WifiSsid,
    Field::WifiPassword,
    Field::PoolUrl,
    Field::PoolPort,
    Field::PoolUser,
    Field::PoolPassword,
    Field::Status,
    Field::Command,
];

impl Field {
    /// The longest value it takes, in bytes (the status, read only, is at most this long).
    pub const fn max_len(self) -> usize {
        match self {
            Field::WifiSsid => 32,
            Field::WifiPassword | Field::PoolPassword | Field::Status => 64,
            Field::PoolUrl | Field::PoolUser => 80,
            Field::PoolPort => 5,
            Field::Command => 16,
        }
    }

    /// Its user description.
    pub const fn label(self) -> &'static str {
        match self {
            Field::WifiSsid => "WiFi SSID",
            Field::WifiPassword => "WiFi Password",
            Field::PoolUrl => "Pool URL",
            Field::PoolPort => "Pool Port",
            Field::PoolUser => "Pool User",
            Field::PoolPassword => "Pool Password",
            Field::Status => "Setup Status",
            Field::Command => "Command",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// What a write asks of the device.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing more.
    None,
    /// Save the staged values: [`Setup::apply`].
    Apply,
    /// Restart, the status saying so.
    Restart,
}

/// Why a write is refused.
#[derive(Debug, PartialEq, Eq)]
pub enum WriteError {
    /// The status is read only.
    NotPermitted,
    TooLong,
    /// Not UTF-8 text.
    NotText,
}

/// The values to save, from [`Setup::apply`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub wifi_ssid: Option<String>,
    pub wifi_password: Option<String>,
    /// The first pool's JSON, changed.
    pub pool: Option<String>,
}

/// The service's values, and which were written since the last apply.
pub struct Setup {
    values: [String; 8],
    written: [bool; 8],
}

impl Setup {
    /// The values at the start: the Wi-Fi SSID, and the first pool's URL, port and user from its
    /// JSON `pool`; passwords empty, status `READY`.
    pub fn new(wifi_ssid: &str, pool: &str) -> Self {
        let mut values: [String; 8] = Default::default();
        values[Field::WifiSsid.index()] = cut(wifi_ssid, Field::WifiSsid.max_len());
        for member in members(pool.trim()).flatten() {
            let (key, value) = member;
            if key_is(key, "stratumURL") {
                let mut url = String::new();
                if string_into(value, &mut url).is_ok() {
                    values[Field::PoolUrl.index()] = cut(&url, Field::PoolUrl.max_len());
                }
            } else if key_is(key, "stratumPort") {
                if let Some(port) = number(value).filter(|p| (0.0..65536.0).contains(p)) {
                    values[Field::PoolPort.index()] = alloc::format!("{}", port as u32);
                }
            } else if key_is(key, "stratumUser") {
                let mut user = String::new();
                if string_into(value, &mut user).is_ok() {
                    values[Field::PoolUser.index()] = cut(&user, Field::PoolUser.max_len());
                }
            }
        }
        let mut setup = Self {
            values,
            written: [false; 8],
        };
        setup.set_status("READY");
        setup
    }

    pub fn value(&self, field: Field) -> &str {
        &self.values[field.index()]
    }

    pub fn status(&self) -> &str {
        self.value(Field::Status)
    }

    fn set_status(&mut self, status: &str) {
        self.values[Field::Status.index()] = cut(status, Field::Status.max_len());
    }

    /// Stages a written value; a command is carried out, `ap_on` telling `STATUS` whether the
    /// setup access point is on.
    pub fn write(&mut self, field: Field, value: &[u8], ap_on: bool) -> Result<Action, WriteError> {
        if field == Field::Status {
            return Err(WriteError::NotPermitted);
        }
        if value.len() > field.max_len() {
            return Err(WriteError::TooLong);
        }
        let text = core::str::from_utf8(value).map_err(|_| WriteError::NotText)?;
        self.values[field.index()] = String::from(text);
        self.written[field.index()] = true;
        if field != Field::Command {
            self.set_status("PENDING_APPLY");
            return Ok(Action::None);
        }
        Ok(match text {
            "APPLY" => Action::Apply,
            "RESTART" => {
                self.set_status("RESTARTING");
                Action::Restart
            }
            "STATUS" => {
                self.set_status(if ap_on { "READY_AP_1" } else { "READY_AP_0" });
                Action::None
            }
            _ => {
                self.set_status("ERROR_UNKNOWN_COMMAND");
                Action::None
            }
        })
    }

    fn written(&self, field: Field) -> Option<&str> {
        self.written[field.index()].then(|| self.value(field))
    }

    /// The written values to save, the first pool's from its JSON `pool`; `None`, the status an
    /// error, when the written port is not a number up to 65535. The status then asks for a
    /// restart, and the values count as unwritten again.
    pub fn apply(&mut self, pool: &str) -> Option<Applied> {
        let written_port = match self.written(Field::PoolPort) {
            Some(port) => match parse_port(port) {
                Some(port) => Some(port),
                None => {
                    self.set_status("ERROR_INVALID_POOL_PORT");
                    return None;
                }
            },
            None => None,
        };
        let mut applied = Applied {
            wifi_ssid: self.written(Field::WifiSsid).map(String::from),
            wifi_password: self.written(Field::WifiPassword).map(String::from),
            pool: None,
        };
        let pool_changed = [
            Field::PoolUrl,
            Field::PoolPort,
            Field::PoolUser,
            Field::PoolPassword,
        ]
        .iter()
        .any(|f| self.written[f.index()]);
        if pool_changed {
            let mut changes: alloc::vec::Vec<(&str, Value)> = alloc::vec::Vec::new();
            if let Some(url) = self.written(Field::PoolUrl) {
                let (host, tls, port) = pool_url(url);
                if let Some(tls) = tls {
                    changes.push(("stratumTLS", Value::Number(tls)));
                }
                if let (Some(port), None) = (port, written_port) {
                    changes.push(("stratumPort", Value::Number(u32::from(port))));
                }
                changes.push(("stratumURL", Value::Text(host)));
            }
            if let Some(port) = written_port {
                changes.push(("stratumPort", Value::Number(u32::from(port))));
            }
            if let Some(user) = self.written(Field::PoolUser) {
                changes.push(("stratumUser", Value::Text(String::from(user))));
            }
            if let Some(password) = self.written(Field::PoolPassword) {
                changes.push(("stratumPassword", Value::Text(String::from(password))));
            }
            applied.pool = Some(set_members(pool, &changes));
        }
        self.set_status("APPLIED_RESTART_REQUIRED");
        self.written = [false; 8];
        Some(applied)
    }
}

/// `text` cut to `max` bytes, at a character boundary.
fn cut(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    String::from(&text[..end])
}

/// A port: decimal digits only, up to 65535.
fn parse_port(text: &str) -> Option<u16> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// A pool URL as written: the host, the TLS mode its scheme tells (`stratum+tcp://` none,
/// `stratum+tls://` or `stratum+ssl://` the bundled certificates), and the port after a colon; a
/// path is dropped.
fn pool_url(url: &str) -> (String, Option<u32>, Option<u16>) {
    let mut host = url;
    let mut tls = None;
    for (scheme, mode) in [
        ("stratum+tcp://", 0),
        ("stratum+tls://", 1),
        ("stratum+ssl://", 1),
    ] {
        if host.len() >= scheme.len() && host[..scheme.len()].eq_ignore_ascii_case(scheme) {
            host = &host[scheme.len()..];
            tls = Some(mode);
            break;
        }
    }
    let host = host.split('/').next().unwrap_or("");
    match host.rsplit_once(':') {
        Some((name, port)) => match parse_port(port) {
            Some(port) => (String::from(name), tls, Some(port)),
            None => (String::from(host), tls, None),
        },
        None => (String::from(host), tls, None),
    }
}

enum Value {
    Text(String),
    Number(u32),
}

/// The JSON object `json` with the members of `changes` set, replacing members of the same key
/// and the others added after the object's own; an object that isn't one is taken as empty.
fn set_members(json: &str, changes: &[(&str, Value)]) -> String {
    let mut writer = JsonWriter::new(String::new());
    writer.begin_object();
    let write_value = |writer: &mut JsonWriter<String>, value: &Value| match value {
        Value::Text(text) => {
            writer.str(text);
        }
        Value::Number(n) => {
            writer.num(n);
        }
    };
    let mut done = alloc::vec![false; changes.len()];
    let json = json.trim();
    if json.starts_with('{') {
        for (raw_key, raw_value) in members(json).flatten() {
            let mut key = String::new();
            if string_into(raw_key, &mut key).is_err() {
                continue;
            }
            // the last change of a key wins
            match changes.iter().rposition(|(k, _)| *k == key) {
                Some(i) => {
                    if !done[i] {
                        writer.key(&key);
                        write_value(&mut writer, &changes[i].1);
                    }
                    for (j, (k, _)) in changes.iter().enumerate() {
                        if *k == key {
                            done[j] = true;
                        }
                    }
                }
                None => {
                    writer.key(&key).raw(raw_value.trim());
                }
            }
        }
    }
    for (i, (key, value)) in changes.iter().enumerate() {
        if done[i] || changes[i + 1..].iter().any(|(k, _)| k == key) {
            continue;
        }
        writer.key(key);
        write_value(&mut writer, value);
    }
    writer.end_object();
    writer.finish().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const POOL: &str = r#"{"stratumProtocol":"SV1","stratumURL":"public-pool.io","stratumPort":21496,"stratumUser":"bc1qold.worker","stratumPassword":"x","stratumTLS":0}"#;

    #[test]
    fn the_start_values_come_from_the_settings() {
        let setup = Setup::new("home", POOL);
        assert_eq!(setup.value(Field::WifiSsid), "home");
        assert_eq!(setup.value(Field::PoolUrl), "public-pool.io");
        assert_eq!(setup.value(Field::PoolPort), "21496");
        assert_eq!(setup.value(Field::PoolUser), "bc1qold.worker");
        assert_eq!(setup.value(Field::PoolPassword), "");
        assert_eq!(setup.status(), "READY");
    }

    #[test]
    fn writes_are_staged_then_applied() {
        let mut setup = Setup::new("home", POOL);
        assert_eq!(
            setup.write(Field::WifiSsid, b"office", true),
            Ok(Action::None)
        );
        assert_eq!(setup.status(), "PENDING_APPLY");
        setup.write(Field::WifiPassword, b"secret", true).unwrap();
        setup
            .write(
                Field::PoolUrl,
                b"stratum+tls://solo.ckpool.org:4334/path",
                true,
            )
            .unwrap();
        setup.write(Field::PoolUser, b"bc1qnew.rig", true).unwrap();
        assert_eq!(
            setup.write(Field::Command, b"APPLY", true),
            Ok(Action::Apply)
        );
        let applied = setup.apply(POOL).unwrap();
        assert_eq!(applied.wifi_ssid.as_deref(), Some("office"));
        assert_eq!(applied.wifi_password.as_deref(), Some("secret"));
        assert_eq!(
            applied.pool.as_deref(),
            Some(
                r#"{"stratumProtocol":"SV1","stratumURL":"solo.ckpool.org","stratumPort":4334,"stratumUser":"bc1qnew.rig","stratumPassword":"x","stratumTLS":1}"#
            )
        );
        assert_eq!(setup.status(), "APPLIED_RESTART_REQUIRED");
        // nothing written since: nothing to save
        assert_eq!(setup.apply(POOL), Some(Applied::default()));
    }

    #[test]
    fn a_written_port_wins_over_the_urls() {
        let mut setup = Setup::new("", "");
        setup
            .write(Field::PoolUrl, b"pool.example:3333", false)
            .unwrap();
        setup.write(Field::PoolPort, b"4444", false).unwrap();
        let applied = setup.apply("").unwrap();
        assert_eq!(
            applied.pool.as_deref(),
            Some(r#"{"stratumURL":"pool.example","stratumPort":4444}"#)
        );
    }

    #[test]
    fn errors_and_commands() {
        let mut setup = Setup::new("", POOL);
        assert_eq!(
            setup.write(Field::Status, b"x", true),
            Err(WriteError::NotPermitted)
        );
        assert_eq!(
            setup.write(Field::PoolPort, b"123456", true),
            Err(WriteError::TooLong)
        );
        setup.write(Field::PoolPort, b"70000", true).unwrap();
        assert_eq!(setup.apply(POOL), None);
        assert_eq!(setup.status(), "ERROR_INVALID_POOL_PORT");
        assert_eq!(
            setup.write(Field::Command, b"STATUS", false),
            Ok(Action::None)
        );
        assert_eq!(setup.status(), "READY_AP_0");
        assert_eq!(
            setup.write(Field::Command, b"RESTART", true),
            Ok(Action::Restart)
        );
        assert_eq!(setup.status(), "RESTARTING");
        setup.write(Field::Command, b"NOPE", true).unwrap();
        assert_eq!(setup.status(), "ERROR_UNKNOWN_COMMAND");
        assert_eq!(
            setup.write(Field::WifiSsid, &[0xff, 0xfe], true),
            Err(WriteError::NotText)
        );
    }
}
