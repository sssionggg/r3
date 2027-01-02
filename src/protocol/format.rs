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

/// Formats an ISO-8601 UTC timestamp into a natural relative phrase (`just now`, `5m ago`,
/// `3h ago`, `2d ago`), matching `@t3tools/client-runtime`'s `formatRelativeTimeLabel`.
/// Returns `None` when `iso` cannot be parsed.
pub fn format_relative_time_phrase_at(iso: &str, now_secs: i64) -> Option<String> {
    let ts_secs = parse_iso8601_utc_secs(iso)?;
    let mins = (now_secs - ts_secs).max(0) / 60;
    Some(if mins < 1 {
        "just now".to_owned()
    } else if mins < 60 {
        format!("{mins}m ago")
    } else if mins < 24 * 60 {
        format!("{}h ago", mins / 60)
    } else {
        format!("{}d ago", mins / (24 * 60))
    })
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

/// Sentinel timestamp used by T3 Code for an indefinite snooze (`INDEFINITE_SNOOZE_UNTIL`).
pub const INDEFINITE_SNOOZE_UNTIL: &str = "9999-12-31T23:59:59.000Z";

/// Returns `true` when `snoozed_until` represents an indefinite snooze (at or after
/// `INDEFINITE_SNOOZE_UNTIL`).
pub fn is_indefinite_snooze(snoozed_until: &str) -> bool {
    let Some(target) = parse_iso8601_utc_ms(snoozed_until) else {
        return false;
    };
    let Some(sentinel) = parse_iso8601_utc_ms(INDEFINITE_SNOOZE_UNTIL) else {
        return false;
    };
    target >= sentinel
}

pub fn format_snooze_wake_label_at(snoozed_until: &str, now_secs: i64) -> String {
    if is_indefinite_snooze(snoozed_until) {
        return "∞".to_owned();
    }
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
        "devin" => "Devin",
        "idea" => "IntelliJ IDEA",
        "aqua" => "Aqua",
        "clion" => "CLion",
        "datagrip" => "DataGrip",
        "dataspell" => "DataSpell",
        "goland" => "GoLand",
        "phpstorm" => "PhpStorm",
        "pycharm" => "PyCharm",
        "rider" => "Rider",
        "rubymine" => "RubyMine",
        "rustrover" => "RustRover",
        "webstorm" => "WebStorm",
        "file-manager" => "Finder",
        other => other,
    }
}

/// Editors that can open a remote workspace over SSH from the viewing machine
/// (mirrors `REMOTE_CAPABLE_EDITOR_IDS` in `packages/contracts/src/editor.ts`).
pub const REMOTE_CAPABLE_EDITOR_IDS: &[&str] = &[
    "zed",
    "cursor",
    "vscode",
    "vscode-insiders",
    "vscodium",
    "idea",
    "aqua",
    "clion",
    "datagrip",
    "dataspell",
    "goland",
    "phpstorm",
    "pycharm",
    "rider",
    "rubymine",
    "rustrover",
    "webstorm",
];

pub fn jetbrains_product_code(editor_id: &str) -> Option<&'static str> {
    match editor_id {
        "idea" => Some("IU"),
        "aqua" => Some("QA"),
        "clion" => Some("CL"),
        "datagrip" => Some("DB"),
        "dataspell" => Some("DS"),
        "goland" => Some("GO"),
        "phpstorm" => Some("PS"),
        "pycharm" => Some("PY"),
        "rider" => Some("RD"),
        "rubymine" => Some("RM"),
        "rustrover" => Some("RR"),
        "webstorm" => Some("WS"),
        _ => None,
    }
}

pub fn remote_scheme_for_editor(editor_id: &str) -> Option<&'static str> {
    match editor_id {
        "cursor" => Some("cursor"),
        "vscode" => Some("vscode"),
        "vscode-insiders" => Some("vscode-insiders"),
        "vscodium" => Some("vscodium"),
        "zed" => Some("zed"),
        _ if jetbrains_product_code(editor_id).is_some() => Some("jetbrains"),
        _ => None,
    }
}

fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let unreserved = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
        if unreserved {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Builds a local editor SSH deep link for opening a remote workspace or file
/// (mirrors `buildRemoteOpenUrl` in `packages/contracts/src/editor.ts`).
pub fn build_remote_open_url(
    editor_id: &str,
    host: &str,
    username: Option<&str>,
    absolute_path: &str,
    is_file: bool,
) -> Option<String> {
    let scheme = remote_scheme_for_editor(editor_id)?;
    let host = host.trim();
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let username = username.map(str::trim).filter(|u| !u.is_empty());
    if username.is_some_and(|u| u.chars().any(|c| c.is_whitespace() || c.is_control())) {
        return None;
    }
    if absolute_path.is_empty() || absolute_path.chars().any(char::is_control) {
        return None;
    }

    if let Some(code) = jetbrains_product_code(editor_id) {
        let posix_path = absolute_path.replace('\\', "/");
        let mut qs = url::form_urlencoded::Serializer::new(String::new());
        qs.append_pair("h", host);
        qs.append_pair("launchIde", "true");
        qs.append_pair("ideHint", code);
        qs.append_pair("projectHint", &posix_path);
        if let Some(user) = username {
            qs.append_pair("u", user);
        }
        let candidate = format!("{scheme}://gateway/ssh/environment?{}", qs.finish());
        return safe_remote_editor_url(&candidate);
    }

    let posix_path = absolute_path.replace('\\', "/");
    let rooted_path = if posix_path.starts_with('/') {
        posix_path
    } else {
        format!("/{posix_path}")
    };

    if editor_id == "zed" {
        // Zed embeds `[user@]host` directly in the path; reject embedded ports/colons.
        if host.contains(':') || username.is_some_and(|u| u.contains(':')) {
            return None;
        }
        // Zed roots paths on the system drive, so omit the Windows `C:` drive prefix.
        let bytes = absolute_path.as_bytes();
        let is_c_drive = bytes.len() >= 3
            && matches!(bytes[0], b'C' | b'c')
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/');
        let zed_path = if is_c_drive {
            &rooted_path[3..]
        } else {
            rooted_path.as_str()
        };
        let encoded_path = zed_path
            .split('/')
            .map(encode_uri_component)
            .collect::<Vec<_>>()
            .join("/");
        let zed_dest = match username {
            Some(user) => format!("{}@{}", encode_uri_component(user), encode_uri_component(host)),
            None => encode_uri_component(host),
        };
        let candidate = format!("{scheme}://ssh/{zed_dest}{encoded_path}");
        return safe_remote_editor_url(&candidate);
    }

    let encoded_path = rooted_path
        .split('/')
        .map(encode_uri_component)
        .collect::<Vec<_>>()
        .join("/");
    let plain_dest = match username {
        Some(user) => format!("{user}@{host}"),
        None => host.to_owned(),
    };
    // Remote-SSH splits the decoded authority on "+", so destinations containing "+" use
    // VS Code's hex-encoded JSON form.
    let destination = if plain_dest.contains('+') {
        let mut obj = serde_json::Map::new();
        obj.insert("hostName".to_owned(), serde_json::Value::String(host.to_owned()));
        if let Some(user) = username {
            obj.insert("user".to_owned(), serde_json::Value::String(user.to_owned()));
        }
        let encoded_json = serde_json::Value::Object(obj).to_string();
        let mut hex = String::with_capacity(encoded_json.len() * 2);
        for byte in encoded_json.as_bytes() {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
        }
        hex
    } else {
        plain_dest
    };
    let suffix = if is_file { ":1:1" } else { "?windowId=_blank" };
    let candidate = format!(
        "{scheme}://vscode-remote/ssh-remote+{}{encoded_path}{suffix}",
        encode_uri_component(&destination)
    );
    safe_remote_editor_url(&candidate)
}

fn posix_single_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn is_shell_bare_word(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b'-' | b':' | b'@')
        })
}

