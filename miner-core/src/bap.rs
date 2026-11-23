//! The Bitaxe Accessory Port protocol: sentences `$BAP,<command>,<parameter>,<value>*<checksum>`
//! over a serial line, the checksum the XOR of the bytes between `$` and `*` in two hex digits.
//! An accessory requests values (`REQ`), subscribes to them (`SUB`, `UNSUB`) and sets settings
//! (`SET`); the miner answers (`RES`, `ACK`, `ERR`, `STA`, `CMD`).

use core::fmt::Write;

use heapless::String;

/// The parameters, in protocol order.
pub const PARAMETERS: [&str; 18] = [
    "systemInfo",
    "hashrate",
    "temperature",
    "power",
    "voltage",
    "current",
    "shares",
    "frequency",
    "asic_voltage",
    "ssid",
    "password",
    "fan_speed",
    "auto_fan",
    "best_difficulty",
    "block_height",
    "wifi",
    "found_block",
    "show_new_block",
];

/// A parameter: its index in [`PARAMETERS`].
pub fn parameter(name: &str) -> Option<usize> {
    PARAMETERS.iter().position(|p| *p == name)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Req,
    Res,
    Sub,
    Unsub,
    Set,
    Ack,
    Err,
    Cmd,
    Sta,
    Log,
}

impl Command {
    const ALL: [(Command, &'static str); 10] = [
        (Command::Req, "REQ"),
        (Command::Res, "RES"),
        (Command::Sub, "SUB"),
        (Command::Unsub, "UNSUB"),
        (Command::Set, "SET"),
        (Command::Ack, "ACK"),
        (Command::Err, "ERR"),
        (Command::Cmd, "CMD"),
        (Command::Sta, "STA"),
        (Command::Log, "LOG"),
    ];

    pub fn as_str(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(c, _)| *c == self)
            .map_or("UNK", |(_, s)| s)
    }

    fn from_str(s: &str) -> Option<Self> {
        Self::ALL.iter().find(|(_, n)| *n == s).map(|(c, _)| *c)
    }
}

/// The XOR of the bytes of a sentence's body.
pub fn checksum(body: &str) -> u8 {
    body.bytes().fold(0, |sum, b| sum ^ b)
}

/// The longest sentence.
pub const MAX_SENTENCE: usize = 256;

/// The sentence of `command` on `parameter` with `value`, ended by CR LF; `None` if too long.
pub fn sentence(command: Command, parameter: &str, value: &str) -> Option<String<MAX_SENTENCE>> {
    let mut body = String::<MAX_SENTENCE>::new();
    write!(body, "BAP,{},{parameter},{value}", command.as_str()).ok()?;
    let mut out = String::new();
    write!(out, "${body}*{:02X}\r\n", checksum(&body)).ok()?;
    Some(out)
}

/// A sentence from an accessory.
#[derive(Debug, PartialEq, Eq)]
pub struct Message<'a> {
    pub command: Command,
    pub parameter: &'a str,
    pub value: Option<&'a str>,
}

/// The message of a received line. A sentence without its checksum, or with a wrong one, is
/// taken only for a subscription, as accessories send those unchecked.
pub fn parse(line: &str) -> Option<Message<'_>> {
    let line = line.trim_end_matches(['\r', '\n']);
    let rest = line.strip_prefix('$')?;
    let body = match rest.split_once('*') {
        Some((body, sum)) => {
            let sum = u8::from_str_radix(sum.get(..2)?, 16).ok();
            if sum != Some(checksum(body)) && !body.starts_with("BAP,SUB,") {
                return None;
            }
            body
        }
        None if rest.starts_with("BAP,SUB,") || rest.starts_with("BAP,UNSUB,") => rest,
        None => return None,
    };
    let mut fields = body.split(',');
    if fields.next()? != "BAP" {
        return None;
    }
    let command = Command::from_str(fields.next()?)?;
    let parameter = fields.next().filter(|p| !p.is_empty())?;
    let value = fields.next();
    Some(Message {
        command,
        parameter,
        value,
    })
}

/// How long a subscription lasts unless renewed (ms).
pub const SUBSCRIPTION_TIMEOUT_MS: u64 = 5 * 60 * 1000;
/// How often a subscribed value is sent unless the accessory asks otherwise (ms).
pub const DEFAULT_INTERVAL_MS: u32 = 3000;

#[derive(Clone, Copy, Default)]
struct Subscription {
    active: bool,
    since_ms: u64,
    last_ms: Option<u64>,
    interval_ms: u32,
}

