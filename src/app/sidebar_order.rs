#![forbid(unsafe_code)]

//! Fractional order keys for the sidebar's Pinned and Active sections, ported directly from
//! T3 Code's `packages/shared/src/pinOrderKey.ts` and `packages/client-runtime/src/state/threadSort.ts`.
//!
//! Keys are lowercase ASCII strings (`a`..=`z`), optionally prefixed by `'0'` (`LEADING_ORDER_TIER`)
//! for implied timestamp-based Active keys. Lexicographically smaller keys sort higher.

use std::collections::HashSet;

const PIN_ORDER_DIGITS: &[u8; 26] = b"abcdefghijklmnopqrstuvwxyz";
const PIN_ORDER_BASE: usize = 26;
/// Prefix of a tier that sorts before every plain key (`'0' < 'a'`).
pub const LEADING_ORDER_TIER: char = '0';

pub fn is_valid_pin_order_key(key: &str) -> bool {
    let body = key.strip_prefix(LEADING_ORDER_TIER).unwrap_or(key);
    let bytes = body.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    if !bytes.iter().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    // A trailing 'a' leaves no room to sort a key immediately before this one;
    // generators never produce it, so treat it as corrupt.
    *bytes.last().unwrap() != PIN_ORDER_DIGITS[0]
}

fn digit_index(byte: u8) -> usize {
    (byte - b'a') as usize
}

/// Midpoint of two lowercase digit strings interpreted as fractions in (0, 1).
/// `""` stands for the open bound on either side. Requires `b.is_empty() || a < b`.
fn pin_order_midpoint(a: &str, b: &str) -> String {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if !bb.is_empty() {
        let mut n = 0usize;
        while n < bb.len() {
            let ca = ab.get(n).copied().unwrap_or(PIN_ORDER_DIGITS[0]);
            if ca != bb[n] {
                break;
            }
            n += 1;
        }
        if n > 0 {
            let mut out = String::from(&b[..n]);
            let rest_a = if n < a.len() { &a[n..] } else { "" };
            let rest_b = &b[n..];
            out.push_str(&pin_order_midpoint(rest_a, rest_b));
            return out;
        }
    }
    let digit_a = if ab.is_empty() { 0 } else { digit_index(ab[0]) };
    let digit_b = if bb.is_empty() {
        PIN_ORDER_BASE
    } else {
        digit_index(bb[0])
    };
    if digit_b.saturating_sub(digit_a) > 1 {
        // Match JS `Math.round((digitA + digitB) / 2)` (rounds halves up).
        let mid = (digit_a + digit_b).div_ceil(2);
        return (PIN_ORDER_DIGITS[mid] as char).to_string();
    }
    if bb.len() > 1 {
        return (bb[0] as char).to_string();
    }
    let mut out = String::new();
    out.push(PIN_ORDER_DIGITS[digit_a] as char);
    let rest_a = if a.len() > 1 { &a[1..] } else { "" };
    out.push_str(&pin_order_midpoint(rest_a, ""));
    out
}

/// Key that sorts strictly between two neighbors; `None` bounds mean "top of
/// the pinned block" / "bottom of the keyed run". Returns `None` when existing
/// keys are corrupt or out of order — callers fall back to rewriting the section.
pub fn pin_order_key_between(before: Option<&str>, after: Option<&str>) -> Option<String> {
    let a = before.unwrap_or("");
    let b = after.unwrap_or("");
    if !a.is_empty() && !is_valid_pin_order_key(a) {
        return None;
    }
    if !b.is_empty() && !is_valid_pin_order_key(b) {
        return None;
    }
    if !b.is_empty() && a >= b {
        return None;
    }
    if let Some(b_rest) = b.strip_prefix(LEADING_ORDER_TIER) {
        let a_rest = a.strip_prefix(LEADING_ORDER_TIER).unwrap_or(a);
        return Some(format!(
            "{LEADING_ORDER_TIER}{}",
            pin_order_midpoint(a_rest, b_rest)
        ));
    }
    if let Some(a_rest) = a.strip_prefix(LEADING_ORDER_TIER) {
        return Some(format!(
            "{LEADING_ORDER_TIER}{}",
            pin_order_midpoint(a_rest, "")
        ));
    }
    Some(pin_order_midpoint(a, b))
}

/// Key for a newly pinned thread at the top of the pinned run: before the smallest
/// existing key, or a fresh key when there is none.
pub fn top_of_pinned_run_order_key<'a>(
    existing_keys: impl IntoIterator<Item = Option<&'a str>>,
) -> Option<String> {
    let mut first_key: Option<&str> = None;
    for key in existing_keys.into_iter().flatten() {
        if key.is_empty() {
            continue;
        }
        if first_key.is_none_or(|first| key < first) {
            first_key = Some(key);
        }
    }
    pin_order_key_between(None, first_key)
}

