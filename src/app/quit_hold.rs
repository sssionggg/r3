#![forbid(unsafe_code)]

//! Hold-`⌘Q`-to-quit, timed by the clock.
//!
//! macOS gives `⌘Q` to the app menu before any view sees it, and each auto-repeat there blocks the
//! main thread while AppKit flashes the menu title. [`crate::webview::watch_quit_key`] takes the
//! key first and reports it here, so a hold is measured from the press to the release and the
//! progress bar draws at the display's rate.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use rune::{Live, LiveRev, Tx};

use super::AppState;

/// How long `⌘Q` is held to quit, as in T3 Code's `QUIT_HOLD_DURATION_MS`.
pub const QUIT_HOLD: Duration = Duration::from_millis(1200);
/// How long the hint stays after a tap, during which a second press quits.
const QUIT_HINT: Duration = Duration::from_millis(1600);
/// The window is gone and the key still looks held: quit anyway after this long without an event.
/// Quitting before the release would hand the remaining repeats to the next app, whose own `⌘Q`
/// would then quit it.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(2);

/// With `⌘` reading as up, a hold still counts this long after its last press or repeat, for
/// remote and remapped keyboards whose modifier state the system doesn't report.
const HELD_PROOF: Duration = Duration::from_millis(700);

/// What the keyboard did with `⌘Q`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitKey {
    Down,
    Repeat,
    Up,
}

/// One keyboard event, reduced to what [`QuitKeyTracker`] needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitKeyInput {
    Down { code: u16, quit_chord: bool, repeat: bool },
    Up { code: u16 },
    Modifiers { command_only: bool },
}

/// Picks the presses, repeats and release of one `⌘Q` out of the app's keyboard events.
#[derive(Debug, Default)]
pub struct QuitKeyTracker {
    key: Option<u16>,
    holding: bool,
}

impl QuitKeyTracker {
    /// The `⌘Q` transition this event means, and whether the app should not see the event.
    pub fn step(&mut self, input: QuitKeyInput) -> (Option<QuitKey>, bool) {
        match input {
            QuitKeyInput::Down { code, quit_chord: true, repeat: false } => {
                self.key = Some(code);
                self.holding = true;
                (Some(QuitKey::Down), true)
            }
            QuitKeyInput::Down { code, quit_chord, repeat: true } => {
                if self.key == Some(code) {
                    // Once ⌘ is up, a Q still held would otherwise type into the composer.
                    (self.holding.then_some(QuitKey::Repeat), true)
                } else {
                    // A hold that began in another app never counts towards quitting this one.
                    (None, quit_chord)
                }
            }
            QuitKeyInput::Down { .. } => {
                self.key = None;
                (self.end_hold(), false)
            }
            QuitKeyInput::Up { code } if self.key == Some(code) => {
                self.key = None;
                (self.end_hold(), true)
            }
            QuitKeyInput::Up { .. } | QuitKeyInput::Modifiers { command_only: true } => (None, false),
            QuitKeyInput::Modifiers { command_only: false } => (self.end_hold(), false),
        }
    }

    fn end_hold(&mut self) -> Option<QuitKey> {
        std::mem::take(&mut self.holding).then_some(QuitKey::Up)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    /// `⌘Q` is down and the bar is filling.
    Holding { since: Instant, seen: Instant },
    /// The hint is up with no key held; another press quits.
    Hint { since: Instant, until: Instant },
    /// Confirmed: the window is hidden and the app quits once the key is up.
    Leaving { since: Instant, hidden: bool },
    Quit,
}

/// What the host does after [`QuitHold::tick`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum QuitStep {
    Rest,
    /// Draw this much of the bar and ask for the next frame.
    Fill(f32),
    /// Nothing to draw until this long from now.
    Wait(Duration),
    /// Hide the window now, then wait as for [`QuitStep::Wait`].
    Hide(Duration),
    Quit,
}

#[derive(Debug, Default)]
pub struct QuitHold {
    phase: Phase,
}

impl QuitHold {
    pub fn key(&mut self, key: QuitKey, at: Instant) {
        self.phase = match (self.phase, key) {
            (Phase::Idle, QuitKey::Down) => Phase::Holding { since: at, seen: at },
            (Phase::Hint { until, .. }, QuitKey::Down) if at < until => {
                Phase::Leaving { since: at, hidden: false }
            }
            (Phase::Hint { .. }, QuitKey::Down) => Phase::Holding { since: at, seen: at },
            (Phase::Holding { since, .. }, QuitKey::Repeat) => Phase::Holding { since, seen: at },
            (Phase::Holding { since, .. }, QuitKey::Up) => Phase::Hint { since, until: at + QUIT_HINT },
            (Phase::Leaving { hidden, .. }, QuitKey::Down | QuitKey::Repeat) => {
                Phase::Leaving { since: at, hidden }
            }
            (Phase::Leaving { .. }, QuitKey::Up) => Phase::Quit,
            (phase, _) => phase,
        };
    }