/// Builds a copyable `ssh` command that opens a login shell in the remote workspace directory.
pub fn build_ssh_cd_command(
    host: &str,
    username: Option<&str>,
    ssh_port: Option<u16>,
    cwd: &str,
) -> Option<String> {
    let host = host.trim();
    if host.is_empty()
        || host.starts_with('-')
        || host.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let username = username.map(str::trim).filter(|u| !u.is_empty());
    if username.is_some_and(|u| {
        u.starts_with('-') || u.chars().any(|c| c.is_whitespace() || c.is_control())
    }) {
        return None;
    }
    if cwd.is_empty() || cwd.chars().any(char::is_control) {
        return None;
    }
    let dest = match username {
        Some(user) => format!("{user}@{host}"),
        None => host.to_owned(),
    };
    let dest_arg = if is_shell_bare_word(&dest) {
        dest
    } else {
        posix_single_quote(&dest)
    };
    let cwd_arg = if is_shell_bare_word(cwd) {
        cwd.to_owned()
    } else {
        posix_single_quote(cwd)
    };
    let remote_cmd = format!("cd -- {cwd_arg} && exec \"${{SHELL:-/bin/sh}}\" -l");
    let mut parts = vec!["ssh".to_owned()];
    if let Some(port) = ssh_port.filter(|&p| p != 22 && p != 0) {
        parts.push("-p".to_owned());
        parts.push(port.to_string());
    }
    parts.push("-t".to_owned());
    parts.push("--".to_owned());
    parts.push(dest_arg);
    parts.push(posix_single_quote(&remote_cmd));
    Some(parts.join(" "))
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

/// Validates a local remote-editor SSH deep link before handing it to the OS URL launcher
/// (mirrors `isRemoteEditorUrl` in `apps/desktop/src/electron/ElectronShell.ts`).
pub fn safe_remote_editor_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let valid = match parsed.scheme() {
        "zed" => {
            if parsed.host_str() != Some("ssh") {
                false
            } else if let Some(rest) = parsed.path().strip_prefix('/')
                && let Some((authority, path_after)) = rest.split_once('/')
            {
                let _ = path_after;
                !authority.is_empty()
                    && !authority.contains(':')
                    && match authority.split_once('@') {
                        Some((user, host)) => {
                            !user.is_empty() && !host.is_empty() && !host.contains('@')
                        }
                        None => true,
                    }
            } else {
                false
            }
        }
        "jetbrains" => {
            parsed.host_str() == Some("gateway")
                && parsed.path() == "/ssh/environment"
                && parsed.query_pairs().any(|(k, v)| k == "h" && !v.is_empty())
        }
        "cursor" | "vscode" | "vscode-insiders" | "vscodium" => {
            parsed.host_str() == Some("vscode-remote")
                && parsed.path().starts_with("/ssh-remote+")
                && parsed.path().len() > "/ssh-remote+".len()
        }
        _ => false,
    };
    valid.then(|| parsed.into())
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
    let pre = redact_private_key_blocks(input);
    let input = pre.as_str();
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
    let out = redact_raw_jwts(&out);
    redact_prefixed_tokens(&out)
}

fn redact_private_key_blocks(input: &str) -> String {
    if !input.contains("PRIVATE KEY-----") {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = input[cursor..].find("-----BEGIN ") {
        let start = cursor + rel;
        let rest = &input[start..];
        let Some(hdr_end_rel) = rest.find("-----") else {
            break;
        };
        // Find the closing "-----" of the BEGIN header line.
        let after_begin = &rest[11..];
        let Some(close_hdr) = after_begin.find("-----") else {
            out.push_str(&input[cursor..start + 11]);
            cursor = start + 11;
            continue;
        };
        let label = &after_begin[..close_hdr];
        let _ = hdr_end_rel;
        if !label.ends_with("PRIVATE KEY") || label.contains('\n') || label.len() > 48 {
            out.push_str(&input[cursor..start + 11]);
            cursor = start + 11;
            continue;
        }
        out.push_str(&input[cursor..start]);
        out.push_str("[REDACTED]");
        let body_start = start + 11 + close_hdr + 5;
        let end_marker = format!("-----END {label}-----");
        if let Some(end_rel) = input[body_start..].find(&end_marker) {
            cursor = body_start + end_rel + end_marker.len();
        } else {
            // Truncated private key block: redact to end of input.
            return out;
        }
    }
    out.push_str(&input[cursor..]);
    out
}

fn is_token_body_char(b: u8, allow_hyphen: bool) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || (allow_hyphen && b == b'-')
}

fn is_token_left_boundary(bytes: &[u8], idx: usize) -> bool {
    idx == 0 || !(bytes[idx - 1].is_ascii_alphanumeric() || matches!(bytes[idx - 1], b'_' | b'-'))
}

