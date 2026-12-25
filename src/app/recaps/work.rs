#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};

use jiff::{Timestamp, ToSpan, Zoned, civil::Date, tz::TimeZone};

use super::{AppState, RecapReport};
use crate::protocol::{Prompt, RunInterval, UsageWindowBounds, format_day_short};

const MAX_GAP_MS: i64 = 15 * 60 * 1000;

#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
pub struct WorkStats {
    pub prompts: usize,
    pub mobile: Option<usize>,
    pub words: usize,
    pub days: usize,
    pub streak: usize,
    pub human_ms: i64,
    pub agent_ms: i64,
}

impl WorkStats {
    pub fn ratio(self) -> Option<f64> {
        (self.human_ms > 0 && self.agent_ms > 0)
            .then_some(self.agent_ms as f64 / self.human_ms as f64)
    }

    fn add_prompt(&mut self, prompt: Prompt) {
        let prior = if self.prompts == 0 {
            Some(0)
        } else {
            self.mobile
        };
        self.mobile = prior
            .zip(prompt.mobile)
            .map(|(n, phone)| n + usize::from(phone));
        self.prompts += 1;
        self.words += prompt.words;
    }
}

pub struct WorkPeriod {
    pub label: String,
    pub stats: WorkStats,
    end_ms: i64,
}

#[derive(Default)]
pub struct UsageActivity {
    pub total: WorkStats,
    pub periods: Vec<WorkPeriod>,
    pub worktrees: usize,
}

impl UsageActivity {
    pub fn for_window(s: &AppState, bounds: &UsageWindowBounds) -> Option<Self> {
        let tz = TimeZone::get(&bounds.time_zone).ok()?;
        let hourly = bounds.resolution == "hour";
        let (start, end) = if hourly {
            let instant = |time: &str| {
                time.parse::<Timestamp>()
                    .ok()
                    .map(|t| t.to_zoned(tz.clone()))
            };
            (
                instant(bounds.since_time.as_deref()?)?,
                instant(bounds.until_time.as_deref()?)?,
            )
        } else {
            let first = bounds.since_day.parse::<Date>().ok()?;
            let last = bounds.until_day.parse::<Date>().ok()?;
            (
                first.to_zoned(tz.clone()).ok()?,
                last.checked_add(1.day()).ok()?.to_zoned(tz).ok()?,
            )
        };
        Some(Self::measure(s, start, end, hourly, None))
    }

    // Split intervals at period boundaries so a run or prompt gap spanning midnight
    // contributes to both days, while parallel agent runs still add independently.
    fn add_time(&mut self, mut start: i64, end: i64, human: bool) {
        let first = self.periods.partition_point(|p| p.end_ms <= start);
        for period in &mut self.periods[first..] {
            let next = end.min(period.end_ms);
            if human {
                period.stats.human_ms += next - start;
                self.total.human_ms += next - start;
            } else {
                period.stats.agent_ms += next - start;
                self.total.agent_ms += next - start;
            }
            if next == end {
                break;
            }
            start = next;
        }
    }