    /// The window lost the keyboard, so the release may never arrive here.
    pub fn focus_lost(&mut self) {
        self.phase = match self.phase {
            Phase::Holding { .. } | Phase::Hint { .. } => Phase::Idle,
            Phase::Leaving { .. } => Phase::Quit,
            phase => phase,
        };
    }

    /// A quit asked for without a key this can time (the app menu, the Dock): true when the hint
    /// was already up, so this one confirms it.
    pub fn request(&mut self, now: Instant) -> bool {
        match self.phase {
            Phase::Idle => {}
            Phase::Hint { until, .. } if now >= until => {}
            _ => {
                self.phase = Phase::Idle;
                return true;
            }
        }
        self.phase = Phase::Hint { since: now, until: now + QUIT_HINT };
        false
    }

    /// An auto-repeat where releases aren't reported: the repeats themselves prove the hold.
    pub fn request_repeat(&mut self, now: Instant) -> bool {
        let since = match self.phase {
            Phase::Hint { since, until } if now < until => since,
            Phase::Idle | Phase::Hint { .. } => now,
            _ => return false,
        };
        if now.saturating_duration_since(since) >= QUIT_HOLD {
            self.phase = Phase::Idle;
            return true;
        }
        self.phase = Phase::Hint { since, until: now + QUIT_HINT };
        false
    }

    /// Advances to `now`. `command_down` is the keyboard's own answer, so a release that never
    /// reached the app can't finish a hold.
    pub fn tick(&mut self, now: Instant, command_down: bool) -> QuitStep {
        if let Phase::Holding { since, seen } = self.phase {
            let held = now.saturating_duration_since(since);
            if !command_down && now.saturating_duration_since(seen) >= HELD_PROOF {
                self.key(QuitKey::Up, now);
            } else if held >= QUIT_HOLD {
                self.phase = Phase::Leaving { since: now, hidden: false };
            } else {
                return QuitStep::Fill(held.as_secs_f32() / QUIT_HOLD.as_secs_f32());
            }
        }
        match self.phase {
            Phase::Hint { until, .. } if now < until => QuitStep::Wait(until - now),
            Phase::Hint { .. } => {
                self.phase = Phase::Idle;
                QuitStep::Rest
            }
            Phase::Leaving { since, hidden } => {
                let left = RELEASE_TIMEOUT.saturating_sub(now.saturating_duration_since(since));
                if left.is_zero() {
                    self.phase = Phase::Quit;
                    return QuitStep::Quit;
                }
                self.phase = Phase::Leaving { since, hidden: true };
                if hidden { QuitStep::Wait(left) } else { QuitStep::Hide(left) }
            }
            Phase::Quit => QuitStep::Quit,
            Phase::Idle | Phase::Holding { .. } => QuitStep::Rest,
        }
    }

    pub fn hint_visible(&self) -> bool {
        matches!(self.phase, Phase::Holding { .. } | Phase::Hint { .. })
    }
}

/// The bar's fill, drawn without rebuilding the view.
#[derive(Clone)]
pub struct QuitProgress {
    pub fill: Live<f32>,
    pub rev: LiveRev,
}

impl Default for QuitProgress {
    fn default() -> Self {
        Self { fill: Live::new(0.0), rev: LiveRev::new() }
    }
}

impl QuitProgress {
    fn set(&self, fill: f32) {
        if self.fill.set(fill) {
            self.rev.bump();
        }
    }
}

impl AppState {
    /// Takes `⌘Q` from the native key watcher on `rx`.
    pub fn set_quit_keys(&mut self, rx: mpsc::Receiver<(QuitKey, Instant)>) {
        self.quit_keys = Some(rx);
    }

    /// How quitting is confirmed now. Someone who quits straight away is still asked once more
    /// while unsaved edits, drafts, replies, or task changes would be lost.
    pub fn quit_mode(&self) -> crate::storage::QuitConfirmationMode {
        use crate::storage::QuitConfirmationMode::{Direct, DoubleClick};
        match self.persisted.quit_confirmation_mode {
            Direct if !self.unsaved_work_items(false).is_empty() => DoubleClick,
            mode => mode,
        }
    }

