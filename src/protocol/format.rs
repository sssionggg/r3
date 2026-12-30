#![forbid(unsafe_code)]

use super::{ApprovalRequestItem, UsageWindowBounds};

/// Whether `c` is drawn as nothing, or changes the order in which its neighbors are drawn, so that
/// text with it in it can read as something other than what it is: control characters except line
/// breaks and tabs, bidirectional marks, and characters without a glyph.
pub fn is_unsafe_display_char(c: char) -> bool {
    match c {
        '\n' | '\t' => false,
        c if c.is_control() => true,
        // Bidirectional marks, embeddings, overrides and isolates.
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' => true,
        // Soft hyphen, zero-width space and joiners; word joiner, invisible operators, isolates and
        // deprecated format characters; byte order mark.
        '\u{00AD}' | '\u{200B}'..='\u{200D}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}' => true,
        // Fillers that look like nothing or a space, Mongolian/shorthand/musical invisible format
        // controls, then line separators and annotation anchors.
        '\u{034F}'
        | '\u{115F}'
        | '\u{1160}'
        | '\u{180B}'..='\u{180F}'
        | '\u{3164}'
        | '\u{FFA0}'
        | '\u{1BCA0}'..='\u{1BCA3}'
        | '\u{1D173}'..='\u{1D17A}' => true,
        '\u{2028}' | '\u{2029}' | '\u{FFF9}'..='\u{FFFB}' => true,
        // Tags, which spell ASCII out invisibly, and the variation selectors next to them.
        '\u{E0000}'..='\u{E0FFF}' => true,
        _ => false,
    }
}

/// `text` for a place where the user decides something by reading it, with each
/// [`is_unsafe_display_char`] written out as `⟨U+202E⟩`. Also says whether there were any.
pub fn sanitize_for_security_display(text: &str) -> (String, bool) {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len());
    let mut found = false;
    for c in text.chars() {
        if is_unsafe_display_char(c) {
            found = true;
            let _ = write!(out, "⟨U+{:04X}⟩", u32::from(c));
        } else {
            out.push(c);
        }
    }
    (out, found)
}

/// Whether anything the user reads of an approval request has an [`is_unsafe_display_char`] in it.
pub fn approval_has_hidden_chars(req: &ApprovalRequestItem) -> bool {
    let choices = req.options.iter().flatten();
    let choices = choices.flat_map(|o| [Some(&o.label), o.warning.as_ref()]);
    [Some(&req.prompt), req.reason.as_ref()]
        .into_iter()
        .chain(choices)
        .flatten()
        .any(|text| text.chars().any(is_unsafe_display_char))
}

/// What to say next to a request with [`approval_has_hidden_chars`].
pub const HIDDEN_CHARS_WARNING: &str =
    "This request contains hidden or text-reordering characters, shown as ⟨U+…⟩. Check it carefully before you approve.";

/// Identifies everything a user sees of an approval request before deciding on it, so that a
/// decision about one version of it can't be taken for one about another.
///
/// The keys are random for each run: who writes a request can't look for two with the same hash.
pub fn approval_revision_hash(req: &ApprovalRequestItem) -> u64 {
    use std::hash::{BuildHasher, RandomState};
    static KEYS: std::sync::LazyLock<RandomState> = std::sync::LazyLock::new(RandomState::new);
    KEYS.hash_one((&req.request_id, &req.request_kind, &req.prompt, &req.reason, &req.options))
}