    fn measure(
        s: &AppState,
        start: Zoned,
        end: Zoned,
        hourly: bool,
        mut activity: Option<&mut HashMap<String, Timestamp>>,
    ) -> Self {
        let mut result = Self::default();
        let (lo, hi) = (
            start.timestamp().as_millisecond(),
            end.timestamp().as_millisecond(),
        );
        let tz = start.time_zone().clone();
        let mut cursor = start;
        while cursor < end {
            let label = if hourly {
                cursor.strftime("%-I:%M %p").to_string()
            } else {
                format_day_short(&cursor.date().to_string())
            };
            cursor = cursor.saturating_add(if hourly { 1.hour() } else { 1.day() });
            result.periods.push(WorkPeriod {
                label,
                end_ms: cursor.timestamp().as_millisecond().min(hi),
                stats: WorkStats::default(),
            });
        }

        let history = s
            .recent_activity
            .environments
            .get(&s.environment.environment_id);
        let mut prompts = HashMap::new();
        let mut runs = HashSet::new();
        let mut worktrees = HashSet::new();
        for thread in s
            .all_threads_iter()
            .filter(|t| t.is_listed() && !s.draft_threads.contains(&t.id))
        {
            let records = history.and_then(|h| h.get(&thread.id));
            let mut latest = None;
            if let Some(records) = records {
                for (id, prompt) in &records.prompts {
                    if (lo..hi).contains(&prompt.at_ms) {
                        prompts.insert(id, *prompt);
                        latest = latest.max(Some(prompt.at_ms));
                    }
                }
            }
            let mut count_run = |id: &str, interval: RunInterval| {
                let start = interval.start_ms.max(lo);
                let end = interval.end_ms.min(hi);
                if start < end && runs.insert(id.to_owned()) {
                    result.add_time(start, end, false);
                    latest = latest.max(Some(end - 1));
                }
            };
            if let Some(records) = records {
                for (id, interval) in &records.runs {
                    count_run(id, *interval);
                }
            }
            // A thread that was never opened can still have one dated run in the shell.
            // Ignore the local completion time the sidebar synthesizes when reconnecting.
            if let Some(id) = thread.latest_run_id.as_deref().filter(|id| !id.is_empty())
                && thread.status != "rolled_back"
                && !thread.is_working_or_waiting()
                && let Some(end) = thread.latest_run_completed_at.as_deref()
                && s.observed_completed_at.get(&thread.id).map(String::as_str) != Some(end)
                && let Some(interval) =
                    RunInterval::new(thread.latest_run_started_at.as_deref(), Some(end))
            {
                count_run(id, interval);
            }
            if let Some(map) = &mut activity {
                if let Some(at) = latest.and_then(|ms| Timestamp::from_millisecond(ms).ok()) {
                    map.insert(thread.id.clone(), at);
                }
            } else if let Some(path) = thread.worktree_path.as_deref().filter(|p| !p.is_empty())
                && (latest.is_some()
                    || super::activity_times(thread).any(|time| {
                        time.parse::<Timestamp>()
                            .is_ok_and(|t| (lo..hi).contains(&t.as_millisecond()))
                    }))
            {
                worktrees.insert(path);
            }
        }
        result.worktrees = worktrees.len();
        // Merge across threads before measuring gaps. A human minute counts only once.
        let mut prompts: Vec<_> = prompts.into_values().collect();
        prompts.sort_unstable_by_key(|p| p.at_ms);
        let mut previous = None;
        let mut last_day = None;
        let mut streak = 0;
        for prompt in prompts {
            let at = prompt.at_ms;
            let index = result.periods.partition_point(|p| p.end_ms <= at);
            result.periods[index].stats.add_prompt(prompt);
            result.total.add_prompt(prompt);
            if let Some(start) = previous
                && at - start <= MAX_GAP_MS
            {
                result.add_time(start, at, true);
            }
            previous = Some(at);
            if let Ok(at) = Timestamp::from_millisecond(at) {
                let day = tz.to_datetime(at).date();
                if last_day != Some(day) {
                    streak = if last_day == day.yesterday().ok() {
                        streak + 1
                    } else {
                        1
                    };
                    result.total.days += 1;
                    result.total.streak = result.total.streak.max(streak);
                    last_day = Some(day);
                }
            }
        }
        result
    }
}

impl RecapReport {
    pub fn measure_day(&mut self, s: &AppState) {
        let tz = self.now.time_zone();
        let (Ok(start), Ok(end)) = (
            self.first
                .at(super::MORNING, 0, 0, 0)
                .to_zoned(tz.clone()),
            self.first
                .saturating_add(1.day())
                .at(super::MORNING, 0, 0, 0)
                .to_zoned(tz.clone()),
        ) else {
            return;
        };
        self.week_activity.clear();
        let measured = UsageActivity::measure(s, start, end, true, Some(&mut self.week_activity));
        self.work = measured.total;
        self.hourly_work = measured.periods;
    }

    pub fn measure_week(&mut self, s: &AppState) {
        let tz = self.now.time_zone();
        let (Ok(start), Ok(end)) = (
            self.first.to_zoned(tz.clone()),
            self.last.saturating_add(1.day()).to_zoned(tz.clone()),
        ) else {
            return;
        };
        self.week_activity.clear();
        self.hourly_work.clear();
        let week = UsageActivity::measure(s, start, end, false, Some(&mut self.week_activity));
        self.work = week.total;
        self.days = week.periods.into_iter().map(|p| p.stats).collect();
    }
}