    /// Runs on every poll; true when the hint appeared or went away.
    pub fn poll_quit_hold(&mut self, now: Instant, command_down: bool, tx: &mut Tx) -> bool {
        let shown = self.quit_hold.hint_visible();
        match self.step_quit_hold(now, command_down) {
            QuitStep::Fill(_) => tx.wake_after(Duration::ZERO),
            QuitStep::Wait(left) => tx.wake_after(left),
            QuitStep::Hide(left) => {
                tx.instant();
                tx.set_window_opacity(0.0);
                tx.wake_after(left);
            }
            QuitStep::Quit => tx.quit(),
            QuitStep::Rest => {}
        }
        shown != self.quit_hold.hint_visible()
    }

    /// Takes the keys heard since the last poll, advances the hold and draws its bar.
    pub(super) fn step_quit_hold(&mut self, now: Instant, command_down: bool) -> QuitStep {
        let mode = self.quit_mode();
        if let Some(rx) = self.quit_keys.as_ref() {
            for (key, at) in rx.try_iter() {
                match mode {
                    crate::storage::QuitConfirmationMode::Direct => {
                        if key == QuitKey::Down {
                            self.quit_hold.phase = Phase::Quit;
                        }
                    }
                    crate::storage::QuitConfirmationMode::DoubleClick => {
                        if key == QuitKey::Down {
                            if self.quit_hold.request(at) {
                                self.quit_hold.phase = Phase::Leaving {
                                    since: at,
                                    hidden: false,
                                };
                            }
                        } else if key == QuitKey::Up
                            && matches!(self.quit_hold.phase, Phase::Leaving { .. })
                        {
                            self.quit_hold.phase = Phase::Quit;
                        }
                    }
                    crate::storage::QuitConfirmationMode::Hold => {
                        self.quit_hold.key(key, at);
                    }
                }
            }
        }
        let step = self.quit_hold.tick(now, command_down);
        self.quit_progress.set(if let QuitStep::Fill(fill) = step { fill } else { 0.0 });
        step
    }

    pub fn set_quit_confirmation_mode(&mut self, mode: crate::storage::QuitConfirmationMode) {
        self.persisted.quit_confirmation_mode = mode;
        self.save_persisted();
    }