/// Collapses line breaks and repeated whitespace into single spaces so thread/project titles
/// never wrap across two lines inside single-line headers, tabs, or sidebar rows.
pub fn single_line_title(raw: &str) -> String {
    if !raw.contains(['\n', '\r', '\t', '\u{000b}', '\u{000c}', '\u{0085}', '\u{2028}', '\u{2029}']) {
        return raw.to_owned();
    }
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Collapses whitespace into single spaces and shortens `raw` to at most `max_chars` Unicode
/// scalar values, preferring a word boundary and appending `'…'` when shortened.
pub fn truncate_title_seed(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if max_chars == 0 || collapsed.is_empty() {
        return String::new();
    }
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    if max_chars == 1 {
        return "…".to_owned();
    }
    let limit = max_chars - 1;
    let cut_byte = collapsed
        .char_indices()
        .nth(limit)
        .map_or(collapsed.len(), |(idx, _)| idx);
    let prefix = &collapsed[..cut_byte];
    let next_is_space = collapsed[cut_byte..]
        .chars()
        .next()
        .is_some_and(char::is_whitespace);
    let chosen = if next_is_space {
        prefix
    } else if let Some(last_space) = prefix.rfind(char::is_whitespace)
        && prefix[..last_space].chars().count() >= limit / 2
    {
        &prefix[..last_space]
    } else {
        prefix
    };
    let trimmed = chosen.trim_end();
    if trimmed.is_empty() {
        return collapsed.chars().take(max_chars).collect();
    }
    format!("{trimmed}…")
}

/// Whether `path` is a raster image file that should be fetched through the server's
/// `assets.createUrl` binary preview endpoint rather than UTF-8 `projects.readFile`.
pub fn is_previewable_image_path(path: &str) -> bool {
    let clean = path.split(['?', '#']).next().unwrap_or(path);
    let Some((_, ext)) = clean.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "jfif" | "gif" | "webp" | "bmp" | "ico" | "apng" | "tif" | "tiff"
    )
}

/// Formats an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS...Z`) into a compact relative age
/// (`now`, `4m`, `2h`, `3d`, `2w`, or `Dec 18`) using a caller-supplied `now_secs` so tight loops
/// avoid redundant `SystemTime::now()` syscalls.
pub fn format_relative_time_at(iso: &str, now_secs: i64) -> String {
    let Some(ts_secs) = parse_iso8601_utc_secs(iso) else {
        return String::new();
    };
    let diff = (now_secs - ts_secs).max(0);
    if diff < 60 {
        "now".to_owned()
    } else if diff < 3600 {
        format!("{}m", diff / 60)
    } else if diff < 86_400 {
        format!("{}h", diff / 3600)
    } else if diff < 86_400 * 14 {
        format!("{}d", diff / 86_400)
    } else if diff < 86_400 * 60 {
        format!("{}w", diff / (86_400 * 7))
    } else {
        iso.get(..10).map(format_day_short).unwrap_or_default()
    }
}

/// Formats an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS...Z`) into a compact relative age
/// (`now`, `4m`, `2h`, `3d`, `2w`, or `Dec 18`) matching T3 Code's sidebar cards.
pub fn format_relative_time(iso: &str) -> String {
    format_relative_time_at(iso, epoch_secs_now())
}

#[inline]
fn parse_2_digits(bytes: &[u8], idx: usize) -> Option<u32> {
    let a = bytes[idx].wrapping_sub(b'0');
    let b = bytes[idx + 1].wrapping_sub(b'0');
    (a <= 9 && b <= 9).then(|| u32::from(a) * 10 + u32::from(b))
}

#[inline]
fn parse_4_digits(bytes: &[u8], idx: usize) -> Option<i32> {
    let hi = parse_2_digits(bytes, idx)?;
    let lo = parse_2_digits(bytes, idx + 2)?;
    Some((hi * 100 + lo) as i32)
}

pub fn parse_iso8601_utc_secs(iso: &str) -> Option<i64> {
    let bytes = iso.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let y = parse_4_digits(bytes, 0)?;
    let m = parse_2_digits(bytes, 5)?;
    let d = parse_2_digits(bytes, 8)?;
    let hh = i64::from(parse_2_digits(bytes, 11)?);
    let mm = i64::from(parse_2_digits(bytes, 14)?);
    let ss = i64::from(parse_2_digits(bytes, 17)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let days = days_from_civil(y, m, d);
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

/// Parses an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS(.mmm)?Z`) into epoch milliseconds.
pub fn parse_iso8601_utc_ms(iso: &str) -> Option<i64> {
    let secs = parse_iso8601_utc_secs(iso)?;
    let bytes = iso.as_bytes();
    let mut millis: i64 = 0;
    if bytes.get(19) == Some(&b'.') {
        let mut mul = 100i64;
        for &b in &bytes[20..] {
            let d = b.wrapping_sub(b'0');
            if d > 9 {
                break;
            }
            if mul > 0 {
                millis += i64::from(d) * mul;
                mul /= 10;
            }
        }
    }
    Some(secs * 1000 + millis)
}

/// Formats a duration in seconds as `6m 9s`, `42s`, or `1h 4m` matching `WorkingTimer` in T3 Code.
pub fn format_work_duration(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        let mins = s / 60;
        let rem = s % 60;
        if rem == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {rem}s")
        }
    } else if s >= 86_400 {
        let days = s / 86_400;
        let hrs = (s % 86_400) / 3600;
        if hrs == 0 {
            format!("{days}d")
        } else {
            format!("{days}d {hrs}h")
        }
    } else {
        let hrs = s / 3600;
        let mins = (s % 3600) / 60;
        if mins == 0 {
            format!("{hrs}h")
        } else {
            format!("{hrs}h {mins}m")
        }
    }
}

