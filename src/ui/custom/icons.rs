#![forbid(unsafe_code)]

//! The icons a customization can name.

use rune::Icon;

use crate::ui::theme as t;

macro_rules! icons {
    ($($name:literal => $icon:expr,)*) => {
        /// The icons a customization can name, in alphabetical order.
        pub const ICONS: &[(&str, &Icon)] = &[$(($name, $icon),)*];

        /// The names a customization can give an icon.
        pub const ICON_NAMES: &[&str] = &[$($name,)*];
    };
}

icons! {
    "alarm" => &t::ICON_ALARM_CLOCK,
    "alert" => &t::ICON_ALERT,
    "archive" => &t::ICON_STASH,
    "arrow-left" => &t::ICON_ARROW_LEFT,
    "arrow-right" => &t::ICON_ARROW_RIGHT,
    "arrow-up" => &t::ICON_SEND,
    "brain" => &t::ICON_BRAIN,
    "branch" => &t::ICON_BRANCH,
    "chart" => &t::ICON_CHART,
    "check" => &t::ICON_CHECK,
    "check-circle" => &t::ICON_CHECK_CIRCLE,
    "chevron-down" => &t::ICON_CHEVRON_DOWN,
    "chevron-right" => &t::ICON_CHEVRON_RIGHT,
    "chevron-up" => &t::ICON_CHEVRON_UP,
    "clock" => &t::ICON_CLOCK_HISTORY,
    "close" => &t::ICON_CLOSE,
    "code" => &t::ICON_CODE_EDITOR,
    "compose" => &t::ICON_COMPOSE,
    "copy" => &t::ICON_COPY,
    "cpu" => &t::ICON_CPU,
    "diff" => &t::ICON_DIFF,
    "external" => &t::ICON_EXTERNAL,
    "eye" => &t::ICON_EYE,
    "file" => &t::ICON_FILE,
    "folder" => &t::ICON_FOLDER,
    "gauge" => &t::ICON_GAUGE,
    "gear" => &t::ICON_GEAR,
    "hammer" => &t::ICON_HAMMER,
    "image" => &t::ICON_IMAGE,
    "layers" => &t::ICON_LAYERS,
    "list" => &t::ICON_LIST_TODO,
    "monitor" => &t::ICON_MONITOR,
    "more" => &t::ICON_MORE_HORIZONTAL,
    "palette" => &t::ICON_THEME,
    "pen" => &t::ICON_PEN,
    "pin" => &t::ICON_PIN,
    "play" => &t::ICON_PLAY,
    "plus" => &t::ICON_PLUS,
    "pull-request" => &t::ICON_PR,
    "refresh" => &t::ICON_REFRESH,
    "search" => &t::ICON_SEARCH,
    "server" => &t::ICON_SERVER,
    "spark" => &t::ICON_SPARK,
    "stop" => &t::ICON_STOP,
    "terminal" => &t::ICON_TERMINAL,
    "threads" => &t::ICON_THREADS,
    "trash" => &t::ICON_TRASH,
    "undo" => &t::ICON_UNDO,
    "wrench" => &t::ICON_WRENCH,
    "zap" => &t::ICON_ZAP,
}

/// The icon called `name`, one of [`ICON_NAMES`].
pub fn icon_named(name: &str) -> Option<&'static Icon> {
    ICONS.iter().find(|(n, _)| *n == name).map(|(_, icon)| *icon)
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_icon_there_is_a_name_for_exists() {
        for name in crate::custom::ICON_NAMES {
            assert!(super::icon_named(name).is_some(), "{name}");
        }
        assert!(super::icon_named("nope").is_none());
    }
}