    /// Quits that don't come from a timed `⌘Q`: the menu, the Dock, and the OS ending the session.
    /// Logout/shutdown and Direct mode always proceed; Hold/DoubleClick show the hint first, which
    /// says when file edits would be lost.
    pub fn request_quit_with_guard(&mut self, reason: rune::QuitReason) -> rune::QuitResponse {
        if reason == rune::QuitReason::SessionEnd
            || self.quit_mode() == crate::storage::QuitConfirmationMode::Direct
            || self.quit_hold.request(Instant::now())
        {
            rune::QuitResponse::Quit
        } else {
            rune::QuitResponse::Defer
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const Q: u16 = 12;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn down(repeat: bool) -> QuitKeyInput {
        QuitKeyInput::Down { code: Q, quit_chord: true, repeat }
    }

    #[test]
    fn holding_fills_the_bar_then_hides_and_quits_on_release() {
        let t = Instant::now();
        let mut hold = QuitHold::default();
        assert_eq!(hold.tick(t, true), QuitStep::Rest);
        hold.key(QuitKey::Down, t);
        assert!(hold.hint_visible());
        assert_eq!(hold.tick(t, true), QuitStep::Fill(0.0));
        // No repeat has to arrive: the clock alone moves the bar.
        assert_eq!(hold.tick(t + ms(600), true), QuitStep::Fill(0.5));
        assert!(matches!(hold.tick(t + QUIT_HOLD, true), QuitStep::Hide(_)));
        assert!(!hold.hint_visible());
        hold.key(QuitKey::Repeat, t + ms(1300));
        assert!(matches!(hold.tick(t + ms(1310), true), QuitStep::Wait(_)));
        hold.key(QuitKey::Up, t + ms(1400));
        assert_eq!(hold.tick(t + ms(1400), false), QuitStep::Quit);
    }

    #[test]
    fn releasing_early_never_quits() {
        let t = Instant::now();
        let mut hold = QuitHold::default();
        hold.key(QuitKey::Down, t);
        hold.key(QuitKey::Up, t + ms(1100));
        assert_eq!(hold.tick(t + ms(1300), true), QuitStep::Wait(ms(1400)));
        assert!(hold.hint_visible());
        assert_eq!(hold.tick(t + ms(2700), true), QuitStep::Rest);
        assert!(!hold.hint_visible());
    }

    #[test]
    fn a_release_the_app_never_heard_ends_the_hold() {
        let t = Instant::now();
        let mut hold = QuitHold::default();
        hold.key(QuitKey::Down, t);
        assert!(matches!(hold.tick(t + QUIT_HOLD, false), QuitStep::Wait(_)));

        let mut hold = QuitHold::default();
        hold.key(QuitKey::Down, t);
        hold.focus_lost();
        assert_eq!(hold.tick(t + QUIT_HOLD, true), QuitStep::Rest);
    }

    #[test]
    fn repeats_prove_a_hold_the_system_reports_as_up() {
        let t = Instant::now();
        let mut hold = QuitHold::default();
        hold.key(QuitKey::Down, t);
        for at in (500..1200).step_by(80) {
            hold.key(QuitKey::Repeat, t + ms(at));
            assert!(matches!(hold.tick(t + ms(at), false), QuitStep::Fill(_)), "{at} ms");
        }
        assert!(matches!(hold.tick(t + QUIT_HOLD, false), QuitStep::Hide(_)));
    }

    #[test]
    fn second_press_quits_while_the_hint_is_up() {
        let t = Instant::now();
        let mut hold = QuitHold::default();
        hold.key(QuitKey::Down, t);
        hold.key(QuitKey::Up, t + ms(80));
        hold.key(QuitKey::Down, t + ms(400));
        assert!(matches!(hold.tick(t + ms(400), true), QuitStep::Hide(_)));
        hold.key(QuitKey::Up, t + ms(480));
        assert_eq!(hold.tick(t + ms(480), true), QuitStep::Quit);

        let mut late = QuitHold::default();
        late.key(QuitKey::Down, t);
        late.key(QuitKey::Up, t + ms(80));
        late.key(QuitKey::Down, t + ms(5000));
        assert_eq!(late.tick(t + ms(5000), true), QuitStep::Fill(0.0));
    }

    #[test]
    fn a_confirmed_quit_never_waits_forever() {
        let t = Instant::now();
        let mut hold = QuitHold::default();
        hold.key(QuitKey::Down, t);
        hold.tick(t + QUIT_HOLD, true);
        assert_eq!(hold.tick(t + QUIT_HOLD + RELEASE_TIMEOUT, true), QuitStep::Quit);

        let mut hold = QuitHold::default();
        hold.key(QuitKey::Down, t);
        hold.tick(t + QUIT_HOLD, true);
        hold.focus_lost();
        assert_eq!(hold.tick(t + QUIT_HOLD, true), QuitStep::Quit);
    }

    #[test]
    fn repeats_without_releases_still_time_a_hold() {
        let t = Instant::now();
        let mut hold = QuitHold::default();
        assert!(!hold.request(t));
        for at in (400..1200).step_by(80) {
            assert!(!hold.request_repeat(t + ms(at)), "{at} ms");
        }
        assert!(hold.request_repeat(t + QUIT_HOLD));
        assert!(!hold.hint_visible());
    }

    #[test]
    fn tracker_takes_the_whole_quit_press_and_nothing_else() {
        let mut keys = QuitKeyTracker::default();
        assert_eq!(keys.step(down(false)), (Some(QuitKey::Down), true));
        assert_eq!(keys.step(down(true)), (Some(QuitKey::Repeat), true));
        assert_eq!(keys.step(QuitKeyInput::Up { code: Q }), (Some(QuitKey::Up), true));
        assert_eq!(keys.step(QuitKeyInput::Up { code: Q }), (None, false));

        let typed = QuitKeyInput::Down { code: Q, quit_chord: false, repeat: false };
        assert_eq!(keys.step(typed), (None, false));
        assert_eq!(keys.step(QuitKeyInput::Modifiers { command_only: true }), (None, false));
    }

    #[test]
    fn letting_go_of_command_first_ends_the_hold_without_typing_q() {
        let mut keys = QuitKeyTracker::default();
        keys.step(down(false));
        let released = QuitKeyInput::Modifiers { command_only: false };
        assert_eq!(keys.step(released), (Some(QuitKey::Up), false));
        let q_repeat = QuitKeyInput::Down { code: Q, quit_chord: false, repeat: true };
        assert_eq!(keys.step(q_repeat), (None, true));
        assert_eq!(keys.step(QuitKeyInput::Up { code: Q }), (None, true));
        let typed = QuitKeyInput::Down { code: Q, quit_chord: false, repeat: false };
        assert_eq!(keys.step(typed), (None, false));
    }

    #[test]
    fn a_hold_carried_over_from_another_app_does_nothing_here() {
        let mut keys = QuitKeyTracker::default();
        assert_eq!(keys.step(down(true)), (None, true));
        assert_eq!(keys.step(QuitKeyInput::Up { code: Q }), (None, false));
        assert_eq!(keys.step(down(false)), (Some(QuitKey::Down), true));
    }

    #[test]
    fn another_key_during_the_hold_cancels_it_and_still_works() {
        let mut keys = QuitKeyTracker::default();
        keys.step(down(false));
        let w = QuitKeyInput::Down { code: 13, quit_chord: false, repeat: false };
        assert_eq!(keys.step(w), (Some(QuitKey::Up), false));
    }
}
