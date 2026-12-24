#![forbid(unsafe_code)]

use jiff::civil::Date;
use rune::{
    ClipboardImage, Color, El, Env, Runtime, Shape, TextStyle, canvas_with, col, el, row, text,
};

use super::super::{RecapThreadSummary, format_date_range};
use crate::app::{AppState, RecapReport, RecapUsage, ShareImage, WorkStats};
use crate::protocol::percent_encode_path_segment;
use crate::ui::theme::{count_label, group_digits};
use crate::ui::usage_view::{format_duration, format_ratio, format_tokens};

// 16:9, drawn at 2x for a 1600 × 900 image that X shows uncropped. A phone shows it at under half
// size, so keep text at 17 points or more.
const WIDTH: f32 = 800.0;
const HEIGHT: f32 = 450.0;

const EDGE: f32 = 24.0;
const LEFT: f32 = 58.0;
const TOP: f32 = 54.0;
const INNER_H: f32 = HEIGHT - 2.0 * TOP;
/// Where the stub tears off.
const TEAR: f32 = 616.0;

const ROWS: usize = 16;
const ROW_H: f32 = 19.6;
const COLUMN_W: f32 = 35.0;
const HOLE: f32 = 7.0;
const DAYS_H: f32 = 28.0;
const PUNCHES_W: f32 = 7.0 * COLUMN_W;

const HOUR_MS: i64 = 3_600_000;

// The renderer only receives dates and counts. Never capture the workspace window.
#[derive(Debug, PartialEq)]
pub(super) struct Week {
    first: Date,
    last: Date,
    threads: usize,
    projects: usize,
    started: usize,
    settled: usize,
    tokens: [u64; 7],
    sessions: u64,
    partial: bool,
    work: Option<WorkStats>,
    /// Human and agent time for each day, Monday first.
    time: [[i64; 2]; 7],
}