/// Formats a subagent's elapsed duration with zero-padded sub-units matching Electron's
/// `AgentElapsed.tsx` (`42s`, `5m 52s`, `1h 04m`).
pub fn format_subagent_elapsed(secs: i64) -> String {
    let s = secs.max(0);
    let mins = s / 60;
    if mins == 0 {
        return format!("{s}s");
    }
    let hrs = mins / 60;
    if hrs == 0 {
        return format!("{mins}m {:02}s", s % 60);
    }
    format!("{hrs}h {:02}m", mins % 60)
}

/// Cleans a subagent's display title matching Electron's `formatSubagentDisplayTitle`:
/// collapses newlines/whitespace and strips redundant leading `Subagent:` prefixes.
pub fn format_subagent_display_title(raw: &str) -> String {
    let collapsed = collapse_single_line(raw);
    let trimmed = collapsed
        .strip_prefix("Subagent:")
        .or_else(|| collapsed.strip_prefix("subagent:"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&collapsed);
    if trimmed.is_empty() {
        "Subagent".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Collapses all whitespace runs (including `\r`, `\n`, `\t`) into single ASCII spaces so
/// single-line truncated Rune labels (`El::truncate`) never break onto multiple lines on explicit
/// newlines (matching HTML/CSS `white-space: nowrap` in Electron).
pub fn collapse_single_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(256));
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

pub const MAX_IMAGE_ATTACHMENT_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_FILE_ATTACHMENT_BYTES: u64 = 50 * 1024 * 1024;

pub fn is_supported_image_mime(mime: &str) -> bool {
    matches!(
        mime.to_ascii_lowercase().as_str(),
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

pub fn infer_mime_type_for_name(name: &str) -> &'static str {
    let ext = name
        .rsplit('.')
        .next()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "md" | "markdown" => "text/markdown",
        "txt" | "log" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" | "cjs" => "text/javascript",
        "ts" | "tsx" | "mts" => "text/typescript",
        "rs" => "text/x-rust",
        "py" => "text/x-python",
        "toml" => "application/toml",
        "yaml" | "yml" => "application/yaml",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

pub fn format_byte_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", (bytes + 512) / 1024)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub fn epoch_secs_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn epoch_ms_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Howard Hinnant's civil-from-days algorithm: days since 1970-01-01 -> (year, month 1..=12, day 1..=31).
pub fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + i64::from(m <= 2)) as i32;
    (year, m as u32, d as u32)
}

/// Howard Hinnant's days-from-civil algorithm: (year, month 1..=12, day 1..=31) -> days since 1970-01-01.
pub fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

pub fn format_day_from_days(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn parse_day_to_days(day: &str) -> Option<i64> {
    let mut parts = day.trim().split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

pub fn iso8601_utc_from_epoch_secs(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

pub fn iso8601_utc_from_epoch_ms(ms: i64) -> String {
    let seconds = iso8601_utc_from_epoch_secs(ms.div_euclid(1000));
    format!("{}.{:03}Z", seconds.trim_end_matches('Z'), ms.rem_euclid(1000))
}

pub fn now_iso8601_utc() -> String {
    iso8601_utc_from_epoch_secs(epoch_secs_now())
}

pub fn local_iana_timezone() -> &'static str {
    static TZ: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TZ.get_or_init(|| {
        if let Ok(env_tz) = std::env::var("TZ") {
            let trimmed = env_tz.trim().trim_start_matches(':');
            if !trimmed.is_empty() && trimmed.contains('/') {
                return trimmed.to_owned();
            }
        }
        if let Ok(target) = std::fs::read_link("/etc/localtime")
            && let Some(path) = target.to_str()
            && let Some(idx) = path.find("zoneinfo/")
        {
            let zone = &path[idx + "zoneinfo/".len()..];
            if !zone.is_empty() {
                return zone.to_owned();
            }
        }
        "UTC".to_owned()
    })
}

pub fn local_utc_offset_secs() -> i64 {
    static OFFSET: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *OFFSET.get_or_init(|| i64::from(jiff::Zoned::now().offset().seconds()))
}

/// Longest selectable Usage window, including the current local day.
pub const USAGE_HISTORY_DAYS: u32 = 90;

pub fn usage_start_day(now: &jiff::Zoned, days: u32) -> jiff::civil::Date {
    use jiff::ToSpan;
    now.date().saturating_sub(i64::from(days.saturating_sub(1)).days())
}

pub fn usage_window_bounds(days: u32, hourly: bool) -> UsageWindowBounds {
    let now = jiff::Zoned::now();
    let tz = now.time_zone();
    let time_zone = tz.iana_name().unwrap_or_else(|| local_iana_timezone()).to_owned();
    if hourly {
        let until_utc = (now.timestamp().as_second() / 60) * 60;
        let since_utc = until_utc - 24 * 3600;
        let day = |secs| {
            let at = jiff::Timestamp::from_second(secs).unwrap_or(now.timestamp());
            tz.to_datetime(at).date().to_string()
        };
        return UsageWindowBounds {
            since_day: day(since_utc),
            until_day: day(until_utc),
            time_zone,
            resolution: "hour".to_owned(),
            since_time: Some(iso8601_utc_from_epoch_secs(since_utc)),
            until_time: Some(iso8601_utc_from_epoch_secs(until_utc)),
        };
    }
    UsageWindowBounds {
        since_day: usage_start_day(&now, days).to_string(),
        until_day: now.date().to_string(),
        time_zone,
        resolution: "day".to_owned(),
        since_time: None,
        until_time: None,
    }
}

pub fn enumerate_days(since_day: &str, until_day: &str) -> Vec<String> {
    let (Some(start), Some(end)) = (parse_day_to_days(since_day), parse_day_to_days(until_day))
    else {
        return Vec::new();
    };
    if end < start || end - start > 400 {
        return Vec::new();
    }
    (start..=end).map(format_day_from_days).collect()
}

pub fn enumerate_hour_starts(since_time: &str, until_time: &str) -> Vec<String> {
    let (Some(start), Some(end)) = (
        parse_iso8601_utc_secs(since_time),
        parse_iso8601_utc_secs(until_time),
    ) else {
        return Vec::new();
    };
    if end <= start || (end - start) > 7 * 86_400 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cursor = start;
    while cursor < end {
        out.push(iso8601_utc_from_epoch_secs(cursor));
        cursor += 3600;
    }
    out
}

pub fn format_day_short(day: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = day.trim().split('-');
    let _y = parts.next();
    let m = parts.next().and_then(|s| s.parse::<usize>().ok());
    let d = parts.next().and_then(|s| s.parse::<u32>().ok());
    if let (Some(m), Some(d)) = (m, d)
        && (1..=12).contains(&m)
    {
        return format!("{} {d}", MONTHS[m - 1]);
    }
    day.to_owned()
}

fn hour_12_ampm(hour24: i64) -> (i64, &'static str) {
    let suffix = if hour24 >= 12 { "PM" } else { "AM" };
    let hour12 = match hour24 % 12 {
        0 => 12,
        h => h,
    };
    (hour12, suffix)
}

pub fn format_hour_short(iso: &str, offset_secs: i64) -> String {
    let Some(secs) = parse_iso8601_utc_secs(iso) else {
        return iso.to_owned();
    };
    let local_rem = (secs + offset_secs).rem_euclid(86_400);
    let (hour12, suffix) = hour_12_ampm(local_rem / 3600);
    format!("{hour12} {suffix}")
}

/// `Dec 24, 9:05 AM` in this computer's time zone, or the text as given when it isn't a time.
pub fn format_day_and_time(iso: &str) -> String {
    match parse_iso8601_utc_secs(iso) {
        Some(secs) => format_day_and_time_at(secs, local_utc_offset_secs()),
        None => iso.to_owned(),
    }
}

pub(super) fn format_day_and_time_at(secs: i64, offset_secs: i64) -> String {
    let local = secs + offset_secs;
    let day = format_day_short(&format_day_from_days(local.div_euclid(86_400)));
    let of_day = local.rem_euclid(86_400);
    let (hour12, suffix) = hour_12_ampm(of_day / 3600);
    let minute = (of_day % 3600) / 60;
    format!("{day}, {hour12}:{minute:02} {suffix}")
}

pub fn format_resets_in(resets_at: &str) -> Option<String> {
    let secs = parse_iso8601_utc_secs(resets_at)? - epoch_secs_now();
    Some(match time_left(secs) {
        Some(left) => format!("Resets in {left}"),
        None => "Resets soon".to_owned(),
    })
}

/// "next in 2h 37m". It counts from now, so it is right in any time zone.
pub fn format_next_run_in(next_run_at: &str) -> Option<String> {
    let secs = parse_iso8601_utc_secs(next_run_at)? - epoch_secs_now();
    Some(match time_left(secs) {
        Some(left) => format!("next in {left}"),
        None => "due now".to_owned(),
    })
}

/// The two largest units, like "3d 4h", or `None` once the time has passed.
pub(super) fn time_left(secs: i64) -> Option<String> {
    if secs <= 0 {
        return None;
    }
    let mins = (secs + 59) / 60;
    let two = |big: i64, big_unit: &str, small: i64, small_unit: &str| match small {
        0 => format!("{big}{big_unit}"),
        _ => format!("{big}{big_unit} {small}{small_unit}"),
    };
    Some(match (mins / 60, mins % 60) {
        (0, m) => format!("{m}m"),
        (h, m) if h < 24 => two(h, "h", m, "m"),
        (h, _) => two(h / 24, "d", h % 24, "h"),
    })
}

pub fn format_snooze_wake_label(snoozed_until: &str) -> String {
    format_snooze_wake_label_at(snoozed_until, epoch_secs_now())
}

pub fn format_snooze_wake_label_at(snoozed_until: &str, now_secs: i64) -> String {
    let Some(target) = parse_iso8601_utc_secs(snoozed_until) else {
        return "Snoozed".to_owned();
    };
    let diff = target - now_secs;
    if diff <= 0 {
        return "Waking".to_owned();
    }
    let mins = (diff + 59) / 60;
    if mins < 60 {
        return format!("{mins}m");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours}h");
    }
    let days = (hours + 12) / 24;
    format!("{days}d")
}

pub fn tomorrow_9am_iso8601_utc() -> String {
    let offset = local_utc_offset_secs();
    let today_days = (epoch_secs_now() + offset).div_euclid(86_400);
    let tomorrow_local_9am = (today_days + 1) * 86_400 + 9 * 3600;
    iso8601_utc_from_epoch_secs(tomorrow_local_9am - offset)
}

pub fn middle_truncate(input: &str, max_chars: usize) -> String {
    let chars: Vec<char> = input.chars().collect();
    if chars.len() <= max_chars || max_chars < 6 {
        return input.to_owned();
    }
    let tail = (max_chars - 3) / 2;
    let head = max_chars - 3 - tail;
    let prefix: String = chars[..head].iter().collect();
    let suffix: String = chars[chars.len() - tail..].iter().collect();
    format!("{prefix}…{suffix}")
}

pub fn editor_display_label(editor_id: &str) -> &str {
    match editor_id {
        "zed" => "Zed",
        "cursor" => "Cursor",
        "vscode" => "VS Code",
        "vscode-insiders" => "VS Code Insiders",
        "vscodium" => "VSCodium",
        "antigravity" => "Antigravity",
        "kiro" => "Kiro",
        "trae" => "Trae",
        "windsurf" => "Windsurf",
        "idea" => "IntelliJ IDEA",
        "clion" => "CLion",
        "goland" => "GoLand",
        "pycharm" => "PyCharm",
        "webstorm" => "WebStorm",
        "rustrover" => "RustRover",
        "file-manager" => "Finder",
        other => other,
    }
}

/// Returns `true` when `candidate` is strictly newer than `current` under SemVer 2.0.0 ordering
/// (including `-nightly...` prerelease identifiers). Returns `false` if either string is malformed.
pub fn is_newer_semver(candidate: &str, current: &str) -> bool {
    struct ParsedSemver<'a> {
        core: (u64, u64, u64),
        pre: Option<&'a str>,
    }

    fn parse(raw: &str) -> Option<ParsedSemver<'_>> {
        let trimmed = raw.trim().trim_start_matches(['v', 'V']);
        let without_build = trimmed.split('+').next().unwrap_or(trimmed);
        let (core, pre) = match without_build.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p)),
            Some(_) => return None,
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(ParsedSemver {
            core: (major, minor, patch),
            pre,
        })
    }

    let (
        Some(ParsedSemver {
            core: cand_core,
            pre: cand_pre,
        }),
        Some(ParsedSemver {
            core: cur_core,
            pre: cur_pre,
        }),
    ) = (parse(candidate), parse(current))
    else {
        return false;
    };
    if cand_core != cur_core {
        return cand_core > cur_core;
    }
    match (cand_pre, cur_pre) {
        (None, Some(_)) => true,
        (Some(_), None) | (None, None) => false,
        (Some(a), Some(b)) => {
            let mut ai = a.split('.');
            let mut bi = b.split('.');
            loop {
                match (ai.next(), bi.next()) {
                    (Some(x), Some(y)) => {
                        if x == y {
                            continue;
                        }
                        let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
                            (Ok(xn), Ok(yn)) => xn.cmp(&yn),
                            (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                            (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                            (Err(_), Err(_)) => x.cmp(y),
                        };
                        return ord == std::cmp::Ordering::Greater;
                    }
                    (Some(_), None) => return true,
                    (None, Some(_)) | (None, None) => return false,
                }
            }
        }
    }
}