pub fn generate_spread_pin_order_keys(count: usize) -> Vec<String> {
    if count == 0 {
        return Vec::new();
    }
    let mut width = 2usize;
    let mut space: u128 = (PIN_ORDER_BASE as u128).pow(width as u32);
    while space <= ((count + 1) * 2) as u128 {
        width += 1;
        space *= PIN_ORDER_BASE as u128;
    }
    let step = (space as f64) / ((count + 1) as f64);
    let mut keys = Vec::with_capacity(count);
    for i in 0..count {
        let mut value = (step * ((i + 1) as f64)).round() as u128;
        if value.is_multiple_of(PIN_ORDER_BASE as u128) {
            value += 1;
        }
        let mut chars = vec![b'a'; width];
        for digit in (0..width).rev() {
            chars[digit] = PIN_ORDER_DIGITS[(value % PIN_ORDER_BASE as u128) as usize];
            value /= PIN_ORDER_BASE as u128;
        }
        keys.push(String::from_utf8(chars).unwrap_or_else(|_| "n".to_owned()));
    }
    keys
}

/// Encodes a millisecond timestamp into Electron's fractional active order key (`threadSort.ts`),
/// where lexicographically smaller keys sort higher in the Active inbox.
pub fn active_order_key_at(timestamp_ms: i64) -> String {
    const IMPLIED_KEY_MAX_MS: u64 = 141_167_095_653_375; // 26^10 - 1
    let clamped = (timestamp_ms.max(0) as u64).min(IMPLIED_KEY_MAX_MS);
    let mut value = IMPLIED_KEY_MAX_MS - clamped;
    let mut digits = [b'a'; 10];
    for i in (0..10).rev() {
        digits[i] = PIN_ORDER_DIGITS[(value % 26) as usize];
        value /= 26;
    }
    let mut out = String::with_capacity(12);
    out.push(LEADING_ORDER_TIER);
    for b in digits {
        out.push(b as char);
    }
    out.push('n');
    out
}

/// Generates `count` strictly increasing order keys between `before` and `after`, avoiding any
/// key in `taken`. When `before` is `None` and `top_key` is provided (for Active), leaves room
/// above the first row for future returns.
pub fn order_keys_within(
    before: Option<&str>,
    after: Option<&str>,
    taken: &HashSet<String>,
    count: usize,
    top_key: Option<&str>,
) -> Option<Vec<String>> {
    if count == 0 {
        return Some(Vec::new());
    }
    let mut lower: Option<String> = match (before, top_key) {
        (None, Some(top)) if after.is_none_or(|a| top < a) => Some(top.to_owned()),
        (b, _) => b.map(str::to_owned),
    };
    let mut keys = Vec::with_capacity(count);
    while keys.len() < count {
        let mut key = pin_order_key_between(lower.as_deref(), after)?;
        while taken.contains(&key) {
            key = pin_order_key_between(Some(&key), after)?;
        }
        lower = Some(key.clone());
        keys.push(key);
    }
    Some(keys)
}

/// Generates `count` evenly spaced keys for a full section rewrite. For Active (`top_key = Some`),
/// keeps every key strictly after `top_key` inside the `'0'` tier so newly returning threads still
/// sort above them and `inbox_thread_sort_key` never clamps them.
pub fn generate_section_spread_keys(
    count: usize,
    taken: &HashSet<String>,
    top_key: Option<&str>,
) -> Vec<String> {
    if let Some(top) = top_key
        && let Some(keys) = order_keys_within(Some(top), None, taken, count, None)
    {
        return keys;
    }
    generate_spread_pin_order_keys(count + taken.len())
        .into_iter()
        .filter(|k| !taken.contains(k))
        .take(count)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_order_key_between_maintains_strict_order_across_repeated_splits() {
        let mut head = pin_order_key_between(None, None).unwrap();
        for _ in 0..32 {
            let prev = pin_order_key_between(None, Some(&head)).unwrap();
            assert!(prev < head, "{prev} must sort before {head}");
            assert!(is_valid_pin_order_key(&prev));
            head = prev;
        }

        let mut low = pin_order_key_between(None, None).unwrap();
        let high = pin_order_key_between(Some(&low), None).unwrap();
        for _ in 0..40 {
            let mid = pin_order_key_between(Some(&low), Some(&high)).unwrap();
            assert!(low < mid && mid < high, "{low} < {mid} < {high}");
            assert!(is_valid_pin_order_key(&mid));
            low = mid;
        }
    }

    #[test]
    fn active_tier_keys_preserve_order_between_timestamps() {
        let newer = active_order_key_at(1_798_000_000_000);
        let older = active_order_key_at(1_797_900_000_000);
        assert!(newer < older);
        let mid = pin_order_key_between(Some(&newer), Some(&older)).unwrap();
        assert!(newer < mid && mid < older);
        assert!(mid.starts_with(LEADING_ORDER_TIER));
    }

    #[test]
    fn spread_keys_are_strictly_ascending_and_valid() {
        let keys = generate_spread_pin_order_keys(20);
        assert_eq!(keys.len(), 20);
        for pair in keys.windows(2) {
            assert!(pair[0] < pair[1], "{} < {}", pair[0], pair[1]);
        }
        assert!(keys.iter().all(|k| is_valid_pin_order_key(k)));
    }
}
