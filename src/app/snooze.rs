#![forbid(unsafe_code)]

//! Snoozing until a time the user types.

use std::collections::HashSet;
use std::time::Duration;

use jiff::civil::{Date, Time, Weekday};
use jiff::{Span, ToSpan as _, Zoned};
use rune::{TextEdit, Tx};

use super::{ActiveModal, AppState};
use crate::protocol::iso8601_utc_from_epoch_secs;

pub const SNOOZE_INPUT_KEY: &str = "snooze-until-input";
const SNOOZE_WAKE_KEY: rune::WakeKey = rune::WakeKey::new(0x736e_6f6f_7a65_776b);
const MAX_SNOOZE_WAKE_DELAY_MS: i64 = 24 * 60 * 60 * 1000;

/// When a day is given without a time.
const MORNING: Time = jiff::civil::time(9, 0, 0, 0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnoozeTarget {
    Thread(String),
    Group(String),
    EnvThread {
        env_id: String,
        thread_id: String,
        advance_sheet: bool,
    },
}

/// The time being typed, and what it is for.
#[derive(Clone, Debug)]
pub struct CustomSnooze {
    pub target: SnoozeTarget,
    pub input: TextEdit,
}

/// Why what was typed isn't a time to wake at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnoozeError {
    Empty,
    Unknown,
    Past,
    TooFar,
}

impl SnoozeError {
    pub fn hint(self) -> &'static str {
        match self {
            Self::Empty | Self::Unknown => "Try 30m, 1h30m, 3d, 14:30, tomorrow 09:00 or fri 5pm",
            Self::Past => "That time has already passed",
            Self::TooFar => "Pick a time within the next five years",
        }
    }
}

/// When a thread snoozed for `text` wakes. It takes a while (`30m`, `1h30m`, `3d`), a time
/// (`14:30`, `5pm`: the next one), and a day with or without a time (`tomorrow 09:00`,
/// `fri 5pm`, `2026-12-25 09:00`). Times are the user's own.
pub fn parse_snooze_spec(text: &str, now: &Zoned) -> Result<Zoned, SnoozeError> {
    let text = text.trim().to_ascii_lowercase();
    if text.is_empty() {
        return Err(SnoozeError::Empty);
    }
    let at = match parse_span(&text) {
        Some(span) => now.checked_add(span?).map_err(|_| SnoozeError::TooFar)?,
        None => parse_wall_time(&text, now)?,
    };
    if at <= *now {
        return Err(SnoozeError::Past);
    }
    let latest = now.checked_add(5.years()).map_err(|_| SnoozeError::TooFar)?;
    if at > latest { Err(SnoozeError::TooFar) } else { Ok(at) }
}

/// `1h30m` or `in 3 days`. `None` when it isn't written as a while at all.
fn parse_span(text: &str) -> Option<Result<Span, SnoozeError>> {
    let mut rest = text.strip_prefix("in ").unwrap_or(text).trim();
    let mut span = Span::new();
    let mut units = [false; 4];
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit())?;
        let (number, tail) = rest.split_at(digits);
        let tail = tail.trim_start();
        let unit_len = tail.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(tail.len());
        let (unit, tail) = tail.split_at(unit_len);
        let which = match unit {
            "m" | "min" | "mins" | "minute" | "minutes" => 0,
            "h" | "hr" | "hrs" | "hour" | "hours" => 1,
            "d" | "day" | "days" => 2,
            "w" | "wk" | "week" | "weeks" => 3,
            _ => return None,
        };
        if std::mem::replace(&mut units[which], true) {
            return None;
        }
        let Ok(number) = number.parse::<i64>() else {
            // No digits, or more than fit.
            return (!number.is_empty()).then_some(Err(SnoozeError::TooFar));
        };
        span = match match which {
            0 => span.try_minutes(number),
            1 => span.try_hours(number),
            2 => span.try_days(number),
            _ => span.try_weeks(number),
        } {
            Ok(span) => span,
            Err(_) => return Some(Err(SnoozeError::TooFar)),
        };
        rest = tail.trim_start();
    }
    Some(Ok(span))
}