/// Percent-encodes a single URL path segment using RFC 3986 unreserved bytes
/// (`A-Z`, `a-z`, `0-9`, `-`, `_`, `.`, `~`) and uppercase `%XX` escapes.
pub fn percent_encode_path_segment(segment: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

/// Only allow http(s) URLs with a non-empty host (mirrors `secretRequestPageUrl`).
pub fn safe_external_url(raw: &str) -> Option<String> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return None;
    }
    Some(parsed.into())
}

pub fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.strip_suffix('.').unwrap_or(trimmed).eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Some(v6_str) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return v6_str.parse::<std::net::Ipv6Addr>().is_ok_and(|v6| {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        });
    }
    match trimmed.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => v4.is_loopback(),
        Ok(std::net::IpAddr::V6(v6)) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        Err(_) => false,
    }
}

/// Redacts bearer tokens, wsTickets, pairing codes, JSON secret fields, and raw JWTs from error
/// text before displaying or logging (case-insensitive).
pub fn redact_sensitive_text(input: &str) -> String {
    const MARKERS: &[&str] = &[
        "wsticket=",
        "dpop=",
        "subject_token=",
        "rotating_token_nonce=",
        "access_token=",
        "client_token=",
        "bearer_token=",
        "refresh_token=",
        "token=",
        "code=",
        "password=",
        "secret=",
        "api_key=",
        "apikey=",
        "bearer ",
        "dpop ",
        "authorization: ",
        "\"access_token\":\"",
        "\"access_token\": \"",
        "\"accesstoken\":\"",
        "\"accesstoken\": \"",
        "\"client_token\":\"",
        "\"client_token\": \"",
        "\"clienttoken\":\"",
        "\"clienttoken\": \"",
        "\"bearer_token\":\"",
        "\"bearer_token\": \"",
        "\"bearertoken\":\"",
        "\"bearertoken\": \"",
        "\"refresh_token\":\"",
        "\"refresh_token\": \"",
        "\"dpop_key_pkcs8\":\"",
        "\"dpop_key_pkcs8\": \"",
        "\"environment_credential\":\"",
        "\"environment_credential\": \"",
        "\"environmentcredential\":\"",
        "\"environmentcredential\": \"",
        "\"wsticket\":\"",
        "\"wsticket\": \"",
        "\"password\":\"",
        "\"password\": \"",
        "\"secret\":\"",
        "\"secret\": \"",
        "\"token\":\"",
        "\"token\": \"",
        "/api/assets/",
        "/api/attachments/upload/",
        "/api/webhooks/",
        "/webhooks/",
        "/hooks/",
    ];
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while cursor < input.len() {
        let lower_rest = &lower[cursor..];
        let next_marker = MARKERS
            .iter()
            .filter_map(|m| lower_rest.find(m).map(|pos| (pos, *m)))
            .min_by_key(|(pos, _)| *pos);
        let Some((rel_pos, marker)) = next_marker else {
            out.push_str(&input[cursor..]);
            break;
        };
        let mut end_of_prefix = cursor + rel_pos + marker.len();
        if marker == "authorization: " {
            let after_hdr = &lower[end_of_prefix..];
            for scheme in ["bearer ", "dpop ", "basic ", "token "] {
                if after_hdr.starts_with(scheme) {
                    end_of_prefix += scheme.len();
                    break;
                }
            }
        }
        out.push_str(&input[cursor..end_of_prefix]);
        out.push_str("[REDACTED]");
        let after = &input[end_of_prefix..];
        let stop_at_slash = matches!(
            marker,
            "/api/assets/" | "/api/attachments/upload/" | "/api/webhooks/" | "/webhooks/" | "/hooks/"
        );
        let skip = after
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(c, '&' | '"' | '\'' | ')' | '}' | ']' | ',' | ';')
                    || (stop_at_slash && matches!(c, '/' | '?' | '#'))
            })
            .unwrap_or(after.len());
        cursor = end_of_prefix + skip;
    }

    let out = redact_url_userinfo(&out);
    redact_raw_jwts(&out)
}