/// The parameters an accessory subscribed to.
#[derive(Default)]
pub struct Subscriptions([Subscription; PARAMETERS.len()]);

impl Subscriptions {
    /// Subscribes to `parameter`, sent every `interval` ms (when a positive number).
    pub fn subscribe(&mut self, parameter: usize, interval: Option<&str>, now_ms: u64) {
        let interval = interval
            .and_then(|i| i.trim().parse::<u32>().ok())
            .filter(|i| *i > 0)
            .unwrap_or(DEFAULT_INTERVAL_MS);
        if let Some(s) = self.0.get_mut(parameter) {
            *s = Subscription {
                active: true,
                since_ms: now_ms,
                last_ms: None,
                interval_ms: interval,
            };
        }
    }

    pub fn unsubscribe(&mut self, parameter: usize) {
        if let Some(s) = self.0.get_mut(parameter) {
            s.active = false;
        }
    }

    /// The parameters to send at `now_ms`, and the subscriptions that just timed out.
    pub fn poll(&mut self, now_ms: u64) -> (heapless::Vec<usize, 18>, heapless::Vec<usize, 18>) {
        let (mut due, mut expired) = (heapless::Vec::new(), heapless::Vec::new());
        for (i, s) in self.0.iter_mut().enumerate() {
            if !s.active {
                continue;
            }
            if now_ms.saturating_sub(s.since_ms) > SUBSCRIPTION_TIMEOUT_MS {
                s.active = false;
                let _ = expired.push(i);
            } else if s
                .last_ms
                .is_none_or(|last| now_ms.saturating_sub(last) >= u64::from(s.interval_ms))
            {
                s.last_ms = Some(now_ms);
                let _ = due.push(i);
            }
        }
        (due, expired)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_and_their_checksum() {
        let s = sentence(Command::Ack, "hashrate", "subscribed").unwrap();
        let body = "BAP,ACK,hashrate,subscribed";
        assert_eq!(
            s,
            alloc::format!("${body}*{:02X}\r\n", checksum(body)).as_str()
        );
        assert_eq!(checksum("A"), 0x41);
        assert_eq!(checksum("AB"), 0x41 ^ 0x42);
    }

    #[test]
    fn parsing() {
        let set = sentence(Command::Set, "frequency", "500.0").unwrap();
        assert_eq!(
            parse(&set),
            Some(Message {
                command: Command::Set,
                parameter: "frequency",
                value: Some("500.0"),
            })
        );
        // a wrong checksum: refused, but for a subscription
        assert_eq!(parse("$BAP,SET,frequency,500.0*00\r\n"), None);
        assert_eq!(
            parse("$BAP,SUB,hashrate,1000*00").map(|m| m.command),
            Some(Command::Sub)
        );
        // no checksum: subscriptions only
        assert_eq!(
            parse("$BAP,UNSUB,hashrate\r\n").map(|m| (m.command, m.value)),
            Some((Command::Unsub, None))
        );
        assert_eq!(parse("$BAP,REQ,systemInfo\r\n"), None);
        assert_eq!(parse("BAP,REQ,systemInfo*00"), None);
        assert_eq!(parse("$XYZ,REQ,systemInfo*00"), None);
        let req = sentence(Command::Req, "systemInfo", "").unwrap();
        assert_eq!(parse(&req).map(|m| m.parameter), Some("systemInfo"));
    }

    #[test]
    fn subscriptions_are_sent_at_their_interval_and_time_out() {
        let mut subs = Subscriptions::default();
        let hashrate = parameter("hashrate").unwrap();
        let power = parameter("power").unwrap();
        subs.subscribe(hashrate, Some("1000"), 0);
        subs.subscribe(power, None, 0);
        assert_eq!(subs.poll(0).0.as_slice(), &[hashrate, power]);
        assert!(subs.poll(500).0.is_empty());
        assert_eq!(subs.poll(1000).0.as_slice(), &[hashrate]);
        assert_eq!(subs.poll(3000).0.as_slice(), &[hashrate, power]);
        subs.unsubscribe(power);
        assert_eq!(subs.poll(6000).0.as_slice(), &[hashrate]);
        let (due, expired) = subs.poll(SUBSCRIPTION_TIMEOUT_MS + 1);
        assert!(due.is_empty());
        assert_eq!(expired.as_slice(), &[hashrate]);
        assert!(subs.poll(SUBSCRIPTION_TIMEOUT_MS + 5000).1.is_empty());
    }
}