fn parse_wall_time(text: &str, now: &Zoned) -> Result<Zoned, SnoozeError> {
    let tz = now.time_zone();
    // Resolve a local wall time on `date`, preferring the earliest occurrence strictly after `now`
    // when a DST fallback makes the same clock time happen twice on that date.
    let at_for = |date: Date, time: Time, after: Option<&Zoned>| -> Result<Zoned, SnoozeError> {
        let amb = tz.to_ambiguous_zoned(date.to_datetime(time));
        if let Some(after) = after {
            let earlier = amb.clone().earlier().map_err(|_| SnoozeError::TooFar)?;
            if earlier > *after {
                return Ok(earlier);
            }
            let later = amb.later().map_err(|_| SnoozeError::TooFar)?;
            if later > *after {
                return Ok(later);
            }
            return Ok(later);
        }
        amb.compatible().map_err(|_| SnoozeError::TooFar)
    };
    let today = now.date();
    if let Some(time) = parse_time(text) {
        let next = at_for(today, time, Some(now))?;
        return if next > *now {
            Ok(next)
        } else {
            at_for(today.tomorrow().map_err(|_| SnoozeError::TooFar)?, time, None)
        };
    }
    let (day, time) = match text.split_once([' ', 't']).filter(|(day, _)| {
        day.starts_with(|c: char| c.is_ascii_digit())
    }) {
        // `2026-12-25T09:00` too.
        Some((day, time)) => (day, Some(time)),
        None => match text.split_once(' ') {
            Some((day, time)) => (day, Some(time)),
            None => (text, None),
        },
    };
    let time = match time.map(str::trim).map(|t| t.strip_prefix("at ").unwrap_or(t)) {
        None | Some("") => MORNING,
        Some(time) => parse_time(time).ok_or(SnoozeError::Unknown)?,
    };
    let date = match day {
        "today" => return at_for(today, time, Some(now)),
        "tomorrow" | "tmrw" | "tom" => today.tomorrow().map_err(|_| SnoozeError::TooFar)?,
        _ => match parse_weekday(day) {
            Some(weekday) => {
                let same_day = at_for(today, time, Some(now))?;
                if today.weekday() == weekday && same_day > *now {
                    return Ok(same_day);
                }
                today.nth_weekday(1, weekday).map_err(|_| SnoozeError::TooFar)?
            }
            None => day.parse::<Date>().map_err(|_| SnoozeError::Unknown)?,
        },
    };
    at_for(date, time, (date == today).then_some(now))
}

