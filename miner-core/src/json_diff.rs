//! What changed between two JSON objects: the members a live update sends.

use alloc::string::String;

use crate::json_read::{members, Invalid};

fn is_object(raw: &str) -> bool {
    raw.trim_start().starts_with('{')
}

/// Writes to `out` the object of the members of `new` that `old` lacks or has another value
/// for: objects compared member by member, any other value whole. Members of `old` that `new`
/// lacks are not reported. Without `old`, every member of `new`. `Ok(false)`, with `out` left
/// as it was, when nothing changed.
pub fn diff(old: Option<&str>, new: &str, out: &mut String) -> Result<bool, Invalid> {
    let start = out.len();
    out.push('{');
    let mut changed = false;
    for member in members(new) {
        let (key, value) = member?;
        let before = old.and_then(|old| {
            members(old)
                .filter_map(Result::ok)
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v)
        });
        if before == Some(value) {
            continue;
        }
        let mark = out.len();
        if changed {
            out.push(',');
        }
        out.push_str(key);
        out.push(':');
        match before {
            Some(before) if is_object(before) && is_object(value) => {
                if diff(Some(before), value, out)? {
                    changed = true;
                } else {
                    out.truncate(mark);
                }
            }
            _ => {
                out.push_str(value);
                changed = true;
            }
        }
    }
    if changed {
        out.push('}');
    } else {
        out.truncate(start);
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(old: Option<&str>, new: &str) -> Option<String> {
        let mut out = String::new();
        diff(old, new, &mut out).unwrap().then_some(out)
    }

    #[test]
    fn without_old_everything() {
        let new = r#"{"power":15.2,"status":"mining","fan":{"rpm":4500}}"#;
        assert_eq!(d(None, new).as_deref(), Some(new));
    }

    #[test]
    fn identical_objects_have_no_diff() {
        let json = r#"{"num":100,"text":"abc","flag":true,"arr":[1,2,3],"nested":{"x":1}}"#;
        assert_eq!(d(Some(json), json), None);
        let mut out = String::from("kept");
        assert!(!diff(Some(json), json, &mut out).unwrap());
        assert_eq!(out, "kept");
    }

    #[test]
    fn changed_and_added_members() {
        assert_eq!(
            d(
                Some(r#"{"a":1,"b":"orig","c":true,"d":null,"unchanged":123}"#),
                r#"{"a":2,"b":"new","c":false,"d":"now_set","unchanged":123}"#
            )
            .as_deref(),
            Some(r#"{"a":2,"b":"new","c":false,"d":"now_set"}"#)
        );
        assert_eq!(
            d(
                Some(r#"{"existing":10}"#),
                r#"{"existing":10,"added":"val"}"#
            )
            .as_deref(),
            Some(r#"{"added":"val"}"#)
        );
        // a member gone is not reported
        assert_eq!(d(Some(r#"{"a":1,"b":2}"#), r#"{"a":1}"#), None);
    }

    #[test]
    fn nested_objects_member_by_member_arrays_whole() {
        assert_eq!(
            d(
                Some(r#"{"sub":{"x":1,"y":2},"flat":"same"}"#),
                r#"{"sub":{"x":1,"y":99},"flat":"same"}"#
            )
            .as_deref(),
            Some(r#"{"sub":{"y":99}}"#)
        );
        assert_eq!(
            d(Some(r#"{"sub":{"x":1},"z":1}"#), r#"{"sub":{"x":1},"z":2}"#).as_deref(),
            Some(r#"{"z":2}"#)
        );
        assert_eq!(
            d(
                Some(r#"{"arr":[1,2],"keep":1}"#),
                r#"{"arr":[1,3],"keep":1}"#
            )
            .as_deref(),
            Some(r#"{"arr":[1,3]}"#)
        );
        // an object that was something else comes whole
        assert_eq!(
            d(Some(r#"{"o":3}"#), r#"{"o":{"a":1}}"#).as_deref(),
            Some(r#"{"o":{"a":1}}"#)
        );
    }

    #[test]
    fn invalid_json_is_an_error() {
        let mut out = String::new();
        assert!(diff(None, r#"{"a":}"#, &mut out).is_err());
    }
}
