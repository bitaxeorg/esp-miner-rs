//! A one-shot mDNS query for a host name, and the address an answer gives it: whether another
//! host already uses the name.

const TYPE_A: u16 = 1;
const CLASS_IN: u16 = 1;
/// In a question: the answer is wanted by unicast.
const UNICAST_RESPONSE: u16 = 0x8000;
/// In a record's class: the cache-flush bit.
const CACHE_FLUSH: u16 = 0x8000;
const HEADER_LEN: usize = 12;

/// Writes into `out` the query for the IPv4 address of `<host>.local`, its answer wanted by
/// unicast. Returns the query's length, `None` if it doesn't fit or `host` isn't a label.
pub fn query_a(host: &str, out: &mut [u8]) -> Option<usize> {
    if host.is_empty() || host.len() > 63 || host.contains('.') {
        return None;
    }
    let len = HEADER_LEN + 1 + host.len() + 1 + 5 + 1 + 4;
    let out = out.get_mut(..len)?;
    out.fill(0);
    // one question
    out[5] = 1;
    let mut at = HEADER_LEN;
    for label in [host, "local"] {
        out[at] = label.len() as u8;
        out[at + 1..at + 1 + label.len()].copy_from_slice(label.as_bytes());
        at += 1 + label.len();
    }
    out[at] = 0;
    at += 1;
    out[at..at + 2].copy_from_slice(&TYPE_A.to_be_bytes());
    out[at + 2..at + 4].copy_from_slice(&(CLASS_IN | UNICAST_RESPONSE).to_be_bytes());
    Some(len)
}

/// The labels of the name at `at` in `packet`, compared with `<host>.local` (case aside), and
/// the offset after the name. `None` if the name is malformed.
fn name_is(packet: &[u8], mut at: usize, host: &str) -> Option<(bool, usize)> {
    let wanted = [host, "local"];
    let mut label = 0;
    let mut same = true;
    let mut after = None;
    // compression pointers, each to an earlier offset, so a malformed one can't loop forever
    for _ in 0..64 {
        let len = *packet.get(at)?;
        match len {
            0 => {
                return Some((same && label == wanted.len(), after.unwrap_or(at + 1)));
            }
            l if l & 0xc0 == 0xc0 => {
                let target = usize::from(l & 0x3f) << 8 | usize::from(*packet.get(at + 1)?);
                if target >= at {
                    return None;
                }
                after.get_or_insert(at + 2);
                at = target;
            }
            l if l & 0xc0 == 0 => {
                let text = packet.get(at + 1..at + 1 + usize::from(l))?;
                same &= wanted
                    .get(label)
                    .is_some_and(|w| w.as_bytes().eq_ignore_ascii_case(text));
                label += 1;
                at += 1 + usize::from(l);
            }
            _ => return None,
        }
    }
    None
}

/// The IPv4 address an mDNS response gives `<host>.local`, `None` if it gives none.
pub fn answer_a(packet: &[u8], host: &str) -> Option<[u8; 4]> {
    let count = |i: usize| -> Option<usize> {
        Some(usize::from(u16::from_be_bytes([
            *packet.get(i)?,
            *packet.get(i + 1)?,
        ])))
    };
    // a response
    if packet.get(2)? & 0x80 == 0 {
        return None;
    }
    let (questions, records) = (count(4)?, count(6)? + count(8)? + count(10)?);
    let mut at = HEADER_LEN;
    for _ in 0..questions {
        at = name_is(packet, at, host)?.1 + 4;
    }
    for _ in 0..records {
        let (named, after) = name_is(packet, at, host)?;
        let kind = count(after)? as u16;
        let class = count(after + 2)? as u16 & !CACHE_FLUSH;
        let len = count(after + 8)?;
        let data = packet.get(after + 10..after + 10 + len)?;
        if named && kind == TYPE_A && class == CLASS_IN && len == 4 {
            return data.try_into().ok();
        }
        at = after + 10 + len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_of_a_host() {
        let mut out = [0u8; 64];
        let n = query_a("bitaxe", &mut out).unwrap();
        assert_eq!(
            &out[..n],
            b"\0\0\0\0\0\x01\0\0\0\0\0\0\x06bitaxe\x05local\0\0\x01\x80\x01"
        );
        assert_eq!(query_a("a.b", &mut out), None);
        assert_eq!(query_a("bitaxe", &mut out[..20]), None);
    }

    /// A response giving `name`.local the address 192.168.1.42, its record's name compressed
    /// to the question's.
    fn response(name: &str) -> Vec<u8> {
        let mut p = vec![0, 0, 0x84, 0, 0, 1, 0, 1, 0, 0, 0, 0];
        p.push(name.len() as u8);
        p.extend_from_slice(name.as_bytes());
        p.extend_from_slice(b"\x05local\0\0\x01\0\x01");
        // the answer: a pointer to the name at offset 12
        p.extend_from_slice(&[0xc0, 12, 0, 1, 0x80, 1, 0, 0, 0, 120, 0, 4, 192, 168, 1, 42]);
        p
    }

    #[test]
    fn the_address_answered() {
        assert_eq!(
            answer_a(&response("bitaxe"), "bitaxe"),
            Some([192, 168, 1, 42])
        );
        assert_eq!(
            answer_a(&response("BitAxe"), "bitaxe"),
            Some([192, 168, 1, 42])
        );
        assert_eq!(answer_a(&response("other"), "bitaxe"), None);
        // a query is not an answer
        let mut q = [0u8; 64];
        let n = query_a("bitaxe", &mut q).unwrap();
        assert_eq!(answer_a(&q[..n], "bitaxe"), None);
    }

    #[test]
    fn malformed_responses() {
        let r = response("bitaxe");
        for cut in 0..r.len() {
            assert_eq!(answer_a(&r[..cut], "bitaxe"), None);
        }
        // a pointer to itself
        let mut looped = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0xc0, 12];
        looped.extend_from_slice(&[0, 1, 0, 1, 0, 0, 0, 0, 0, 4, 1, 2, 3, 4]);
        assert_eq!(answer_a(&looped, "bitaxe"), None);
    }
}