fn redact_url_userinfo(input: &str) -> String {
    if !input.contains("://") || !input.contains('@') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = input[cursor..].find("://") {
        let auth_start = cursor + rel + 3;
        out.push_str(&input[cursor..auth_start]);
        let rest = &input[auth_start..];
        let auth_end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\'' | ')' | '>'))
            .unwrap_or(rest.len());
        let authority = &rest[..auth_end];
        if let Some(at) = authority.rfind('@') {
            out.push_str("[REDACTED]@");
            out.push_str(&authority[at + 1..]);
        } else {
            out.push_str(authority);
        }
        cursor = auth_start + auth_end;
    }
    out.push_str(&input[cursor..]);
    out
}

fn is_jwt_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')
}

fn redact_raw_jwts(input: &str) -> String {
    if !input.contains("eyJ") {
        return input.to_owned();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"eyJ")
            && (i == 0 || !is_jwt_char(bytes[i - 1]))
        {
            let mut j = i;
            let mut dots = 0usize;
            let mut seg_lens = [0usize; 3];
            while j < bytes.len() {
                if bytes[j] == b'.' && dots < 2 && seg_lens[dots] >= 4 {
                    dots += 1;
                    j += 1;
                } else if is_jwt_char(bytes[j]) {
                    seg_lens[dots] += 1;
                    j += 1;
                } else {
                    break;
                }
            }
            if dots == 2 && seg_lens[0] >= 10 && seg_lens[1] >= 4 && seg_lens[2] >= 4 {
                out.push_str("[REDACTED]");
                i = j;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn language_for_path(path: &str) -> Option<&'static str> {
    let ext = path.rsplit('.').next()?.to_ascii_lowercase();
    match ext.as_str() {
        "rs" => Some("rust"),
        "ts" | "tsx" | "mts" | "cts" => Some("typescript"),
        "js" | "jsx" | "mjs" | "cjs" => Some("javascript"),
        "json" | "jsonc" => Some("json"),
        "toml" => Some("toml"),
        "yaml" | "yml" => Some("yaml"),
        "md" | "mdx" => Some("markdown"),
        "sh" | "bash" | "zsh" => Some("bash"),
        "py" => Some("python"),
        "go" => Some("go"),
        "css" | "scss" => Some("css"),
        "html" | "htm" => Some("html"),
        "sql" => Some("sql"),
        "c" | "h" => Some("c"),
        "cpp" | "cc" | "cxx" | "hpp" => Some("cpp"),
        "swift" => Some("swift"),
        "kt" | "kts" => Some("kotlin"),
        "java" => Some("java"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ApprovalOption;

    #[test]
    fn hidden_characters_are_written_out() {
        let clean = "cargo test\n\t--locked # é 日本 ⚠\u{FE0F} שלום";
        assert_eq!(sanitize_for_security_display(clean), (clean.to_owned(), false));
        assert_eq!(sanitize_for_security_display(""), (String::new(), false));
        assert_eq!(
            sanitize_for_security_display("rm \u{202E}gpj.exe\r\u{7}"),
            ("rm ⟨U+202E⟩gpj.exe⟨U+000D⟩⟨U+0007⟩".to_owned(), true)
        );
        assert_eq!(
            sanitize_for_security_display("a\u{E0041}b"),
            ("a⟨U+E0041⟩b".to_owned(), true)
        );
        for range in [
            '\u{0}'..='\u{8}',
            '\u{B}'..='\u{1F}',
            '\u{7F}'..='\u{9F}',
            '\u{AD}'..='\u{AD}',
            '\u{61C}'..='\u{61C}',
            '\u{200B}'..='\u{200F}',
            '\u{2028}'..='\u{202E}',
            '\u{2060}'..='\u{206F}',
            '\u{FEFF}'..='\u{FEFF}',
            '\u{E0000}'..='\u{E007F}',
        ] {
            for c in range {
                assert!(is_unsafe_display_char(c), "U+{:04X}", u32::from(c));
                let (shown, found) = sanitize_for_security_display(&format!("a{c}b"));
                assert!(found && !shown.contains(c), "U+{:04X}", u32::from(c));
            }
        }
    }

    #[test]
    fn approval_checks_cover_all_that_is_reviewed() {
        let option = ApprovalOption {
            decision: "accept".into(),
            label: "Run".into(),
            warning: None,
            scope: None,
        };
        let req = ApprovalRequestItem {
            id: "item".into(),
            request_id: "req".into(),
            request_kind: "command".into(),
            options: Some(vec![option.clone()]),
            prompt: "ls".into(),
            reason: Some("look".into()),
            status: "pending".into(),
        };
        let of = |change: &dyn Fn(&mut ApprovalRequestItem)| {
            let mut req = req.clone();
            change(&mut req);
            approval_revision_hash(&req)
        };
        assert!(!approval_has_hidden_chars(&req));
        let hides: [&dyn Fn(&mut ApprovalRequestItem); 4] = [
            &|r| r.prompt.push('\u{202E}'),
            &|r| r.reason = Some("\u{200B}".into()),
            &|r| r.options.as_mut().unwrap()[0].label.push('\u{2066}'),
            &|r| r.options.as_mut().unwrap()[0].warning = Some("\u{AD}".into()),
        ];
        for (i, hide) in hides.iter().enumerate() {
            let mut req = req.clone();
            hide(&mut req);
            assert!(approval_has_hidden_chars(&req), "hidden {i}");
        }

        let same = of(&|_| {});
        assert_eq!(same, approval_revision_hash(&req));
        assert_eq!(same, of(&|r| r.status = "waiting".into()), "not something the user reviews");
        let changes: [&dyn Fn(&mut ApprovalRequestItem); 8] = [
            &|r| r.request_id = "other".into(),
            &|r| r.request_kind = "file-read".into(),
            &|r| r.prompt = "ls -a".into(),
            &|r| r.reason = None,
            &|r| r.reason = Some("else".into()),
            &|r| r.options = None,
            &|r| r.options.as_mut().unwrap()[0].scope = Some("project".into()),
            &|r| r.options.as_mut().unwrap()[0].warning = Some("careful".into()),
        ];
        for (i, change) in changes.iter().enumerate() {
            assert_ne!(same, of(change), "change {i}");
        }
    }

    #[test]
    fn redacts_webhook_paths_and_url_userinfo_credentials() {
        let webhook = redact_sensitive_text(
            "POST https://studio.example.net/api/webhooks/whk_super_secret_9876/deliver failed",
        );
        assert!(!webhook.contains("whk_super_secret_9876"), "{webhook}");
        assert!(webhook.contains("/api/webhooks/[REDACTED]/deliver"), "{webhook}");

        let hook = redact_sensitive_text("Sent to https://hooks.internal/hooks/tok_abc123?ok=1");
        assert!(!hook.contains("tok_abc123"), "{hook}");
        assert!(hook.contains("/hooks/[REDACTED]?ok=1"), "{hook}");

        let userinfo = redact_sensitive_text("git fetch https://ci:ghp_secretpass@github.com/acme/r3");
        assert!(!userinfo.contains("ghp_secretpass"), "{userinfo}");
        assert!(userinfo.contains("https://[REDACTED]@github.com/acme/r3"), "{userinfo}");
    }
}