/// One reading of the week, ready to lay out.
struct Face {
    headline: String,
    caption: String,
    /// A color from the punched area, what it stands for, and how much.
    key: Vec<(Option<Color>, &'static str, String)>,
    /// What one hole is worth.
    unit: String,
    punches: Punches,
    stub: [(String, &'static str); 3],
}

/// Amounts in holes. A fraction becomes a smaller last hole.
#[derive(Clone, Copy)]
enum Punches {
    /// Agents above the day names, the human below them.
    Days { above: [f64; 7], below: [f64; 7] },
    /// A total with no days to put it under.
    Total(f64),
}

impl Week {
    pub(super) fn new(s: &AppState, report: &RecapReport) -> Self {
        let summary = RecapThreadSummary::of(s, report);
        let mut week = Self {
            first: report.first,
            last: report.last,
            threads: summary.total,
            projects: summary.projects.len(),
            started: summary.started,
            settled: summary.settled,
            tokens: [0; 7],
            sessions: 0,
            partial: false,
            work: report.share_time.then_some(report.work),
            time: [[0; 2]; 7],
        };
        if report.share_time {
            for (time, day) in week.time.iter_mut().zip(&report.days) {
                *time = [day.human_ms, day.agent_ms];
            }
        }
        if let RecapUsage::Ready(usage) = &report.usage {
            week.sessions = usage.distinct_sessions();
            week.partial = usage.has_missing_sources();
            for bucket in &usage.buckets {
                if let Ok(date) = bucket.day.parse::<Date>()
                    && (week.first..=week.last).contains(&date)
                {
                    week.tokens[date.weekday().to_monday_zero_offset() as usize] +=
                        bucket.totals.total_tokens();
                }
            }
        }
        week
    }

    pub(super) fn render(self) -> Option<ShareImage> {
        let mut rt = Runtime::new(
            self,
            |week, _| week.card(),
            (WIDTH, HEIGHT),
            Env::new(false, 2.0),
        );
        rt.frame(0.0);
        let preview = rt.capture_subtree_pixels("card").ok()?;
        let png = preview.with_rgba(ClipboardImage::from_rgba)??;
        Some(ShareImage {
            preview,
            png,
            message: None,
        })
    }

    fn face(&self) -> Face {
        if let Some(work) = self.work
            && let Some(ratio) = work.ratio()
        {
            self.hours(work, ratio)
        } else if self.tokens.iter().any(|n| *n > 0) {
            self.tokens()
        } else {
            self.threads()
        }
    }

    fn hours(&self, work: WorkStats, ratio: f64) -> Face {
        let (hole, unit) = time_unit(&self.time);
        let tokens = self.tokens.iter().sum::<u64>();
        Face {
            headline: format_ratio(ratio),
            caption: "as many agent hours\nas my own".into(),
            key: vec![
                (Some(field()), "Agents", format_duration(work.agent_ms)),
                (Some(violet()), "Me (est.)", format_duration(work.human_ms)),
            ],
            unit,
            punches: Punches::Days {
                above: self.time.map(|[_, agent]| agent as f64 / hole as f64),
                below: self.time.map(|[human, _]| human as f64 / hole as f64),
            },
            stub: [
                counted(work.prompts, "prompt", "prompts"),
                if tokens > 0 && !self.partial {
                    (format_tokens(tokens), "tokens")
                } else {
                    counted(work.words, "word sent", "words sent")
                },
                counted(work.days, "active day", "active days"),
            ],
        }
    }

    fn tokens(&self) -> Face {
        let peak = self.tokens.into_iter().max().unwrap_or(0);
        let busiest = self.tokens.iter().position(|n| *n == peak).unwrap_or(0);
        let days = self.tokens.iter().filter(|n| **n > 0).count();
        let hole = count_unit(peak, ROWS);
        Face {
            headline: format_tokens(self.tokens.iter().sum()),
            caption: match self.sessions {
                _ if self.partial => "tokens, with some\nusage missing".into(),
                0 => "tokens".into(),
                1 => "tokens in 1 session".into(),
                n => format!("tokens in {} sessions", group_digits(n)),
            },
            key: vec![(
                None,
                "Busiest day",
                self.first
                    .saturating_add(jiff::Span::new().days(busiest as i64))
                    .strftime("%A")
                    .to_string(),
            )],
            unit: match hole {
                1 => "1 token".into(),
                n => format!("{} tokens", round_amount(n)),
            },
            punches: Punches::Days {
                above: self.tokens.map(|n| n as f64 / hole as f64),
                below: [0.0; 7],
            },
            stub: [
                counted(self.threads, "thread", "threads"),
                counted(self.projects, "project", "projects"),
                counted(days, "active day", "active days"),
            ],
        }
    }

    fn threads(&self) -> Face {
        let hole = count_unit(self.threads as u64, ROWS * 7);
        let (headline, caption) = counted(self.threads, "thread", "threads");
        Face {
            headline,
            caption: caption.into(),
            key: Vec::new(),
            unit: match hole {
                1 => "1 thread".into(),
                n => format!("{} threads", round_amount(n)),
            },
            punches: Punches::Total(self.threads as f64 / hole as f64),
            stub: [
                (group_digits(self.started as u64), "started"),
                (group_digits(self.settled as u64), "settled"),
                counted(self.projects, "project", "projects"),
            ],
        }
    }

    fn card(&self) -> El {
        let face = self.face();
        let dates = format_date_range(self.first, self.last, true);
        let size = (268.0 / ems(&face.headline)).min(124.0);
        let story = col()
            .absolute(LEFT, TOP)
            .size(TEAR - LEFT - PUNCHES_W - 44.0, INNER_H)
            .child(
                label("My week in r3", 26.0, 700.0)
                    .color(paper_text())
                    .shrink_by(0.0),
            )
            .child(label(dates, 19.0, 500.0).color(muted()))
            .child(el().grow(1.0))
            .child(
                text(face.headline)
                    .font(
                        TextStyle::new(size, 800.0)
                            .tracking(-size * 0.045)
                            .lh(size * 0.98),
                    )
                    .color(paper_text())
                    .nowrap()
                    // Big figures carry space on their left. Line their ink up with the text.
                    .ml(-size * 0.045),
            )
            .children(
                face.caption
                    .lines()
                    .map(|line| label(line, 21.0, 500.0).color(paper_text())),
            )
            .child(el().grow(1.0))
            .children(face.key.into_iter().map(|(color, name, amount)| {
                row()
                    .w_full()
                    .pt(5.0)
                    .center_y()
                    .gap(9.0)
                    .children(color.map(|c| el().size(13.0, 13.0).radius(6.5).fill(c)))
                    .child(label(name, 19.0, 500.0).color(muted()))
                    .child(el().grow(1.0))
                    .child(label(amount, 19.0, 700.0).color(paper_text()))
            }));
        let mut stub = col()
            .absolute(TEAR + 28.0, TOP)
            .size(WIDTH - EDGE - TEAR - 40.0, INNER_H);
        for (amount, noun) in face.stub {
            let size = (112.0 / ems(&amount)).min(34.0);
            stub = stub.child(
                col()
                    .pb(17.0)
                    .child(
                        row()
                            .h(38.0)
                            .center_y()
                            .child(label(amount, size, 700.0).color(paper_text())),
                    )
                    .child(label(noun, 17.0, 500.0).color(muted())),
            );
        }
        let stub = stub
            .child(el().grow(1.0))
            .child(label("One dot is", 17.0, 500.0).color(muted()))
            .child(label(face.unit, 17.0, 700.0).color(paper_text()));
        el().key("card")
            .size(WIDTH, HEIGHT)
            .fill(field())
            .child(ticket())
            .child(story)
            .child(punched(face.punches))
            .child(stub)
    }

    /// Privacy-safe summary text for X / Twitter sharing (derived exclusively from aggregate
    /// `Week` counts so workspace names, project names, thread titles, and costs are never included).
    pub(super) fn tweet_text(&self) -> String {
        let range = format_date_range(self.first, self.last, true);
        let total_tokens = self.tokens.iter().sum::<u64>();
        if let Some(work) = self.work
            && let Some(ratio) = work.ratio()
        {
            let mut parts = vec![format!(
                "{} agent/human ({} agent vs {} human)",
                format_ratio(ratio),
                format_duration(work.agent_ms),
                format_duration(work.human_ms),
            )];
            if total_tokens > 0 && !self.partial {
                parts.push(format!("{} tokens", format_tokens(total_tokens)));
            }
            if self.sessions > 0 && !self.partial {
                parts.push(format!("{} sessions", group_digits(self.sessions)));
            }
            format!("My week in r3 ({range}): {}", parts.join(" · "))
        } else if total_tokens > 0 {
            let mut parts = vec![format!("{} tokens", format_tokens(total_tokens))];
            if self.sessions > 0 {
                parts.push(format!("{} sessions", group_digits(self.sessions)));
            }
            if self.threads > 0 {
                parts.push(format!("{} threads", group_digits(self.threads as u64)));
            }
            format!("My week in r3 ({range}): {}", parts.join(" · "))
        } else {
            format!(
                "My week in r3 ({range}): {} threads across {} projects",
                group_digits(self.threads as u64),
                group_digits(self.projects as u64),
            )
        }
    }

    pub(super) fn x_intent_url(&self) -> String {
        format!(
            "https://x.com/intent/tweet?text={}",
            percent_encode_path_segment(&self.tweet_text())
        )
    }
}

/// The agents' orange, deeper because it fills the frame. It lies behind the ticket, so every hole
/// shows it.
fn field() -> Color {
    Color::srgb(0xff7443)
}
/// Human time. The ticket has its own palette, so the app's chart colours can change without it.
fn violet() -> Color {
    Color::srgb(0xa096fe)
}
fn paper() -> Color {
    Color::srgb(0x18171d)
}
fn paper_text() -> Color {
    Color::srgb(0xf6f5f8)
}
fn muted() -> Color {
    Color::srgb(0xaaa7b4)
}

fn label(label: impl Into<String>, size: f32, weight: f32) -> El {
    text(label.into())
        .font(
            TextStyle::new(size, weight)
                .tracking(-size * 0.015)
                .lh(size * 1.32),
        )
        .nowrap()
}

fn counted(n: usize, one: &'static str, many: &'static str) -> (String, &'static str) {
    (group_digits(n as u64), if n == 1 { one } else { many })
}

/// Roughly how wide bold figures run, in multiples of their size.
fn ems(figures: &str) -> f32 {
    figures
        .chars()
        .map(|c| match c {
            '.' | ',' => 0.29,
            'M' => 0.88,
            _ => 0.64,
        })
        .sum()
}

/// The smallest round amount that keeps `peak` within `holes`.
fn count_unit(peak: u64, holes: usize) -> u64 {
    let mut decade = 1;
    loop {
        for step in [1, 2, 5] {
            if peak.div_ceil(decade * step) <= holes as u64 {
                return decade * step;
            }
        }
        decade *= 10;
    }
}

/// `500K` or `2M`, for the units [`count_unit`] picks.
fn round_amount(n: u64) -> String {
    [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "K")]
        .into_iter()
        .find(|(size, _)| n >= *size)
        .map_or_else(
            || n.to_string(),
            |(size, name)| format!("{}{name}", n / size),
        )
}

/// The shortest round stretch of time that fits the busiest days above and below the day names.
fn time_unit(days: &[[i64; 2]; 7]) -> (i64, String) {
    let peak = |who: usize| days.iter().map(|day| day[who]).max().unwrap_or(0);
    let fits = |unit: i64| {
        [0, 1]
            .map(|who| (peak(who) as u64).div_ceil(unit as u64))
            .iter()
            .sum::<u64>()
            <= ROWS as u64
    };
    for minutes in [5, 15, 30] {
        let unit = minutes * HOUR_MS / 60;
        if fits(unit) {
            return (unit, format!("{minutes} minutes"));
        }
    }
    let hours = [1, 2, 3, 4, 6, 8, 12]
        .into_iter()
        .chain((1..).map(|days| days * 24))
        .find(|hours| fits(hours * HOUR_MS))
        .unwrap_or(24);
    let name = count_label(hours as usize, "hour", "hours");
    (hours * HOUR_MS, name)
}

fn ticket() -> El {
    canvas_with(|_, _| {
        let mut shape = Shape::new().rounded_rect(
            [EDGE, EDGE, WIDTH - 2.0 * EDGE, HEIGHT - 2.0 * EDGE],
            18.0,
            paper(),
        );
        let mut hole = |x: f32, y: f32, r: f32| {
            let square = [x - r, y - r, 2.0 * r, 2.0 * r];
            shape = std::mem::take(&mut shape).rounded_rect(square, r, field());
        };
        for y in [EDGE, HEIGHT - EDGE] {
            hole(TEAR, y, 15.0);
        }
        let mut y = EDGE + 27.0;
        while y <= HEIGHT - EDGE - 26.0 {
            hole(TEAR, y, 2.25);
            y += 12.0;
        }
        shape
    })
    .size(WIDTH, HEIGHT)
}

fn punched(punches: Punches) -> El {
    let below = match punches {
        Punches::Days { below, .. } => below.into_iter().fold(0.0, f64::max).ceil() as usize,
        Punches::Total(_) => 0,
    };
    let days = matches!(punches, Punches::Days { .. });
    let above = ROWS - below.min(ROWS);
    // Without day names, the rows spread out over their space.
    let row_h = if days { ROW_H } else { INNER_H / ROWS as f32 };
    let names_y = above as f32 * row_h;
    let grid = canvas_with(move |_, _| {
        let mut shape = Shape::new();
        for day in 0..7 {
            let x = (day as f32 + 0.5) * COLUMN_W;
            for i in 0..ROWS {
                // Count away from the day names, in both directions.
                let (y, amount, color) = if i < above {
                    let amount = match punches {
                        Punches::Days { above, .. } => above[day] - i as f64,
                        Punches::Total(n) => n - (i * 7 + day) as f64,
                    };
                    (names_y - (i as f32 + 0.5) * row_h, amount, field())
                } else {
                    let i = i - above;
                    let amount = match punches {
                        Punches::Days { below, .. } => below[day] - i as f64,
                        Punches::Total(_) => 0.0,
                    };
                    let y = names_y + DAYS_H + (i as f32 + 0.5) * row_h;
                    (y, amount, violet())
                };
                let mut dot = |r: f32, color| {
                    let square = [x - r, y - r, 2.0 * r, 2.0 * r];
                    shape = std::mem::take(&mut shape).rounded_rect(square, r, color);
                };
                dot(HOLE, paper_text().alpha(0.065));
                if amount > 0.0 {
                    dot((HOLE * amount.min(1.0).sqrt() as f32).max(1.75), color);
                }
            }
        }
        shape
    })
    .size(PUNCHES_W, INNER_H);
    let names = days.then(|| {
        row()
            .absolute(0.0, names_y)
            .size(PUNCHES_W, DAYS_H)
            .children(["M", "T", "W", "T", "F", "S", "S"].map(|day| {
                row()
                    .size(COLUMN_W, DAYS_H)
                    .center()
                    .child(label(day, 17.0, 600.0).color(muted()))
            }))
    });
    el().absolute(TEAR - PUNCHES_W - 26.0, TOP)
        .size(PUNCHES_W, INNER_H)
        .child(grid)
        .children(names)
}

#[test]
fn weekly_share_is_independent_of_names_paths_text_and_prices() {
    use crate::app::RecapKind;
    use crate::protocol::ThreadShell;
    let mut s = AppState::new(false);
    s.threads.push(ThreadShell {
        id: "only-thread".into(),
        created_at: "2026-12-15T03:00:00Z".into(),
        ..Default::default()
    });
    let mut report = RecapReport::new(
        RecapKind::Weekly,
        "2026-12-21T08:30:00Z[UTC]".parse().unwrap(),
    );
    let offline = Week::new(&s, &report);
    assert_eq!(
        (offline.threads, offline.started, offline.tokens),
        (1, 1, [0; 7])
    );
    report.usage = RecapUsage::Ready(Box::new(
        serde_json::from_value(serde_json::json!({
            "sources": [{"distinctSessions": 2, "status": "partial"}],
            "buckets": [
                {"day": "2026-12-13", "totals": {"uncachedInputTokens": 300}},
                {"day": "2026-12-14", "totals": {"uncachedInputTokens": 100}},
                {"day": "2026-12-14", "totals": {"cachedInputTokens": 42}},
                {"day": "2026-12-20", "totals": {"outputTokens": 25}},
                {"day": "2026-12-21", "totals": {"outputTokens": 300}}
            ]
        }))
        .unwrap(),
    ));
    let original = Week::new(&s, &report);
    assert_eq!(original.tokens, [142, 0, 0, 0, 0, 0, 25]);
    assert!(original.partial);
    assert_eq!(original.sessions, 2);
    s.environment.label = "My private workspace".into();
    s.threads[0].title = "Proprietary work".into();
    s.threads[0].project_id = "confidential".into();
    s.threads[0].worktree_path = Some("/secret".into());
    let RecapUsage::Ready(usage) = &mut report.usage else {
        unreachable!()
    };
    usage.sources[0].fingerprint.resolved_home_path = "/private".into();
    usage.buckets[1].model = "internal".into();
    usage.buckets[1].cost_usd = 100.0;
    assert_eq!(Week::new(&s, &report), original);
    let url = original.x_intent_url();
    assert!(url.starts_with("https://x.com/intent/tweet?text="));
    assert!(!url.contains("Proprietary"));
    assert!(!url.contains("confidential"));
    assert!(!url.contains("100"));
}

#[test]
fn one_dot_is_a_round_amount_that_fits_the_busiest_day() {
    for (peak, holes, unit, name) in [
        (0, ROWS, 1, "1"),
        (16, ROWS, 1, "1"),
        (17, ROWS, 2, "2"),
        (7_900_000, ROWS, 500_000, "500K"),
        (12_100_000, ROWS, 1_000_000, "1M"),
        (1_234_000_000, ROWS, 100_000_000, "100M"),
        (113, ROWS * 7, 2, "2"),
    ] {
        assert_eq!(count_unit(peak, holes), unit, "{peak} in {holes}");
        assert_eq!(round_amount(unit), name);
    }
    // Agents and the human share the column, so both have to fit.
    let unit = |human: i64, agent: i64| {
        time_unit(&[
            [0, 0],
            [human * 60_000, 0],
            [0, agent * 60_000],
            [0; 2],
            [0; 2],
            [0; 2],
            [0; 2],
        ])
    };
    assert_eq!(unit(10, 20), (5 * 60_000, "5 minutes".into()));
    assert_eq!(unit(183, 634), (HOUR_MS, "1 hour".into()));
    assert_eq!(unit(5 * 60 + 1, 634), (2 * HOUR_MS, "2 hours".into()));
    assert_eq!(unit(12 * 60, 141 * 60), (12 * HOUR_MS, "12 hours".into()));
    assert_eq!(unit(24 * 60, 700 * 60), (48 * HOUR_MS, "48 hours".into()));
}