fn redact_prefixed_tokens(input: &str) -> String {
    // Prefix rules: (prefix, min_suffix_len, allow_hyphen, exact_aws_key_id)
    const RULES: &[(&str, usize, bool, bool)] = &[
        ("github_pat_", 16, false, false),
        ("ghp_", 16, false, false),
        ("gho_", 16, false, false),
        ("ghu_", 16, false, false),
        ("ghs_", 16, false, false),
        ("ghr_", 16, false, false),
        ("sk-ant-", 12, true, false),
        ("sk-proj-", 12, true, false),
        ("sk-svcacct-", 12, true, false),
        ("sk-live-", 12, true, false),
        ("sk-test-", 12, true, false),
        ("sk-", 20, true, false),
        ("sk_live_", 16, false, false),
        ("rk_live_", 16, false, false),
        ("sk_test_", 16, false, false),
        ("rk_test_", 16, false, false),
        ("xoxb-", 10, true, false),
        ("xoxp-", 10, true, false),
        ("xoxa-", 10, true, false),
        ("xoxr-", 10, true, false),
        ("xoxs-", 10, true, false),
        ("xapp-", 10, true, false),
        ("AIza", 25, true, false),
        ("tskey-", 10, true, false),
        ("hf_", 20, false, false),
        ("AKIA", 16, false, true),
        ("ASIA", 16, false, true),
        ("AIDA", 16, false, true),
        ("AROA", 16, false, true),
    ];

    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let mut matched_end = None;
        if is_token_left_boundary(bytes, i) {
            for &(prefix, min_suffix, allow_hyphen, exact_aws) in RULES {
                if bytes[i..].starts_with(prefix.as_bytes()) {
                    let start = i + prefix.len();
                    let mut end = start;
                    if exact_aws {
                        while end < bytes.len()
                            && (bytes[end].is_ascii_uppercase() || bytes[end].is_ascii_digit())
                        {
                            end += 1;
                        }
                        let right_ok = end == bytes.len()
                            || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
                        if end - start == min_suffix && right_ok {
                            matched_end = Some(end);
                            break;
                        }
                    } else {
                        while end < bytes.len() && is_token_body_char(bytes[end], allow_hyphen) {
                            end += 1;
                        }
                        if end - start >= min_suffix {
                            matched_end = Some(end);
                            break;
                        }
                    }
                }
            }
        }
        if let Some(end) = matched_end {
            out.push_str("[REDACTED]");
            i = end;
        } else {
            let ch = input[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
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

const MAX_COMMAND_UNWRAP_DEPTH: usize = 6;
const MAX_COMMAND_STATEMENTS: usize = 64;

#[derive(Clone, Debug)]
struct ShellToken {
    text: String,
    quoted: bool,
    has_cmd_subst: bool,
    starts_with_redir: bool,
    standalone_redir: bool,
    /// Byte index in the source string right after this token ends.
    end_byte: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StatementSep {
    Newline,
    Semicolon,
    And,
    Or,
    Pipe,
    Background,
}

fn is_shell_ident(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_env_assignment_token(tok: &ShellToken) -> bool {
    if tok.quoted || tok.starts_with_redir {
        return false;
    }
    let Some((name, _)) = tok.text.split_once('=') else {
        return false;
    };
    is_shell_ident(name)
}

fn command_basename(raw: &str) -> &str {
    let trimmed = raw.trim().trim_matches(['"', '\'']);
    let stripped = trimmed
        .strip_prefix('&')
        .map(|rest| rest.trim().trim_matches(['"', '\'']))
        .unwrap_or(trimmed);
    stripped
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(stripped)
        .trim()
}

fn is_valid_program_name(prog: &str) -> bool {
    !prog.is_empty()
        && !prog.starts_with('-')
        && !prog.contains(['$', '`', '\n', '\r', '\t', ' '])
        && prog.chars().any(|c| c.is_ascii_alphanumeric())
}

fn is_skipped_shell_setup(lower: &str) -> bool {
    matches!(
        lower,
        "set"
            | "setopt"
            | "unset"
            | "unsetopt"
            | "shopt"
            | "cd"
            | "pushd"
            | "popd"
            | "set-location"
            | "push-location"
            | "pop-location"
            | "export"
            | "local"
            | "declare"
            | "typeset"
            | "readonly"
            | "alias"
            | "unalias"
            | "source"
            | "."
            | "umask"
            | "ulimit"
            | "trap"
            | "hash"
            | "rehash"
            | "true"
            | ":"
    )
}

fn is_control_flow_or_non_exec(lower: &str) -> bool {
    matches!(
        lower,
        "if" | "then"
            | "elif"
            | "else"
            | "fi"
            | "for"
            | "foreach"
            | "in"
            | "do"
            | "done"
            | "while"
            | "until"
            | "case"
            | "esac"
            | "select"
            | "function"
            | "coproc"
            | "break"
            | "continue"
            | "return"
            | "exit"
            | "eval"
            | "["
            | "[["
            | "test"
            | "false"
            | "shift"
            | "wait"
            | "read"
            | "readarray"
            | "mapfile"
            | "jobs"
            | "fg"
            | "bg"
            | "disown"
            | "getopts"
            | "let"
            | "times"
            | "suspend"
            | "logout"
            | "history"
            | "{"
            | "}"
            | "("
            | ")"
    )
}

fn scan_balanced_cmd_subst(s: &str, start: usize) -> usize {
    let bytes = s.as_bytes();
    let mut i = start;
    let mut depth = 1usize;
    let mut in_single = false;
    let mut in_double = false;
    while i < bytes.len() && depth > 0 {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
        } else if in_double {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
            i += 1;
        } else {
            match b {
                b'\\' if i + 1 < bytes.len() => i += 2,
                b'\'' => {
                    in_single = true;
                    i += 1;
                }
                b'"' => {
                    in_double = true;
                    i += 1;
                }
                b'(' => {
                    depth += 1;
                    i += 1;
                }
                b')' => {
                    depth -= 1;
                    i += 1;
                }
                _ => i += 1,
            }
        }
    }
    i
}

fn decode_ansi_c_quote(s: &str, start: usize) -> (String, usize) {
    let bytes = s.as_bytes();
    let mut i = start;
    let mut out = String::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' {
            i += 1;
            break;
        }
        if b == b'\\' && i + 1 < bytes.len() {
            i += 1;
            match bytes[i] {
                b'n' => {
                    out.push('\n');
                    i += 1;
                }
                b't' => {
                    out.push('\t');
                    i += 1;
                }
                b'r' => {
                    out.push('\r');
                    i += 1;
                }
                b'\\' => {
                    out.push('\\');
                    i += 1;
                }
                b'\'' => {
                    out.push('\'');
                    i += 1;
                }
                b'x' => {
                    i += 1;
                    let hex_start = i;
                    while i < bytes.len() && i - hex_start < 2 && bytes[i].is_ascii_hexdigit() {
                        i += 1;
                    }
                    if let Ok(val) = u8::from_str_radix(&s[hex_start..i], 16) {
                        out.push(char::from(val));
                    }
                }
                _ => {
                    let ch = s[i..].chars().next().unwrap();
                    out.push(ch);
                    i += ch.len_utf8();
                }
            }
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, i)
}

fn read_shell_word(s: &str, start: usize, windows_paths: bool) -> (ShellToken, usize) {
    let bytes = s.as_bytes();
    let mut i = start;
    let mut text = String::new();
    let mut quoted = false;
    let mut has_cmd_subst = false;

    while i < bytes.len() {
        let b = bytes[i];
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b';' | b'|' | b'&' | b'<' | b'>' | b'(' | b')')
        {
            // Keep PowerShell call operator `&"..."` / `&'...'` attached at word start.
            if b == b'&'
                && i == start
                && matches!(bytes.get(i + 1), Some(b'"' | b'\''))
            {
                text.push('&');
                i += 1;
                continue;
            }
            break;
        }
        match b {
            b'\'' => {
                quoted = true;
                i += 1;
                let q_start = i;
                while i < bytes.len() && bytes[i] != b'\'' {
                    i += 1;
                }
                text.push_str(&s[q_start..i]);
                if i < bytes.len() && bytes[i] == b'\'' {
                    i += 1;
                }
            }
            b'$' if bytes.get(i + 1) == Some(&b'\'') => {
                quoted = true;
                let (decoded, next) = decode_ansi_c_quote(s, i + 2);
                text.push_str(&decoded);
                i = next;
            }
            b'$' if bytes.get(i + 1) == Some(&b'(') => {
                has_cmd_subst = true;
                let end = scan_balanced_cmd_subst(s, i + 2);
                text.push_str(&s[i..end]);
                i = end;
            }
            b'`' => {
                has_cmd_subst = true;
                let q_start = i;
                i += 1;
                while i < bytes.len() && bytes[i] != b'`' {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                if i < bytes.len() {
                    i += 1;
                }
                text.push_str(&s[q_start..i]);
            }
            b'"' => {
                quoted = true;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\'
                        && !windows_paths
                        && let Some(&next_b) = bytes.get(i + 1)
                        && matches!(next_b, b'"' | b'\\' | b'$' | b'`' | b'\n')
                    {
                        if next_b != b'\n' {
                            text.push(char::from(next_b));
                        }
                        i += 2;
                        continue;
                    }
                    if (bytes[i] == b'$' && bytes.get(i + 1) == Some(&b'(')) || bytes[i] == b'`' {
                        has_cmd_subst = true;
                    }
                    let ch = s[i..].chars().next().unwrap();
                    text.push(ch);
                    i += ch.len_utf8();
                }
                if i < bytes.len() && bytes[i] == b'"' {
                    i += 1;
                }
            }
            b'\\' if !windows_paths => {
                if i + 1 < bytes.len() {
                    if bytes[i + 1] == b'\n' {
                        i += 2;
                    } else {
                        let ch = s[i + 1..].chars().next().unwrap();
                        text.push(ch);
                        i += 1 + ch.len_utf8();
                    }
                } else {
                    i += 1;
                }
            }
            _ => {
                let ch = s[i..].chars().next().unwrap();
                text.push(ch);
                i += ch.len_utf8();
            }
        }
    }

    (
        ShellToken {
            text,
            quoted,
            has_cmd_subst,
            starts_with_redir: false,
            standalone_redir: false,
            end_byte: i,
        },
        i,
    )
}

fn parse_shell_statements(
    command: &str,
    windows_paths: bool,
) -> Vec<(Vec<ShellToken>, Option<StatementSep>)> {
    let bytes = command.as_bytes();
    let mut i = 0usize;
    let mut statements = Vec::new();
    let mut cur: Vec<ShellToken> = Vec::new();
    let mut heredocs: Vec<(String, bool)> = Vec::new();

    while i < bytes.len() && statements.len() < MAX_COMMAND_STATEMENTS {
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let b = bytes[i];
        if b == b'\n' {
            i += 1;
            if !cur.is_empty() {
                statements.push((std::mem::take(&mut cur), Some(StatementSep::Newline)));
            }
            for (delim, strip_tabs) in heredocs.drain(..) {
                while i < bytes.len() {
                    let line_start = i;
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                    let line = command[line_start..i].trim_end_matches('\r');
                    if i < bytes.len() && bytes[i] == b'\n' {
                        i += 1;
                    }
                    let candidate = if strip_tabs {
                        line.trim_start_matches('\t')
                    } else {
                        line
                    };
                    if candidate == delim {
                        break;
                    }
                }
            }
            continue;
        }
        if b == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b';' {
            i += 1;
            if !cur.is_empty() {
                statements.push((std::mem::take(&mut cur), Some(StatementSep::Semicolon)));
            }
            continue;
        }
        if b == b'&' && bytes.get(i + 1) == Some(&b'&') {
            i += 2;
            if !cur.is_empty() {
                statements.push((std::mem::take(&mut cur), Some(StatementSep::And)));
            }
            continue;
        }
        if b == b'|' && bytes.get(i + 1) == Some(&b'|') {
            i += 2;
            if !cur.is_empty() {
                statements.push((std::mem::take(&mut cur), Some(StatementSep::Or)));
            }
            continue;
        }
        if b == b'|' {
            i += if bytes.get(i + 1) == Some(&b'&') { 2 } else { 1 };
            if !cur.is_empty() {
                statements.push((std::mem::take(&mut cur), Some(StatementSep::Pipe)));
            }
            continue;
        }
        if (b == b'(' || b == b'{') && cur.is_empty() {
            if b == b'{' && !matches!(bytes.get(i + 1), None | Some(b' ' | b'\t' | b'\r' | b'\n')) {
                // Ordinary word starting with `{`, not shell brace group.
            } else {
                i += 1;
                continue;
            }
        }
        if b == b')' {
            i += 1;
            if !cur.is_empty() {
                statements.push((std::mem::take(&mut cur), Some(StatementSep::Semicolon)));
            }
            continue;
        }
        if b == b'&' && !matches!(bytes.get(i + 1), Some(b'>' | b'"' | b'\'')) {
            i += 1;
            if !cur.is_empty() {
                statements.push((std::mem::take(&mut cur), Some(StatementSep::Background)));
            }
            continue;
        }

        // Check leading numeric fd + redirection (`2>&1`, `2>err`, `1>>log`, `>/dev/null`, `<<EOF`, `<<<word`, `&>out`).
        let redir_op_start = {
            let mut k = i;
            while k < bytes.len() && bytes[k].is_ascii_digit() {
                k += 1;
            }
            if k < bytes.len() && matches!(bytes[k], b'>' | b'<') {
                Some(k)
            } else if b == b'&' && bytes.get(i + 1) == Some(&b'>') {
                Some(i)
            } else {
                None
            }
        };
        if let Some(op_pos) = redir_op_start {
            let mut k = op_pos;
            if bytes[k] == b'&' && bytes.get(k + 1) == Some(&b'>') {
                k += 2;
                if bytes.get(k) == Some(&b'>') {
                    k += 1;
                }
            } else if bytes[k] == b'<' && bytes.get(k + 1) == Some(&b'<') {
                k += 2;
                if bytes.get(k) == Some(&b'<') {
                    // Here-string `<<<`
                    k += 1;
                } else {
                    // Heredoc `<<` or `<<-`
                    let strip_tabs = bytes.get(k) == Some(&b'-');
                    if strip_tabs {
                        k += 1;
                    }
                    while k < bytes.len() && matches!(bytes[k], b' ' | b'\t') {
                        k += 1;
                    }
                    let (delim_tok, next_i) = read_shell_word(command, k, windows_paths);
                    if !delim_tok.text.is_empty() {
                        heredocs.push((delim_tok.text, strip_tabs));
                    }
                    cur.push(ShellToken {
                        text: command[i..next_i].to_owned(),
                        quoted: false,
                        has_cmd_subst: false,
                        starts_with_redir: true,
                        standalone_redir: false,
                        end_byte: next_i,
                    });
                    i = next_i;
                    continue;
                }
            } else if bytes[k] == b'>' {
                k += 1;
                if matches!(bytes.get(k), Some(b'>' | b'&' | b'|')) {
                    k += 1;
                }
            } else {
                k += 1;
                if matches!(bytes.get(k), Some(b'&' | b'>')) {
                    k += 1;
                }
            }
            let attached = k < bytes.len()
                && !matches!(
                    bytes[k],
                    b' ' | b'\t' | b'\r' | b'\n' | b';' | b'|' | b'&' | b'<' | b'>' | b'(' | b')'
                );
            let end = if attached {
                let (_, next_i) = read_shell_word(command, k, windows_paths);
                next_i
            } else {
                k
            };
            cur.push(ShellToken {
                text: command[i..end].to_owned(),
                quoted: false,
                has_cmd_subst: false,
                starts_with_redir: true,
                standalone_redir: !attached,
                end_byte: end,
            });
            i = end;
            continue;
        }

        let (tok, next_i) = read_shell_word(command, i, windows_paths);
        if next_i == i {
            i += 1;
            continue;
        }
        cur.push(tok);
        i = next_i;
    }

    if !cur.is_empty() && statements.len() < MAX_COMMAND_STATEMENTS {
        statements.push((cur, None));
    }
    statements
}

fn next_non_redir_index(tokens: &[ShellToken], mut idx: usize) -> Option<usize> {
    while idx < tokens.len() {
        if tokens[idx].starts_with_redir {
            idx += if tokens[idx].standalone_redir { 2 } else { 1 };
            continue;
        }
        return Some(idx);
    }
    None
}

fn extract_posix_shell_script(
    shell: &str,
    tokens: &[ShellToken],
    start: usize,
) -> Option<Option<String>> {
    let mut idx = start;
    while let Some(pos) = next_non_redir_index(tokens, idx) {
        let tok = &tokens[pos];
        let s = tok.text.as_str();
        if s == "--" {
            return None;
        }
        if !s.starts_with('-') && !s.starts_with('+') {
            // Positional script file like `zsh script.sh -c '...'` -> shell executes script file.
            return None;
        }
        if s == "-c" || (shell == "fish" && s == "--command") {
            let script = next_non_redir_index(tokens, pos + 1)
                .map(|p| tokens[p].text.clone())
                .filter(|sc| !sc.trim().is_empty());
            return Some(script);
        }
        if let Some(rest) = s.strip_prefix("--command=") {
            return Some((!rest.trim().is_empty()).then(|| rest.to_owned()));
        }
        // Long flags that take a separate value argument.
        if (shell == "zsh" && s == "--emulate")
            || (shell == "fish" && matches!(s, "--init-command" | "--debug-output" | "--debug"))
            || (shell == "bash" && matches!(s, "--rcfile" | "--init-file"))
        {
            idx = next_non_redir_index(tokens, pos + 1).map_or(tokens.len(), |v| v + 1);
            continue;
        }
        if s.starts_with("--") {
            idx = pos + 1;
            continue;
        }
        // Short option cluster (e.g. `-lc`, `-euo`, `-c'git status'`, `-O`, `-C`).
        let chars: Vec<char> = s[1..].chars().collect();
        let mut ci = 0usize;
        let mut takes_next_arg = false;
        while ci < chars.len() {
            let ch = chars[ci];
            if ch == 'c' && s.starts_with('-') {
                let rest: String = chars[ci + 1..].iter().collect();
                if !rest.is_empty() {
                    return Some(Some(rest));
                }
                let script = next_non_redir_index(tokens, pos + 1)
                    .map(|p| tokens[p].text.clone())
                    .filter(|sc| !sc.trim().is_empty());
                return Some(script);
            }
            let opt_takes_value = ch == 'o'
                || (shell == "bash" && ch == 'O')
                || (shell == "fish" && matches!(ch, 'C' | 'd'));
            if opt_takes_value {
                if ci + 1 == chars.len() {
                    takes_next_arg = true;
                }
                break;
            }
            ci += 1;
        }
        idx = if takes_next_arg {
            next_non_redir_index(tokens, pos + 1).map_or(tokens.len(), |v| v + 1)
        } else {
            pos + 1
        };
    }
    None
}

fn extract_cmd_exe_payload(raw_command: &str, tokens: &[ShellToken], start: usize) -> Option<String> {
    let mut idx = start;
    while let Some(pos) = next_non_redir_index(tokens, idx) {
        let s = tokens[pos].text.as_str();
        let lower = s.to_ascii_lowercase();
        if lower == "/c" || lower == "/k" {
            let rest = raw_command.get(tokens[pos].end_byte..)?.trim();
            return Some(strip_cmd_outer_quotes(rest).to_owned());
        }
        if lower.starts_with("/c") || lower.starts_with("/k") {
            let after_flag = s.get(2..).unwrap_or("");
            let tail = raw_command.get(tokens[pos].end_byte..).unwrap_or("");
            let combined = format!("{after_flag}{tail}");
            return Some(strip_cmd_outer_quotes(combined.trim()).to_owned());
        }
        idx = pos + 1;
    }
    None
}

fn strip_cmd_outer_quotes(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

fn extract_powershell_script(tokens: &[ShellToken], start: usize) -> Option<Option<String>> {
    let mut idx = start;
    while let Some(pos) = next_non_redir_index(tokens, idx) {
        let lower = tokens[pos].text.to_ascii_lowercase();
        if matches!(lower.as_str(), "-c" | "-command" | "/c" | "/command") {
            let next_pos = next_non_redir_index(tokens, pos + 1)?;
            let arg = tokens[next_pos].text.trim();
            if arg == "-" || arg.is_empty() {
                return Some(None);
            }
            return Some(Some(arg.to_owned()));
        }
        if matches!(lower.as_str(), "-f" | "-file") {
            if let Some(next_pos) = next_non_redir_index(tokens, pos + 1)
                && tokens[next_pos].text.trim() == "-"
            {
                return Some(None);
            }
            return None;
        }
        if matches!(
            lower.as_str(),
            "-exec" | "-executionpolicy" | "-w" | "-windowstyle" | "-workingdirectory"
        ) {
            idx = next_non_redir_index(tokens, pos + 1).map_or(tokens.len(), |v| v + 1);
            continue;
        }
        idx = pos + 1;
    }
    None
}

fn is_nice_integer(s: &str) -> bool {
    let rest = s.strip_prefix(['+', '-']).unwrap_or(s);
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
}

fn unwrap_wrapper_command(prog_lower: &str, tokens: &[ShellToken], cmd_pos: usize) -> WrapperStep {
    match prog_lower {
        "env" => {
            let mut idx = cmd_pos + 1;
            while let Some(pos) = next_non_redir_index(tokens, idx) {
                let tok = &tokens[pos];
                let s = tok.text.as_str();
                if s == "--" {
                    return next_non_redir_index(tokens, pos + 1)
                        .map_or(WrapperStep::None, WrapperStep::NextIndex);
                }
                if matches!(s, "-u" | "-C" | "-S" | "--unset" | "--chdir" | "--split-string") {
                    idx = next_non_redir_index(tokens, pos + 1).map_or(tokens.len(), |v| v + 1);
                    continue;
                }
                if s.starts_with('-') {
                    idx = pos + 1;
                    continue;
                }
                if is_env_assignment_token(tok) {
                    if tok.has_cmd_subst {
                        return WrapperStep::None;
                    }
                    idx = pos + 1;
                    continue;
                }
                return WrapperStep::NextIndex(pos);
            }
            WrapperStep::None
        }
        "sudo" => {
            let mut idx = cmd_pos + 1;
            while let Some(pos) = next_non_redir_index(tokens, idx) {
                let tok = &tokens[pos];
                let s = tok.text.as_str();
                if s == "--" {
                    return next_non_redir_index(tokens, pos + 1)
                        .map_or(WrapperStep::None, WrapperStep::NextIndex);
                }
                if matches!(s, "-u" | "-g" | "-C" | "-p" | "-D" | "-h" | "-r" | "-t" | "-T") {
                    idx = next_non_redir_index(tokens, pos + 1).map_or(tokens.len(), |v| v + 1);
                    continue;
                }
                if s.starts_with('-') {
                    idx = pos + 1;
                    continue;
                }
                if is_env_assignment_token(tok) {
                    if tok.has_cmd_subst {
                        return WrapperStep::None;
                    }
                    idx = pos + 1;
                    continue;
                }
                if matches!(s, "[" | "[[" | "test" | "true") {
                    return WrapperStep::SkipStatement;
                }
                return WrapperStep::NextIndex(pos);
            }
            WrapperStep::SkipStatement
        }
        "timeout" | "gtimeout" => {
            let mut idx = cmd_pos + 1;
            let mut saw_duration = false;
            while let Some(pos) = next_non_redir_index(tokens, idx) {
                let s = tokens[pos].text.as_str();
                if !saw_duration {
                    if s == "--" {
                        idx = pos + 1;
                        continue;
                    }
                    if matches!(s, "-k" | "-s" | "--kill-after" | "--signal") {
                        idx = next_non_redir_index(tokens, pos + 1).map_or(tokens.len(), |v| v + 1);
                        continue;
                    }
                    if s.starts_with('-') {
                        idx = pos + 1;
                        continue;
                    }
                    saw_duration = true;
                    idx = pos + 1;
                    continue;
                }
                return WrapperStep::NextIndex(pos);
            }
            WrapperStep::None
        }
        "nice" => {
            let mut idx = cmd_pos + 1;
            while let Some(pos) = next_non_redir_index(tokens, idx) {
                let s = tokens[pos].text.as_str();
                if s == "--" {
                    return next_non_redir_index(tokens, pos + 1)
                        .map_or(WrapperStep::KeepSelf, WrapperStep::NextIndex);
                }
                if s == "-n" || s == "--adjustment" {
                    let Some(val_pos) = next_non_redir_index(tokens, pos + 1) else {
                        return WrapperStep::KeepSelf;
                    };
                    if !is_nice_integer(&tokens[val_pos].text) {
                        return WrapperStep::KeepSelf;
                    }
                    idx = val_pos + 1;
                    continue;
                }
                if let Some(rest) = s.strip_prefix("--adjustment=") {
                    if !is_nice_integer(rest) {
                        return WrapperStep::KeepSelf;
                    }
                    idx = pos + 1;
                    continue;
                }
                if let Some(rest) = s.strip_prefix('-')
                    && is_nice_integer(rest)
                {
                    idx = pos + 1;
                    continue;
                }
                return WrapperStep::NextIndex(pos);
            }
            WrapperStep::KeepSelf
        }
        "time" => {
            let mut idx = cmd_pos + 1;
            while let Some(pos) = next_non_redir_index(tokens, idx) {
                let s = tokens[pos].text.as_str();
                if s == "--" {
                    return next_non_redir_index(tokens, pos + 1)
                        .map_or(WrapperStep::None, WrapperStep::NextIndex);
                }
                if matches!(s, "-f" | "-o" | "--format" | "--output") {
                    idx = next_non_redir_index(tokens, pos + 1).map_or(tokens.len(), |v| v + 1);
                    continue;
                }
                if s.starts_with('-') {
                    idx = pos + 1;
                    continue;
                }
                return WrapperStep::NextIndex(pos);
            }
            WrapperStep::None
        }
        "nohup" | "builtin" => {
            let mut idx = cmd_pos + 1;
            while let Some(pos) = next_non_redir_index(tokens, idx) {
                if tokens[pos].text == "--" {
                    idx = pos + 1;
                    continue;
                }
                return WrapperStep::NextIndex(pos);
            }
            WrapperStep::None
        }
        "exec" => {
            let mut idx = cmd_pos + 1;
            while let Some(pos) = next_non_redir_index(tokens, idx) {
                let s = tokens[pos].text.as_str();
                if s == "--" {
                    return next_non_redir_index(tokens, pos + 1)
                        .map_or(WrapperStep::None, WrapperStep::NextIndex);
                }
                if s == "-a" {
                    idx = next_non_redir_index(tokens, pos + 1).map_or(tokens.len(), |v| v + 1);
                    continue;
                }
                if s.starts_with('-') {
                    idx = pos + 1;
                    continue;
                }
                return WrapperStep::NextIndex(pos);
            }
            WrapperStep::None
        }
        "command" => {
            let mut idx = cmd_pos + 1;
            let mut is_lookup = false;
            while let Some(pos) = next_non_redir_index(tokens, idx) {
                let s = tokens[pos].text.as_str();
                if s == "--" {
                    return if is_lookup {
                        WrapperStep::SkipStatement
                    } else {
                        next_non_redir_index(tokens, pos + 1)
                            .map_or(WrapperStep::None, WrapperStep::NextIndex)
                    };
                }
                if let Some(flags) = s.strip_prefix('-')
                    && !flags.is_empty()
                    && flags.bytes().all(|b| matches!(b, b'p' | b'v' | b'V'))
                {
                    if flags.contains(['v', 'V']) {
                        is_lookup = true;
                    }
                    idx = pos + 1;
                    continue;
                }
                return if is_lookup {
                    WrapperStep::SkipStatement
                } else {
                    WrapperStep::NextIndex(pos)
                };
            }
            WrapperStep::None
        }
        "caffeinate" => {
            let mut idx = cmd_pos + 1;
            while let Some(pos) = next_non_redir_index(tokens, idx) {
                let s = tokens[pos].text.as_str();
                if matches!(s, "-t" | "-w") {
                    idx = next_non_redir_index(tokens, pos + 1).map_or(tokens.len(), |v| v + 1);
                    continue;
                }
                if s.starts_with('-') {
                    idx = pos + 1;
                    continue;
                }
                return WrapperStep::NextIndex(pos);
            }
            WrapperStep::KeepSelf
        }
        "stdbuf" | "ionice" => {
            let mut idx = cmd_pos + 1;
            while let Some(pos) = next_non_redir_index(tokens, idx) {
                let s = tokens[pos].text.as_str();
                if s == "--" {
                    return next_non_redir_index(tokens, pos + 1)
                        .map_or(WrapperStep::None, WrapperStep::NextIndex);
                }
                if matches!(s, "-i" | "-o" | "-e" | "-c" | "-n" | "-t" | "-p") {
                    idx = next_non_redir_index(tokens, pos + 1).map_or(tokens.len(), |v| v + 1);
                    continue;
                }
                if s.starts_with('-') {
                    idx = pos + 1;
                    continue;
                }
                return WrapperStep::NextIndex(pos);
            }
            WrapperStep::None
        }
        "script" => {
            let mut idx = cmd_pos + 1;
            let mut saw_typescript = false;
            while let Some(pos) = next_non_redir_index(tokens, idx) {
                let s = tokens[pos].text.as_str();
                if s == "--" {
                    return next_non_redir_index(tokens, pos + 1)
                        .map_or(WrapperStep::KeepSelf, WrapperStep::NextIndex);
                }
                if let Some(rest) = s.strip_prefix("--command=") {
                    return if rest.trim().is_empty() {
                        WrapperStep::None
                    } else {
                        WrapperStep::Recurse(rest.to_owned())
                    };
                }
                if s == "-c" || s == "--command" {
                    return next_non_redir_index(tokens, pos + 1)
                        .map_or(WrapperStep::None, |p| WrapperStep::Recurse(tokens[p].text.clone()));
                }
                if let Some(flags) = s.strip_prefix('-')
                    && !flags.starts_with('-')
                    && let Some(c_idx) = flags.find('c')
                {
                    let rest = &flags[c_idx + 1..];
                    if !rest.is_empty() {
                        return WrapperStep::Recurse(rest.to_owned());
                    }
                    return next_non_redir_index(tokens, pos + 1)
                        .map_or(WrapperStep::None, |p| WrapperStep::Recurse(tokens[p].text.clone()));
                }
                if s.starts_with('-') {
                    idx = pos + 1;
                    continue;
                }
                if !saw_typescript {
                    saw_typescript = true;
                    idx = pos + 1;
                    continue;
                }
                return WrapperStep::NextIndex(pos);
            }
            WrapperStep::KeepSelf
        }
        _ => WrapperStep::NotWrapper,
    }
}

enum WrapperStep {
    NotWrapper,
    NextIndex(usize),
    Recurse(String),
    SkipStatement,
    KeepSelf,
    None,
}

fn command_program_name_inner(command: &str, depth: usize, windows_paths: bool) -> Option<String> {
    if depth >= MAX_COMMAND_UNWRAP_DEPTH || command.trim().is_empty() {
        return None;
    }
    let statements = parse_shell_statements(command, windows_paths);
    let mut prev_sep: Option<StatementSep> = None;
    let mut prev_was_lookup_guard = false;

    for (stmt_idx, (tokens, sep)) in statements.iter().enumerate() {
        if prev_sep == Some(StatementSep::Pipe) {
            return None;
        }
        let mut idx = 0usize;
        let mut negated = false;
        let mut skip_statement = false;
        let mut this_is_lookup_guard = false;

        'stmt: while let Some(pos) = next_non_redir_index(tokens, idx) {
            let tok = &tokens[pos];
            if !tok.quoted && tok.text == "!" {
                negated = true;
                idx = pos + 1;
                continue;
            }
            if is_env_assignment_token(tok) {
                if tok.has_cmd_subst {
                    return None;
                }
                idx = pos + 1;
                continue;
            }
            if tok.has_cmd_subst {
                return None;
            }
            let prog = command_basename(&tok.text);
            if prog.is_empty() {
                return None;
            }
            let lower = prog.to_ascii_lowercase();
            if prev_was_lookup_guard
                && prev_sep == Some(StatementSep::Or)
                && matches!(lower.as_str(), "exit" | "return")
                && stmt_idx + 1 < statements.len()
            {
                skip_statement = true;
                break 'stmt;
            }
            if is_skipped_shell_setup(&lower) {
                if negated || tokens[pos + 1..].iter().any(|t| t.has_cmd_subst) {
                    return None;
                }
                skip_statement = true;
                break 'stmt;
            }
            if matches!(lower.as_str(), "type" | "which") {
                if negated || stmt_idx + 1 >= statements.len() {
                    return None;
                }
                skip_statement = true;
                this_is_lookup_guard = true;
                break 'stmt;
            }
            if is_control_flow_or_non_exec(&lower) {
                return None;
            }
            if matches!(
                lower.as_str(),
                "sh" | "bash" | "zsh" | "dash" | "ash" | "ksh" | "mksh" | "fish"
            ) && let Some(script_opt) = extract_posix_shell_script(&lower, tokens, pos + 1)
            {
                return script_opt
                    .and_then(|script| command_program_name_inner(&script, depth + 1, false));
            }
            if matches!(lower.as_str(), "cmd" | "cmd.exe")
                && let Some(script) = extract_cmd_exe_payload(command, tokens, pos + 1)
            {
                return command_program_name_inner(&script, depth + 1, true);
            }
            if matches!(
                lower.as_str(),
                "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe"
            ) && let Some(script_opt) = extract_powershell_script(tokens, pos + 1)
            {
                return script_opt
                    .and_then(|script| command_program_name_inner(&script, depth + 1, true));
            }
            match unwrap_wrapper_command(&lower, tokens, pos) {
                WrapperStep::NotWrapper => {}
                WrapperStep::NextIndex(next_pos) => {
                    idx = next_pos;
                    continue 'stmt;
                }
                WrapperStep::Recurse(script) => {
                    return command_program_name_inner(&script, depth + 1, windows_paths);
                }
                WrapperStep::SkipStatement => {
                    if negated || stmt_idx + 1 >= statements.len() {
                        return None;
                    }
                    skip_statement = true;
                    this_is_lookup_guard = lower == "command";
                    break 'stmt;
                }
                WrapperStep::KeepSelf => {
                    return is_valid_program_name(prog).then(|| prog.to_owned());
                }
                WrapperStep::None => return None,
            }
            return is_valid_program_name(prog).then(|| prog.to_owned());
        }

        if !skip_statement && tokens.iter().any(|t| !t.starts_with_redir && !is_env_assignment_token(t))
        {
            return None;
        }
        prev_sep = *sep;
        prev_was_lookup_guard = this_is_lookup_guard;
    }
    None
}

/// Extracts a concise program name (e.g. `"cargo"`, `"git"`, `"pytest"`) from a raw shell command,
/// unwrapping common shell/process launchers (`bash -lc`, `zsh -lc`, `env`, `sudo`, `timeout`) and
/// skipping setup boilerplate (`set -euo pipefail`, `cd ...`, `export ...`, comments, env vars).
/// Returns `None` when no clear program name can be identified (e.g. bare `set -euo pipefail` or
/// shell control flow like `if ...; then ...; fi`).
pub fn command_program_name(command: &str) -> Option<String> {
    let windows_paths = command.contains(":\\")
        || command.contains(".\\")
        || command.contains("\\Scripts\\")
        || command.contains("\\.bin\\");
    command_program_name_inner(command, 0, windows_paths)
}

/// Whether `text` is a generic placeholder title for a command execution rather than a meaningful
/// human summary.
pub fn is_generic_command_title(text: &str) -> bool {
    matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "" | "command"
            | "run command"
            | "ran command"
            | "running command"
            | "running a command"
            | "terminal"
            | "bash"
            | "shell"
            | "sh"
            | "zsh"
            | "powershell"
            | "cmd"
            | "execute"
            | "run_command"
            | "command_execution"
            | "monitor"
            | "running monitor"
            | "running a monitor"
    )
}

fn looks_like_cli_flag(tok: &str) -> bool {
    tok.strip_prefix("--")
        .or_else(|| tok.strip_prefix('-'))
        .is_some_and(|rest| {
            rest.as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
        })
}

/// Whether `text` contains shell syntax (multiline scripts, pipes/chains, redirections, CLI flags,
/// leading executable paths, or env assignments) rather than natural-language prose.
pub fn has_shell_command_syntax(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains(['\n', '\r']) {
        return true;
    }
    if trimmed.starts_with("#!")
        || trimmed.starts_with("# ")
        || trimmed.starts_with('/')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || trimmed.starts_with("~/")
        || trimmed.starts_with('\\')
    {
        return true;
    }
    if trimmed.contains("&&")
        || trimmed.contains("||")
        || trimmed.contains('|')
        || trimmed.contains("$(")
        || trimmed.contains('`')
        || trimmed.contains("<<")
        || trimmed.contains(">>")
        || trimmed.contains("2>&1")
        || trimmed.contains(">&")
        || trimmed.contains("&>")
        || trimmed.contains(">/")
        || trimmed.contains("</")
        || trimmed.ends_with('&')
    {
        return true;
    }
    for (idx, tok) in trimmed.split_whitespace().enumerate() {
        if looks_like_cli_flag(tok) || tok.contains('\\') {
            return true;
        }
        if let Some((name, val)) = tok.split_once('=')
            && !val.is_empty()
            && is_shell_ident(name)
            && (idx == 0
                || name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
        {
            return true;
        }
    }
    false
}

/// Whether `text` looks like a raw shell command (either containing shell syntax or starting with a
/// lowercase command invocation like `cargo test popovers` or `git status`).
pub fn looks_like_shell_command(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    has_shell_command_syntax(trimmed)
        || trimmed
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_lowercase)
}

fn matches_raw_command(candidate: &str, command: &str) -> bool {
    let cmd_trimmed = command.trim();
    if cmd_trimmed.is_empty() {
        return false;
    }
    let cand = collapse_single_line(candidate);
    if cand.is_empty() {
        return false;
    }
    if cand == collapse_single_line(cmd_trimmed) {
        return true;
    }
    cmd_trimmed
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .is_some_and(|first_line| cand == collapse_single_line(first_line))
}

fn usable_command_summary(candidate: Option<&str>, command: &str) -> Option<String> {
    let raw = candidate?.trim();
    if raw.is_empty()
        || is_generic_command_title(raw)
        || matches_raw_command(raw, command)
        || looks_like_shell_command(raw)
    {
        return None;
    }
    let collapsed = collapse_single_line(raw);
    if collapsed.is_empty() {
        None
    } else {
        Some(truncate_title_seed(&collapsed, 120))
    }
}

/// Produces a calm, scannable one-line activity summary for a command execution without leaking
/// exact shell commands (such as `set -euo pipefail` or chained `cargo clippy --locked ... && ...`).
///
/// Prefers a genuine human-readable `description` or `title` when available, otherwise summarizes
/// by extracted program name (`"Running cargo"` / `"Ran git"`) or falls back to
/// `"Running <fallback_noun>"` / `"Ran <fallback_noun>"`.
pub fn summarize_command_activity(
    description: Option<&str>,
    title: Option<&str>,
    command: &str,
    running: bool,
    fallback_noun: &str,
) -> String {
    if let Some(summary) =
        usable_command_summary(description, command).or_else(|| usable_command_summary(title, command))
    {
        if !running
            && let Some(rest) = summary.strip_prefix("Running ")
            && !rest.trim().is_empty()
        {
            return format!("Ran {rest}");
        }
        return summary;
    }

    let raw_cmd = if !command.trim().is_empty() {
        command
    } else {
        description
            .filter(|s| !s.trim().is_empty())
            .or_else(|| title.filter(|s| !s.trim().is_empty()))
            .unwrap_or("")
    };
    let verb = if running { "Running" } else { "Ran" };
    match command_program_name(raw_cmd) {
        Some(program) => format!("{verb} {program}"),
        None => format!("{verb} {fallback_noun}"),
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

    #[test]
    fn command_program_name_unwraps_shells_wrappers_and_setup() {
        for (cmd, expected) in [
            (
                "cargo clippy --locked --all-targets -- -D warnings && cargo clippy --locked --release -- -D warnings && RUNE_VERIFY_MEMO=panic cargo test --locked",
                Some("cargo"),
            ),
            (
                "set -euo pipefail\ngit pull origin main\ncargo build --release --locked",
                Some("git"),
            ),
            ("set -euo pipefail", None),
            ("bash -euo pipefail -c \"ls -la\"", Some("ls")),
            (
                "zsh -lc 'CI=1 env -u DEBUG sudo -u root pnpm test'",
                Some("pnpm"),
            ),
            (
                "/bin/zsh -lc 'git status\nsed -n '\"'1,20p' apps/web/src/components/DiffPanel.tsx\"",
                Some("git"),
            ),
            ("powershell -NoP -exec bypass -c \"git status\"", Some("git")),
            (
                "powershell -Command \".venv\\Scripts\\python.exe -m pytest\"",
                Some("python.exe"),
            ),
            ("cmd /c \"node_modules\\.bin\\vitest run\"", Some("vitest")),
            ("cmd /c\"npm test\"", Some("npm")),
            ("cmd.exe /s /Kgit status", Some("git")),
            (
                "cmd /s /c \"\"C:\\Program Files\\Git\\cmd\\git.exe\" status\"",
                Some("git.exe"),
            ),
            ("fish -C 'set -x CI 1' -c 'git status'", Some("git")),
            ("fish --command=", None),
            ("bash -O extglob -c 'git status'", Some("git")),
            ("zsh --emulate sh -c 'git status'", Some("git")),
            ("zsh script.sh -c 'git status'", Some("zsh")),
            ("pwsh -NoProfile -Command -", None),
            ("cd packages/client-runtime && cargo test", Some("cargo")),
            ("# first comment\n  # second comment\ngit status", Some("git")),
            ("source ~/.nvm/nvm.sh && nvm use", Some("nvm")),
            (
                "DIR=\"$(python3 -c 'import sys; print(sys.version)')\" && pnpm test",
                None,
            ),
            ("timeout 10s python3 script.py", Some("python3")),
            ("nice -n -5 python3 -c \"print(1)\"", Some("python3")),
            ("nice --adjustment=10 cargo test", Some("cargo")),
            ("nice -n invalid cargo", Some("nice")),
            ("/usr/bin/time -f \"%M KB\" -o time.txt cargo test", Some("cargo")),
            ("script -qec \"cd /app && pytest -q\" /dev/null", Some("pytest")),
            ("script -q -a /dev/null git status", Some("git")),
            ("! git diff --quiet", Some("git")),
            ("! true || npm test", None),
            ("command -v git", None),
            ("command -v pnpm >/dev/null && pnpm install", Some("pnpm")),
            (
                "command -V rg >/dev/null 2>&1 || exit 1; rg TODO",
                Some("rg"),
            ),
            ("if test -f Cargo.toml; then cargo test; fi", None),
            (">\"\" git status", Some("git")),
            ("command nohup 2>err git status", Some("git")),
            ("cd repo <<'EOF'\nbody\nEOF\ngit status", Some("git")),
            ("RUNE_VERIFY_MEMO=panic cargo test --locked", Some("cargo")),
            ("./target/release/r3 --version", Some("r3")),
        ] {
            assert_eq!(
                command_program_name(cmd).as_deref(),
                expected,
                "command: {cmd:?}"
            );
        }
    }

    #[test]
    fn summarize_command_activity_hides_raw_commands_and_keeps_human_labels() {
        assert_eq!(
            summarize_command_activity(
                None,
                None,
                "cargo clippy --locked --all-targets -- -D warnings && cargo test",
                true,
                "command",
            ),
            "Running cargo"
        );
        assert_eq!(
            summarize_command_activity(None, None, "set -euo pipefail", true, "command"),
            "Running command"
        );
        assert_eq!(
            summarize_command_activity(
                None,
                None,
                "set -euo pipefail\ngit pull origin main\ncargo build --release",
                true,
                "command",
            ),
            "Running git"
        );
        assert_eq!(
            summarize_command_activity(
                None,
                None,
                "set -euo pipefail\ngit pull origin main",
                false,
                "command",
            ),
            "Ran git"
        );
        assert_eq!(
            summarize_command_activity(
                Some("cargo test popovers"),
                None,
                "cargo test popovers",
                true,
                "command",
            ),
            "Running cargo"
        );
        assert_eq!(
            summarize_command_activity(
                Some("Run clippy and release tests"),
                None,
                "cargo clippy --locked --all-targets -- -D warnings",
                true,
                "command",
            ),
            "Run clippy and release tests"
        );
        assert_eq!(
            summarize_command_activity(
                Some("Build & test r3 for PR #4104"),
                None,
                "cargo build --release",
                true,
                "command",
            ),
            "Build & test r3 for PR #4104"
        );
        assert_eq!(
            summarize_command_activity(
                None,
                Some("Unit test execution"),
                "cargo test --locked",
                true,
                "command",
            ),
            "Unit test execution"
        );
        assert_eq!(
            summarize_command_activity(
                None,
                Some("Terminal"),
                "cargo build --release",
                true,
                "command",
            ),
            "Running cargo"
        );
        assert_eq!(
            summarize_command_activity(
                None,
                Some("Running cargo check"),
                "cargo check",
                false,
                "command",
            ),
            "Ran cargo check"
        );
        assert_eq!(
            summarize_command_activity(
                Some("while true; do sleep 5; done"),
                None,
                "",
                true,
                "monitor",
            ),
            "Running monitor"
        );
    }
}
