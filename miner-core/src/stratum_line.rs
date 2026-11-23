//! What a Stratum V1 line from the pool tells beyond the client's own messages: the reason of a
//! failed answer, a message for the user (`client.show_message`), and the version mask granted in
//! the answer to `mining.configure`.

use heapless::String;

use crate::json_read::{elements, key_is, members, string_into};

/// A notice of a pool line.
#[derive(Debug, PartialEq, Eq)]
pub enum Notice {
    /// A failed answer, and its reason.
    Error(String<48>),
    /// A message for the user.
    ShowMessage(String<128>),
    /// The version bits the pool lets the miner roll: 0 when it refuses version rolling.
    VersionMask(u32),
}

/// The reason given when a failed answer gives none.
pub const UNKNOWN: &str = "Unknown";

/// A raw JSON string, unescaped and cut to `N` bytes; `None` if it isn't a string.
fn text<const N: usize>(raw: &str) -> Option<String<N>> {
    let mut whole = alloc::string::String::new();
    string_into(raw.trim(), &mut whole).ok()?;
    let mut out = String::new();
    for c in whole.chars() {
        if out.push(c).is_err() {
            break;
        }
    }
    Some(out)
}

/// The reason of a JSON-RPC `error` value: `[code, message, …]`, a string, or `{"message": …}`.
fn error_reason(raw: &str) -> Option<String<48>> {
    let raw = raw.trim();
    if raw.starts_with('[') {
        return elements(raw)?.nth(1)?.ok().and_then(text);
    }
    if raw.starts_with('{') {
        let (_, message) = members(raw)
            .flatten()
            .find(|(key, _)| key_is(key, "message"))?;
        return text(message);
    }
    text(raw)
}

/// The mask of an answer to `mining.configure`: its `version-rolling.mask` (hex), or 0 when its
/// `version-rolling` is false.
fn granted_mask(result: &str) -> Option<u32> {
    let result = result.trim();
    if !result.starts_with('{') {
        return None;
    }
    let (mut rolling, mut mask) = (None, None);
    for (key, value) in members(result).flatten() {
        if key_is(key, "version-rolling") {
            rolling = Some(value.trim() == "true");
        } else if key_is(key, "version-rolling.mask") {
            mask = text::<8>(value).and_then(|m| u32::from_str_radix(&m, 16).ok());
        }
    }
    match (rolling?, mask) {
        (false, _) => Some(0),
        (true, mask) => mask,
    }
}

/// The notice of a line from the pool, if it gives one.
pub fn inspect(line: &str) -> Option<Notice> {
    let (mut show, mut params, mut error, mut failed) = (false, None, None, false);
    for (key, value) in members(line.trim()).flatten() {
        if key_is(key, "method") {
            show = text::<32>(value).is_some_and(|m| m == "client.show_message");
        } else if key_is(key, "params") {
            params = Some(value);
        } else if key_is(key, "error") {
            error = Some(value);
        } else if key_is(key, "result") {
            failed = value.trim() == "false";
            if let Some(mask) = granted_mask(value) {
                return Some(Notice::VersionMask(mask));
            }
        }
    }
    if show {
        let message = elements(params?)?.next()?.ok().and_then(text)?;
        return Some(Notice::ShowMessage(message));
    }
    match error.map(str::trim) {
        Some(e) if e != "null" => {
            Some(Notice::Error(error_reason(e).unwrap_or_else(|| {
                String::try_from(UNKNOWN).unwrap_or_default()
            })))
        }
        _ if failed => Some(Notice::Error(String::try_from(UNKNOWN).unwrap_or_default())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(line: &str) -> Option<std::string::String> {
        match inspect(line) {
            Some(Notice::Error(e)) => Some(e.as_str().into()),
            _ => None,
        }
    }

    #[test]
    fn error_answers() {
        assert_eq!(
            error(r#"{"id":5,"result":null,"error":[23,"Low difficulty share",null]}"#).as_deref(),
            Some("Low difficulty share")
        );
        assert_eq!(
            error(r#"{"id":5,"result":false,"error":"Stale share"}"#).as_deref(),
            Some("Stale share")
        );
        assert_eq!(
            error(r#"{"id":5,"error":{"code":21,"message":"Job not found"}}"#).as_deref(),
            Some("Job not found")
        );
        assert_eq!(
            error(r#"{"id":5,"result":false,"error":null}"#).as_deref(),
            Some(UNKNOWN)
        );
        assert_eq!(error(r#"{"id":5,"result":true,"error":null}"#), None);
        assert_eq!(
            error(r#"{"id":null,"method":"mining.notify","params":["1"]}"#),
            None
        );
    }

    #[test]
    fn granted_version_mask() {
        assert_eq!(
            inspect(
                r#"{"id":1,"result":{"version-rolling":true,"version-rolling.mask":"1fff0000"},"error":null}"#
            ),
            Some(Notice::VersionMask(0x1fff_0000))
        );
        assert_eq!(
            inspect(r#"{"id":1,"result":{"version-rolling":false},"error":null}"#),
            Some(Notice::VersionMask(0))
        );
        // other answers with an object
        assert_eq!(
            inspect(r#"{"id":2,"result":{"minimum-difficulty":true},"error":null}"#),
            None
        );
    }

    #[test]
    fn show_message() {
        assert_eq!(
            inspect(
                r#"{"id":null,"method":"client.show_message","params":["Welcome to the pool"]}"#
            ),
            Some(Notice::ShowMessage(
                String::try_from("Welcome to the pool").unwrap()
            ))
        );
    }
}