/// `14:30`, `9:05`, `5pm` or `5:30 pm`.
fn parse_time(text: &str) -> Option<Time> {
    let (clock, half) = match (text.strip_suffix("am"), text.strip_suffix("pm")) {
        (Some(clock), _) => (clock.trim_end(), Some(0)),
        (_, Some(clock)) => (clock.trim_end(), Some(12)),
        _ => (text, None),
    };
    let (hour, minute) = match clock.split_once(':') {
        Some((hour, minute)) if minute.len() == 2 => (hour, minute),
        None if half.is_some() => (clock, "0"),
        _ => return None,
    };
    if ![hour, minute].iter().all(|n| (1..=2).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let (hour, minute): (i8, i8) = (hour.parse().ok()?, minute.parse().ok()?);
    let hour = match half {
        Some(half) if (1..=12).contains(&hour) => hour % 12 + half,
        Some(_) => return None,
        None => hour,
    };
    Time::new(hour, minute, 0, 0).ok()
}

fn parse_weekday(text: &str) -> Option<Weekday> {
    const DAYS: [(&str, Weekday); 7] = [
        ("monday", Weekday::Monday),
        ("tuesday", Weekday::Tuesday),
        ("wednesday", Weekday::Wednesday),
        ("thursday", Weekday::Thursday),
        ("friday", Weekday::Friday),
        ("saturday", Weekday::Saturday),
        ("sunday", Weekday::Sunday),
    ];
    (text.len() >= 3).then(|| DAYS.iter().find(|(name, _)| name.starts_with(text)))?.map(|d| d.1)
}

/// "tomorrow at 9:00 AM", in the words the preview and the notice use.
pub fn describe_wake(at: &Zoned, now: &Zoned) -> String {
    let time = at.strftime("%-I:%M %p");
    let date = at.date();
    if date == now.date() {
        format!("today at {time}")
    } else if now.date().tomorrow().is_ok_and(|d| d == date) {
        format!("tomorrow at {time}")
    } else if at.year() == now.year() {
        format!("{} at {time}", at.strftime("%a, %b %-d"))
    } else {
        format!("{} at {time}", at.strftime("%a, %b %-d, %Y"))
    }
}

impl AppState {
    /// Asks how long to snooze a thread or a group for.
    pub fn open_custom_snooze(&mut self, target: SnoozeTarget) {
        let can = match &target {
            SnoozeTarget::Thread(id) => {
                let Some(thread) = self.thread_by_id(id) else { return };
                if let Some(reason) = Self::snooze_blocked_reason(thread) {
                    self.set_notice_banner(reason);
                    return;
                }
                self.can_snooze_thread(thread)
            }
            SnoozeTarget::Group(id) => self.group_member_ids(id).iter().any(|id| {
                self.thread_by_id(id).is_some_and(|t| self.can_snooze_thread(t))
            }),
            SnoozeTarget::EnvThread { env_id, thread_id, .. } => {
                let Some(thread) = self.thread_in_env(env_id, thread_id) else {
                    return;
                };
                if let Some(reason) = Self::snooze_blocked_reason(thread) {
                    self.set_notice_banner(reason);
                    return;
                }
                self.can_snooze_thread_in_env(env_id, thread)
            }
        };
        if !can {
            return;
        }
        // Asked from one of these, which the dialog takes the place of.
        self.close_group_menu();
        self.close_thread_context_menu();
        self.sidebar_snooze_menu_thread = None;
        self.master_feed.snooze_menu_target = None;
        self.master_feed.context_menu_target = None;
        self.open_modal(ActiveModal::CustomSnooze);
        let mut input = TextEdit::new("");
        input.focused = true;
        self.custom_snooze = Some(CustomSnooze { target, input });
    }

    /// The field of the dialog. It only draws while there is one.
    pub fn custom_snooze_input(&mut self) -> &mut TextEdit {
        &mut self
            .custom_snooze
            .get_or_insert_with(|| CustomSnooze {
                target: SnoozeTarget::Group(String::new()),
                input: TextEdit::new(""),
            })
            .input
    }

    pub fn group_name(&self, group_id: &str) -> Option<String> {
        self.resolve_group_by_id(group_id).map(|g| Self::group_label(&g).to_owned())
    }

    /// Snoozes for what is typed, unless that isn't a time to come.
    pub fn submit_custom_snooze(&mut self, tx: &mut Tx) {
        let Some(asked) = self.custom_snooze.as_ref() else { return };
        let spec = asked.input.text.trim().to_owned();
        if parse_snooze_spec(&spec, &Zoned::now()).is_err() {
            return;
        }
        let target = asked.target.clone();
        self.close_modals();
        self.snooze_for(&target, &spec);
        self.apply_pending_layout_effects(tx);
    }

    /// Snoozes for a time written as the user would.
    pub fn snooze_for(&mut self, target: &SnoozeTarget, spec: &str) {
        let now = Zoned::now();
        let Ok(at) = parse_snooze_spec(spec, &now) else {
            self.set_notice_banner("That time has passed. Pick another one.");
            return;
        };
        let until = iso8601_utc_from_epoch_secs(at.timestamp().as_second());
        let label = format!("until {}", describe_wake(&at, &now));
        match target {
            SnoozeTarget::Thread(id) => {
                self.snooze_thread(id, until, &label);
            }
            SnoozeTarget::Group(id) => {
                let mut ids = self.group_member_ids(id);
                ids.retain(|id| self.thread_by_id(id).is_some_and(|t| self.can_snooze_thread(t)));
                self.close_group_menu();
                for id in ids {
                    self.snooze_thread(&id, until.clone(), &label);
                }
            }
            SnoozeTarget::EnvThread {
                env_id,
                thread_id,
                advance_sheet,
            } => {
                if *advance_sheet {
                    self.snooze_and_advance_master_sheet(env_id, thread_id, until, &label);
                } else {
                    self.snooze_from_master(env_id, thread_id, until, &label);
                }
            }
        }
        self.last_custom_snooze = Some(spec.trim().to_owned());
    }

    /// Wakes snoozed threads on time across the focused server and all live pooled servers,
    /// scheduling a single `tx.wake_after_key` timer for the earliest upcoming wake time.
    pub fn poll_snooze_wakes(&mut self, tx: &mut Tx) -> bool {
        let now_ms = crate::protocol::epoch_ms_now();
        let (dirty, next_wake_ms) = self.check_snooze_wakes_at(now_ms);
        if dirty {
            // Ceil to whole seconds only if needed to clear any sub-second wake_ms that just fired.
            let wake_sec = now_ms.saturating_add(999).div_euclid(1000);
            self.last_working_tick_sec = self.last_working_tick_sec.max(wake_sec);
        }
        if let Some(wake_ms) = next_wake_ms {
            let delay_ms = (wake_ms - now_ms).clamp(1, MAX_SNOOZE_WAKE_DELAY_MS) as u64 + 25;
            tx.wake_after_key(SNOOZE_WAKE_KEY, Duration::from_millis(delay_ms));
        } else {
            tx.cancel_wake(SNOOZE_WAKE_KEY);
        }
        dirty
    }

    /// Evaluates snoozed threads across the focused server and all live pooled servers at `now_ms`.
    /// Returns `(dirty, earliest_future_wake_ms)`.
    pub(crate) fn check_snooze_wakes_at(&mut self, now_ms: i64) -> (bool, Option<i64>) {
        let mut next_wake_ms: Option<i64> = None;
        let mut newly_woken: Vec<(String, String, i64)> = Vec::new();
        let mut active_keys: HashSet<(String, String, i64)> = HashSet::new();

        let focused_env = super::master_feed::norm_env_id(&self.environment.environment_id);
        let mut scan = |env_id: &str, threads: &[crate::protocol::ThreadShell]| {
            for thr in threads {
                if thr.deleted_at.is_some()
                    || !thr.is_listed()
                    || thr.is_archived()
                    || thr.is_settled()
                {
                    continue;
                }
                let Some(until) = thr.snoozed_until.as_deref() else {
                    continue;
                };
                let Some(wake_ms) = crate::protocol::parse_iso8601_utc_ms(until) else {
                    continue;
                };
                if thr.is_snoozed_at(now_ms) {
                    next_wake_ms = Some(next_wake_ms.map_or(wake_ms, |cur| cur.min(wake_ms)));
                } else if let Some(woke_ms) = thr.snooze_woke_at_ms(now_ms) {
                    let key = (env_id.to_owned(), thr.id.clone(), woke_ms);
                    active_keys.insert(key.clone());
                    if !self.snooze_announced_wakes.contains(&key) {
                        newly_woken.push(key);
                    }
                }
            }
        };

        scan(&focused_env, self.threads.as_slice());
        for other in self.other_servers.list() {
            if other.reach != super::Reach::Live {
                continue;
            }
            let env = super::master_feed::norm_env_id(&other.id);
            scan(&env, &other.threads);
        }

        if !self.snooze_announced_wakes.is_empty() {
            self.snooze_announced_wakes.retain(|k| active_keys.contains(k));
        }

        if newly_woken.is_empty() {
            return (false, next_wake_ms);
        }

        for key in &newly_woken {
            self.snooze_announced_wakes.insert(key.clone());
        }
        self.snooze_wake_rev = self.snooze_wake_rev.wrapping_add(1);

        for (env_id, thread_id, woke_ms) in newly_woken {
            if self.is_master_on(&env_id, &thread_id) || self.draft_threads.contains(&thread_id) {
                continue;
            }
            let unseen = self
                .thread_in_env(&env_id, &thread_id)
                .is_some_and(|thr| {
                    self.unseen_snooze_wake_ms_in_env_at(&env_id, thr, now_ms)
                        .is_some()
                });
            if unseen {
                self.record_master_snooze_wake(&env_id, &thread_id, woke_ms);
            }
        }
        self.master_feed.bump();
        self.sync_dock_badge();
        (true, next_wake_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Zoned {
        "2026-12-24T15:10:20-05:00[America/New_York]".parse().unwrap()
    }

    fn wakes(text: &str) -> String {
        let at = parse_snooze_spec(text, &now()).unwrap_or_else(|e| panic!("{text}: {e:?}"));
        at.strftime("%Y-%m-%d %H:%M:%S").to_string()
    }

    #[test]
    fn a_while_counts_from_now() {
        assert_eq!(wakes("30m"), "2026-12-24 15:40:20");
        assert_eq!(wakes("2h"), "2026-12-24 17:10:20");
        assert_eq!(wakes("1h30m"), "2026-12-24 16:40:20");
        assert_eq!(wakes(" 1H 30 min "), "2026-12-24 16:40:20");
        assert_eq!(wakes("3d"), "2026-12-27 15:10:20");
        assert_eq!(wakes("in 2 weeks"), "2027-01-07 15:10:20");
        assert_eq!(wakes("1d12h"), "2026-12-26 03:10:20");
    }

    #[test]
    fn a_time_is_the_next_one() {
        assert_eq!(wakes("16:30"), "2026-12-24 16:30:00");
        assert_eq!(wakes("14:30"), "2026-12-25 14:30:00", "today's has passed");
        assert_eq!(wakes("5pm"), "2026-12-24 17:00:00");
        assert_eq!(wakes("12am"), "2026-12-25 00:00:00");
        assert_eq!(wakes("9:05 am"), "2026-12-25 09:05:00");
    }

    #[test]
    fn a_day_wakes_in_the_morning_unless_it_says_when() {
        assert_eq!(wakes("tomorrow"), "2026-12-25 09:00:00");
        assert_eq!(wakes("tomorrow 09:00"), "2026-12-25 09:00:00");
        assert_eq!(wakes("Tomorrow at 7pm"), "2026-12-25 19:00:00");
        assert_eq!(wakes("today 18:00"), "2026-12-24 18:00:00");
        assert_eq!(wakes("fri 5pm"), "2026-12-25 17:00:00");
        // It is a Thursday.
        assert_eq!(wakes("thu 16:00"), "2026-12-24 16:00:00");
        assert_eq!(wakes("thu"), "2026-12-31 09:00:00");
        assert_eq!(wakes("tue 10:00"), "2026-12-29 10:00:00");
        assert_eq!(wakes("2026-12-25 09:00"), "2026-12-25 09:00:00");
        assert_eq!(wakes("2026-12-25T09:00"), "2026-12-25 09:00:00");
        assert_eq!(wakes("2027-01-02"), "2027-01-02 09:00:00");
    }

    #[test]
    fn what_has_passed_or_means_nothing_is_no_time() {
        let error = |text| parse_snooze_spec(text, &now()).unwrap_err();
        for past in ["0m", "today 09:00", "2026-12-24 15:10", "2020-01-01 09:00"] {
            assert_eq!(error(past), SnoozeError::Past, "{past}");
        }
        for unknown in [
            "soon", "h", "5", "30x", "1h1h", "25:00", "9:5", "13pm", "0am", "tomorrow soon",
            "2026-02-30 09:00", "2026-13-01", "-5m", "t", "1.5h", "th 9:00", "14:30:20",
        ] {
            assert_eq!(error(unknown), SnoozeError::Unknown, "{unknown}");
        }
        assert_eq!(error("  "), SnoozeError::Empty);
        for far in ["900000d", "99999999999999999999h", "2050-01-01 09:00", "9999w"] {
            assert_eq!(error(far), SnoozeError::TooFar, "{far}");
        }
    }

    #[test]
    fn the_clock_changing_overnight_moves_no_wall_time() {
        let now: Zoned = "2026-03-07T12:00:00-05:00[America/New_York]".parse().unwrap();
        let at = parse_snooze_spec("tomorrow 09:00", &now).unwrap();
        assert_eq!(at.timestamp().to_string(), "2026-03-08T13:00:00Z");
        let at = parse_snooze_spec("1d", &now).unwrap();
        assert_eq!(at.strftime("%H:%M").to_string(), "12:00");
    }

    #[test]
    fn the_preview_names_near_days() {
        let say = |text| describe_wake(&parse_snooze_spec(text, &now()).unwrap(), &now());
        assert_eq!(say("16:30"), "today at 4:30 PM");
        assert_eq!(say("tomorrow"), "tomorrow at 9:00 AM");
        assert_eq!(say("2026-12-28 09:00"), "Mon, Dec 28 at 9:00 AM");
        assert_eq!(say("2027-01-02 09:00"), "Sat, Jan 2, 2027 at 9:00 AM");
    }
}
