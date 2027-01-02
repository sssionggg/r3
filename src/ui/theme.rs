#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::time::Duration;

use rune::color::hex;
use rune::{Color, Cursor, El, Icon, IntoPressHandler, Shadow, TextStyle, Tx, col, el, oklch, row, text};
use rune_kit::{
    BadgeMetrics, ButtonSkin, ButtonVariant, ControlSize, Kit, PaletteFocus,
    PaletteSeed, Placement, SegmentedControl, SegmentedLook, SegmentedMetrics, Switch,
};

use crate::app::AppState;
use crate::protocol::ResolvedThreadPr;

pub static ICON_SERVER: Icon = Icon {
    name: "t3-server",
    view: 16.0,
    body: r#"<rect x="2.5" y="3" width="11" height="4" rx="1.2" stroke="currentColor" stroke-width="1.2" fill="none"/><rect x="2.5" y="9" width="11" height="4" rx="1.2" stroke="currentColor" stroke-width="1.2" fill="none"/><circle cx="5" cy="5" r="0.7" fill="currentColor"/><circle cx="5" cy="11" r="0.7" fill="currentColor"/>"#,
};

pub static ICON_BRANCH: Icon = Icon {
    name: "t3-branch",
    view: 16.0,
    body: r#"<circle cx="5" cy="4" r="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><circle cx="5" cy="12" r="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><circle cx="11.5" cy="6.5" r="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M5 5.5V10.5M5 10.5C5 8 11.5 9.5 11.5 8" stroke="currentColor" stroke-width="1.2" fill="none"/>"#,
};

pub static ICON_TERMINAL: Icon = Icon {
    name: "t3-terminal",
    view: 16.0,
    body: r#"<rect x="2" y="3" width="12" height="10" rx="1.6" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M4.8 6.4L7 8.2L4.8 10M8.2 10H11.2" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_DIFF: Icon = Icon {
    name: "t3-diff",
    view: 16.0,
    body: r#"<rect x="2.5" y="2.5" width="11" height="11" rx="1.8" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M8 5V9M6 7H10M6 10.8H10" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub static ICON_FILE: Icon = Icon {
    name: "t3-file",
    view: 16.0,
    body: r#"<path d="M4 2.5H9.5L12.5 5.5V13.5H4V2.5Z M9.5 2.5V5.5H12.5" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_FOLDER: Icon = Icon {
    name: "t3-folder",
    view: 16.0,
    body: r#"<path d="M2.5 4.2C2.5 3.5 3 3 3.7 3H6.5L7.8 4.4H12.3C13 4.4 13.5 4.9 13.5 5.6V11.8C13.5 12.5 13 13 12.3 13H3.7C3 13 2.5 12.5 2.5 11.8V4.2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_SPARK: Icon = Icon {
    name: "t3-spark",
    view: 16.0,
    body: r#"<path d="M8 2.2L9.4 6.6L13.8 8L9.4 9.4L8 13.8L6.6 9.4L2.2 8L6.6 6.6Z" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_THEME: Icon = Icon {
    name: "t3-theme",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="4.8" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M8 3.2A4.8 4.8 0 0 1 8 12.8Z" fill="currentColor"/>"#,
};

pub static ICON_POINTER: Icon = Icon {
    name: "t3-pointer",
    view: 16.0,
    body: r##"<path d="M2.5 2L13 7.2L8.4 8.6L6.2 13Z" fill="currentColor" stroke="#ffffff" stroke-width="1.1" stroke-linejoin="round"/>"##,
};

pub static ICON_GLOBE: Icon = Icon {
    name: "t3-globe",
    view: 16.0,
    body: r#"<path d="M8 3A5 5 0 1 1 8 13A5 5 0 1 1 8 3ZM3 8H13M8 3C6.1 4.6 5.6 6.4 5.6 8S6.1 11.4 8 13C9.9 11.4 10.4 9.6 10.4 8S9.9 4.6 8 3Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_REFRESH: Icon = Icon {
    name: "t3-refresh",
    view: 16.0,
    body: r#"<path d="M12.5 8A4.5 4.5 0 1 1 11.2 4.8L12.5 6M12.5 3.3V6H9.8" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_SEND: Icon = Icon {
    name: "t3-send",
    view: 16.0,
    body: r#"<path d="M8 12.5V3.5M4.5 7L8 3.5L11.5 7" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_STOP: Icon = Icon {
    name: "t3-stop",
    view: 16.0,
    body: r#"<rect x="4.5" y="4.5" width="7" height="7" rx="1.2" fill="currentColor"/>"#,
};

pub static ICON_PLUS: Icon = Icon {
    name: "t3-plus",
    view: 16.0,
    body: r#"<path d="M8 3.5V12.5M3.5 8H12.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
};

pub static ICON_SEARCH: Icon = Icon {
    name: "t3-search",
    view: 16.0,
    body: r#"<circle cx="7" cy="7" r="3.75" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M10 10L12.75 12.75" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub static ICON_CHECK: Icon = Icon {
    name: "t3-check",
    view: 16.0,
    body: r#"<path d="M3.5 8.5L6.5 11.5L12.5 4.8" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_SHIELD: Icon = Icon {
    name: "t3-shield",
    view: 16.0,
    body: r#"<path d="M8 2.5L13 4.5V8.2C13 11.1 10.8 13.1 8 14C5.2 13.1 3 11.1 3 8.2V4.5L8 2.5Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_CHECKPOINT: Icon = Icon {
    name: "t3-checkpoint",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="4.5" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M8 5.4V8.2L10 9.4" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" fill="none"/>"#,
};

/// Lucide `CircleDotDashed` icon matching Electron's sidebar `Waiting` status pill.
pub static ICON_CIRCLE_DOT_DASHED: Icon = Icon {
    name: "t3-circle-dot-dashed",
    view: 24.0,
    body: r#"<path d="M10.1 2.18a9.93 9.93 0 0 1 3.8 0M17.6 3.71a9.95 9.95 0 0 1 2.69 2.7M21.82 10.1a9.93 9.93 0 0 1 0 3.8M20.29 17.6a9.95 9.95 0 0 1-2.7 2.69M13.9 21.82a9.94 9.94 0 0 1-3.8 0M6.4 20.29a9.95 9.95 0 0 1-2.69-2.7M2.18 13.9a9.93 9.93 0 0 1 0-3.8M3.71 6.4a9.95 9.95 0 0 1 2.7-2.69" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="12" cy="12" r="1.5" fill="currentColor"/>"#,
};

pub static ICON_COMPOSE: Icon = Icon {
    name: "t3-compose",
    view: 16.0,
    body: r#"<path d="M12.5 9V12.2C12.5 12.9 11.9 13.5 11.2 13.5H3.8C3.1 13.5 2.5 12.9 2.5 12.2V4.8C2.5 4.1 3.1 3.5 3.8 3.5H7" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" fill="none"/><path d="M11.7 2.8L13.2 4.3L7.8 9.7L5.8 10.2L6.3 8.2L11.7 2.8Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_PR: Icon = Icon {
    name: "t3-pr",
    view: 16.0,
    body: r#"<circle cx="4.5" cy="4" r="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><circle cx="4.5" cy="12" r="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><circle cx="11.5" cy="12" r="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M4.5 5.5V10.5M11.5 10.5V6.5C11.5 5.2 10.5 4.2 9.2 4.2H7.8M9 2.8L7.5 4.2L9 5.6" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_CHEVRON_RIGHT: Icon = Icon {
    name: "t3-chevron-right",
    view: 16.0,
    body: r#"<path d="M6.2 4.5L9.8 8L6.2 11.5" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_CHEVRON_DOWN: Icon = Icon {
    name: "t3-chevron-down",
    view: 16.0,
    body: r#"<path d="M4.5 6.2L8 9.8L11.5 6.2" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_CLOSE: Icon = Icon {
    name: "t3-close",
    view: 16.0,
    body: r#"<path d="M4.5 4.5L11.5 11.5M11.5 4.5L4.5 11.5" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

pub static ICON_TRASH: Icon = Icon {
    name: "t3-trash",
    view: 16.0,
    body: r#"<path d="M3 4.5H13M6 4.5V3.2C6 2.8 6.3 2.5 6.7 2.5H9.3C9.7 2.5 10 2.8 10 3.2V4.5M4.5 4.5L5.2 12.6C5.3 13.1 5.7 13.5 6.2 13.5H9.8C10.3 13.5 10.7 13.1 10.8 12.6L11.5 4.5M6.8 7V11M9.2 7V11" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_PIN: Icon = Icon {
    name: "t3-pin",
    view: 16.0,
    body: r#"<path d="M9.6 2.8L13.2 6.4L11.8 7.8L10.6 7.4L8.2 9.8L8.6 11.4L7.4 12.6L5.4 10.6L3 13L5.4 10.6L3.4 8.6L4.6 7.4L6.2 7.8L8.6 5.4L8.2 4.2L9.6 2.8Z" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_PIN_FILLED: Icon = Icon {
    name: "t3-pin-filled",
    view: 16.0,
    body: r#"<path d="M9.7 2.4a.8.8 0 0 1 1.13 0l2.77 2.77a.8.8 0 0 1 0 1.13l-1.35 1.35-.75-.25-2.1 2.1.35 1.55a.7.7 0 0 1-.2.65l-.7.7a.7.7 0 0 1-.99 0L5.9 10.44 3.15 13.2a.65.65 0 0 1-.92-.92l2.76-2.75-1.96-1.96a.7.7 0 0 1 0-.99l.7-.7a.7.7 0 0 1 .65-.2l1.55.35 2.1-2.1-.25-.75Z" fill="currentColor"/>"#,
};

/// Lucide `ListFilter` icon matching Electron's `SidebarProjectScopeMenu` trigger.
pub static ICON_LIST_FILTER: Icon = Icon {
    name: "t3-list-filter",
    view: 24.0,
    body: r#"<path d="M3 6h18M7 12h10M10 18h4" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Lucide `ArrowDownUp` icon matching Electron's Pull Request sort trigger.
pub static ICON_ARROW_UP_DOWN: Icon = Icon {
    name: "t3-arrow-up-down",
    view: 24.0,
    body: r#"<path d="m3 16 4 4 4-4M7 20V4M21 8l-4-4-4 4M17 4v16" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Lucide `CircleStop` icon matching Electron's settled/idle subagent indicator.
pub static ICON_CIRCLE_STOP: Icon = Icon {
    name: "t3-circle-stop",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="9.5" stroke="currentColor" stroke-width="1.9" fill="none"/><rect x="9" y="9" width="6" height="6" rx="1" stroke="currentColor" stroke-width="1.8" fill="none"/>"#,
};

/// Lucide `ArrowUpRight` icon matching Electron's `SubagentPaneHeader` open-in-main-view button.
pub static ICON_ARROW_UP_RIGHT: Icon = Icon {
    name: "t3-arrow-up-right",
    view: 24.0,
    body: r#"<path d="M7 7h10v10M7 17 17 7" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Clean 270-degree spinner arc matching Electron's subtle inline `Spinner`.
pub static ICON_SPINNER_ARC: Icon = Icon {
    name: "t3-spinner-arc",
    view: 24.0,
    body: r#"<path d="M21 12a9 9 0 1 1-6.219-8.56" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" fill="none"/>"#,
};

/// Lucide `WifiOff` icon matching Electron's composer offline/reconnecting banner.
pub static ICON_WIFI_OFF: Icon = Icon {
    name: "t3-wifi-off",
    view: 24.0,
    body: r#"<path d="M8.5 16.429a5 5 0 0 1 7 0M5 12.859a10 10 0 0 1 5.17-2.69M19 12.859a10 10 0 0 0-2.007-1.523M2 8.82a15 15 0 0 1 4.177-2.643M22 8.82a15 15 0 0 0-11.288-3.764M2 2l20 20" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="12" cy="20" r="1.05" fill="currentColor"/>"#,
};

/// Solid filled check circle matching Electron's `CircleCheckFilledIcon` for unseen Done threads.
pub static ICON_CHECK_CIRCLE_FILLED: Icon = Icon {
    name: "t3-check-circle-filled",
    view: 24.0,
    body: r#"<path fill-rule="evenodd" clip-rule="evenodd" d="M12 2.5a9.5 9.5 0 1 0 0 19 9.5 9.5 0 0 0 0-19Zm4.03 7.28a.85.85 0 0 0-1.2-1.2l-3.98 3.98-1.68-1.68a.85.85 0 0 0-1.2 1.2l2.28 2.28a.85.85 0 0 0 1.2 0l4.58-4.58Z" fill="currentColor"/>"#,
};

/// Warm amber/gold accent tint for pinned thread indicators in the sidebar.
pub fn pin_accent_color(k: &Kit) -> Color {
    if is_dark(k) {
        oklch(0.76, 0.13, 75.0)
    } else {
        oklch(0.54, 0.14, 75.0)
    }
}

pub static ICON_LAYERS: Icon = Icon {
    name: "t3-layers",
    view: 16.0,
    body: r#"<path d="M8 2.8L13.2 5.6L8 8.4L2.8 5.6L8 2.8Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><path d="M2.8 8.4L8 11.2L13.2 8.4M2.8 10.8L8 13.6L13.2 10.8" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_BRAIN: Icon = Icon {
    name: "t3-brain",
    view: 24.0,
    body: r#"<path d="M12 18V5M15 13a4.17 4.17 0 0 1-3-4 4.17 4.17 0 0 1-3 4M17.598 6.5A3 3 0 1 0 12 5a3 3 0 1 0-5.598 1.5M17.997 5.125a4 4 0 0 1 2.526 5.77M18 18a4 4 0 0 0 2-7.464M19.967 17.483A4 4 0 1 1 12 18a4 4 0 1 1-7.967-.517M6 18a4 4 0 0 1-2-7.464M6.003 5.125a4 4 0 0 0-2.526 5.77" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_WRAP_TEXT: Icon = Icon {
    name: "t3-wrap-text",
    view: 24.0,
    body: r#"<path d="M3 6h18M3 12h15a3 3 0 1 1 0 6h-4M16 16l-2 2 2 2M3 18h7" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_PLAY: Icon = Icon {
    name: "t3-play",
    view: 24.0,
    body: r#"<polygon points="6 4 20 12 6 20 6 4" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_COPY: Icon = Icon {
    name: "t3-copy",
    view: 24.0,
    body: r#"<rect width="13" height="13" x="9" y="9" rx="2" ry="2" stroke="currentColor" stroke-width="1.9" fill="none"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_PAPERCLIP: Icon = Icon {
    name: "t3-paperclip",
    view: 24.0,
    body: r#"<path d="m16 6-8.414 8.586a2 2 0 0 0 2.829 2.829l8.414-8.586a4 4 0 1 0-5.657-5.657l-8.379 8.551a6 6 0 1 0 8.485 8.485l8.379-8.551" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_IMAGE: Icon = Icon {
    name: "t3-image",
    view: 24.0,
    body: r#"<rect width="18" height="18" x="3" y="3" rx="2" ry="2" stroke="currentColor" stroke-width="1.85" fill="none"/><circle cx="9" cy="9" r="2" stroke="currentColor" stroke-width="1.85" fill="none"/><path d="m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_CHEVRON_UP: Icon = Icon {
    name: "t3-chevron-up",
    view: 16.0,
    body: r#"<path d="M4.5 9.8L8 6.2L11.5 9.8" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_CHART: Icon = Icon {
    name: "t3-chart",
    view: 24.0,
    body: r#"<path d="M12 20V10M18 20V4M6 20v-4" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_ZAP: Icon = Icon {
    name: "t3-zap",
    view: 24.0,
    body: r#"<path d="M4 14a1 1 0 0 1-.78-1.63l9.9-10.2a.5.5 0 0 1 .86.46l-1.92 6.02A1 1 0 0 0 13 10h7a1 1 0 0 1 .78 1.63l-9.9 10.2a.5.5 0 0 1-.86-.46l1.92-6.02A1 1 0 0 0 11 14z" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Lucide `Flame` icon for the daily quota streak indicator in the usage status bar.
pub static ICON_FLAME: Icon = Icon {
    name: "t3-flame",
    view: 24.0,
    body: r#"<path d="M8.5 14.5A2.5 2.5 0 0 0 11 12c0-1.38-.5-2-1-3-1.072-2.143-.224-4.054 2-6 .5 2.5 2 4.9 4 6.5 2 1.6 3 3.5 3 5.5a7 7 0 1 1-14 0c0-1.153.433-2.294 1-3a2.5 2.5 0 0 0 2.5 2.5z" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_PANEL_BOTTOM: Icon = Icon {
    name: "t3-panel-bottom",
    view: 24.0,
    body: r#"<rect width="18" height="18" x="3" y="3" rx="2" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="M3 15h18" stroke="currentColor" stroke-width="1.8"/>"#,
};

pub static ICON_ARROW_LEFT: Icon = Icon {
    name: "t3-arrow-left",
    view: 24.0,
    body: r#"<path d="m12 19-7-7 7-7M19 12H5" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_ARROW_RIGHT: Icon = Icon {
    name: "t3-arrow-right",
    view: 24.0,
    body: r#"<path d="m12 5 7 7-7 7M5 12h14" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_HAMMER: Icon = Icon {
    name: "t3-hammer",
    view: 24.0,
    body: r#"<path d="m15 12-8.373 8.373a1 1 0 1 1-3-3L12 9M18 15l4-4M21.5 11.5l-1.914-1.914A2 2 0 0 1 19 8.172V7l-2.26-2.26a6 6 0 0 0-4.202-1.756L9 2.96l.92.82A6.18 6.18 0 0 1 12 8.4V10l2 2h1.172a2 2 0 0 1 1.414.586L18.5 14.5" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_EYE: Icon = Icon {
    name: "t3-eye",
    view: 24.0,
    body: r#"<path d="M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="12" cy="12" r="3" stroke="currentColor" stroke-width="1.8" fill="none"/>"#,
};

pub static ICON_EYE_OFF: Icon = Icon {
    name: "t3-eye-off",
    view: 24.0,
    body: r#"<path d="M10.733 5.076a10.744 10.744 0 0 1 11.205 6.575 1 1 0 0 1 0 .696 10.747 10.747 0 0 1-1.444 2.49M14.084 14.158a3 3 0 0 1-4.242-4.242M17.479 17.499a10.75 10.75 0 0 1-15.417-5.151 1 1 0 0 1 0-.696 10.75 10.75 0 0 1 4.446-5.143M2 2l20 20" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_KEY: Icon = Icon {
    name: "t3-key-round",
    view: 24.0,
    body: r#"<path d="M2.586 17.414A2 2 0 0 0 2 18.828V21a1 1 0 0 0 1 1h3a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h1a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h.172a2 2 0 0 0 1.414-.586l.814-.814a6.5 6.5 0 1 0-4-4z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="16.5" cy="7.5" r=".75" fill="currentColor"/>"#,
};

pub static ICON_LIST_TODO: Icon = Icon {
    name: "t3-list-todo",
    view: 24.0,
    body: r#"<rect x="3" y="5" width="6" height="6" rx="1" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="m3 17 2 2 4-4M13 6h8M13 12h8M13 18h8" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_ALARM_CLOCK: Icon = Icon {
    name: "t3-alarm-clock",
    view: 16.0,
    body: r#"<circle cx="8" cy="8.7" r="4.8" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M8 6.2V8.9L9.8 10M3.2 3.8L5 2.4M12.8 3.8L11 2.4" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_ALARM_OFF: Icon = Icon {
    name: "t3-alarm-off",
    view: 16.0,
    body: r#"<circle cx="8" cy="8.7" r="4.6" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M2.5 2.5L13.5 13.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/>"#,
};

/// Lucide `Bell` icon for the toolbar notifications activity trigger.
pub static ICON_BELL: Icon = Icon {
    name: "t3-bell",
    view: 24.0,
    body: r#"<path d="M10.268 21a2 2 0 0 0 3.464 0M3.262 15.326A1 1 0 0 0 4 17h16a1 1 0 0 0 .74-1.673C19.41 13.956 18 12.499 18 8A6 6 0 0 0 6 8c0 4.499-1.411 5.956-2.738 7.326" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_UNDO: Icon = Icon {
    name: "t3-undo",
    view: 16.0,
    body: r#"<path d="M5.5 4.5L2.8 7.2L5.5 9.9M3.2 7.2H9.6C11.4 7.2 12.8 8.6 12.8 10.4C12.8 12.2 11.4 13.4 9.6 13.4H6.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_MONITOR: Icon = Icon {
    name: "t3-monitor",
    view: 16.0,
    body: r#"<rect x="2.2" y="3.2" width="11.6" height="9.6" rx="2.0" stroke="currentColor" stroke-width="1.2" fill="none"/><circle cx="5.4" cy="9.8" r="0.7" fill="currentColor"/><circle cx="8" cy="9.8" r="0.7" fill="currentColor"/><circle cx="10.6" cy="9.8" r="0.7" fill="currentColor"/>"#,
};

pub static ICON_WRENCH: Icon = Icon {
    name: "t3-wrench",
    view: 16.0,
    body: r#"<path d="M10.2 3.4A3.1 3.1 0 0 0 6.5 7.4L3 10.9A1.5 1.5 0 1 0 5.1 13L8.6 9.5A3.1 3.1 0 0 0 12.6 5.8L10.8 7.6L8.4 5.2L10.2 3.4Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_CODE_EDITOR: Icon = Icon {
    name: "t3-code-editor",
    view: 16.0,
    body: r#"<path d="M5.2 4.8L2 8L5.2 11.2M10.8 4.8L14 8L10.8 11.2M9.2 3.5L6.8 12.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_EDITOR_ZED: Icon = Icon {
    name: "t3-editor-zed",
    view: 16.0,
    body: r#"<rect x="2.4" y="2.4" width="11.2" height="11.2" rx="1.8" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M5.4 6.2H10.6L5.4 10.4H10.6" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Glyph for the workspace card's "Open in ..." primary editor button.
pub fn editor_icon(editor_id: &str) -> &'static Icon {
    match editor_id {
        "file-manager" => &ICON_FOLDER,
        "zed" => &ICON_EDITOR_ZED,
        "antigravity" => &ICON_ANTIGRAVITY,
        _ => &ICON_CODE_EDITOR,
    }
}

pub static ICON_DOCK_CARD: Icon = Icon {
    name: "t3-dock-card",
    view: 16.0,
    body: r#"<rect x="2.5" y="2.5" width="11" height="11" rx="2" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M5.2 5.6H10.8M5.2 8H10.8M5.2 10.4H8.8" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub static ICON_MORE_HORIZONTAL: Icon = Icon {
    name: "t3-more-horizontal",
    view: 16.0,
    body: r#"<circle cx="4" cy="8" r="1.1" fill="currentColor"/><circle cx="8" cy="8" r="1.1" fill="currentColor"/><circle cx="12" cy="8" r="1.1" fill="currentColor"/>"#,
};

pub static ICON_CLOCK_HISTORY: Icon = Icon {
    name: "t3-clock-history",
    view: 16.0,
    body: r#"<path d="M3.2 8A4.8 4.8 0 1 0 4.6 4.6L3.2 6M3.2 3.4V6H5.8M8 5.4V8.2L10 9.4" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_FOLDER_GIT: Icon = Icon {
    name: "t3-folder-git",
    view: 16.0,
    body: r#"<path d="M2.5 4.2C2.5 3.5 3 3 3.7 3H6.4L7.7 4.4H12.3C13 4.4 13.5 4.9 13.5 5.6V11.8C13.5 12.5 13 13 12.3 13H3.7C3 13 2.5 12.5 2.5 11.8V4.2Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/><circle cx="6.3" cy="8.5" r="1" fill="currentColor"/><circle cx="10.2" cy="9.5" r="1" fill="currentColor"/><path d="M6.3 8.5H8.2C9.2 8.5 10.2 8.9 10.2 9.5" stroke="currentColor" stroke-width="1.1" fill="none"/>"#,
};

pub static ICON_CLAUDE: Icon = Icon {
    name: "t3-claude",
    view: 257.0,
    body: r#"<path fill="currentColor" d="m50.228 170.321 50.357-28.257.843-2.463-.843-1.361h-2.462l-8.426-.518-28.775-.778-24.952-1.037-24.175-1.296-6.092-1.297L0 125.796l.583-3.759 5.12-3.434 7.324.648 16.202 1.101 24.304 1.685 17.629 1.037 26.118 2.722h4.148l.583-1.685-1.426-1.037-1.101-1.037-25.147-17.045-27.22-18.017-14.258-10.37-7.713-5.25-3.888-4.925-1.685-10.758 7-7.713 9.397.649 2.398.648 9.527 7.323 20.35 15.75L94.817 91.9l3.889 3.24 1.555-1.102.195-.777-1.75-2.917-14.453-26.118-15.425-26.572-6.87-11.018-1.814-6.61c-.648-2.723-1.102-4.991-1.102-7.778l7.972-10.823L71.42 0 82.05 1.426l4.472 3.888 6.61 15.101 10.694 23.786 16.591 32.34 4.861 9.592 2.592 8.879.973 2.722h1.685v-1.556l1.36-18.211 2.528-22.36 2.463-28.776.843-8.1 4.018-9.722 7.971-5.25 6.222 2.981 5.12 7.324-.713 4.73-3.046 19.768-5.962 30.98-3.889 20.739h2.268l2.593-2.593 10.499-13.934 17.628-22.036 7.778-8.749 9.073-9.657 5.833-4.601h11.018l8.1 12.055-3.628 12.443-11.342 14.388-9.398 12.184-13.48 18.147-8.426 14.518.778 1.166 2.01-.194 30.46-6.481 16.462-2.982 19.637-3.37 8.88 4.148.971 4.213-3.5 8.62-20.998 5.184-24.628 4.926-36.682 8.685-.454.324.519.648 16.526 1.555 7.065.389h17.304l32.21 2.398 8.426 5.574 5.055 6.805-.843 5.184-12.962 6.611-17.498-4.148-40.83-9.721-14-3.5h-1.944v1.167l11.666 11.406 21.387 19.314 26.767 24.887 1.36 6.157-3.434 4.86-3.63-.518-23.526-17.693-9.073-7.972-20.545-17.304h-1.36v1.814l4.73 6.935 25.017 37.59 1.296 11.536-1.814 3.76-6.481 2.268-7.13-1.297-14.647-20.544-15.1-23.138-12.185-20.739-1.49.843-7.194 77.448-3.37 3.953-7.778 2.981-6.48-4.925-3.436-7.972 3.435-15.749 4.148-20.544 3.37-16.333 3.046-20.285 1.815-6.74-.13-.454-1.49.194-15.295 20.999-23.267 31.433-18.406 19.702-4.407 1.75-7.648-3.954.713-7.064 4.277-6.286 25.47-32.405 15.36-20.092 9.917-11.6-.065-1.686h-.583L44.07 198.125l-12.055 1.555-5.185-4.86.648-7.972 2.463-2.593 20.35-13.999-.064.065Z"/>"#,
};

pub static ICON_OPENAI: Icon = Icon {
    name: "t3-openai",
    view: 411.0,
    body: r#"<g transform="translate(-100 -100)"><path fill="currentColor" fill-rule="evenodd" d="M252.794 108.802C289.191 99.0484 326.265 110.305 351.148 135.135C385.113 126.072 422.85 134.862 449.492 161.505C476.136 188.149 484.925 225.888 475.862 259.85V259.854C500.696 284.735 511.95 321.81 502.198 358.207C492.447 394.602 464.161 421.084 430.215 430.217C421.083 464.162 394.603 492.448 358.206 502.199C321.812 511.951 284.734 500.693 259.852 475.864C225.887 484.927 188.15 476.137 161.507 449.495C134.864 422.851 126.073 385.111 135.136 351.149C110.304 326.266 99.0496 289.192 108.801 252.795C118.552 216.4 146.84 189.918 180.784 180.785C189.917 146.841 216.396 118.553 252.794 108.802ZM374.292 407.145C374.292 411.271 372.092 415.086 368.517 417.148L283.723 466.102C302.487 480.585 327.555 486.459 352.217 479.852C386.997 470.532 410.068 439.312 410.555 405.006V317.717C410.555 315.08 409.125 312.621 406.843 311.303L374.292 292.509V407.145ZM251.868 415.897C248.296 417.959 243.893 417.959 240.317 415.897L155.526 366.942C152.366 390.436 159.811 415.08 177.866 433.136H177.863C203.325 458.594 241.896 462.962 271.85 446.232L347.449 402.586C349.735 401.268 351.148 398.8 351.148 396.163V358.579L251.868 415.897ZM368.602 220.628C366.319 219.309 363.474 219.318 361.191 220.637L328.641 239.431L427.921 296.749C431.496 298.811 433.697 302.627 433.697 306.752V404.661C455.622 395.654 473.244 376.881 479.851 352.218C489.169 317.442 473.668 281.85 444.201 264.274L368.602 220.628ZM177.303 206.34C155.377 215.348 137.756 234.122 131.148 258.783C121.832 293.561 137.331 329.153 166.799 346.727L242.398 390.373C244.68 391.692 247.525 391.684 249.807 390.366L282.357 371.572L183.078 314.253C179.504 312.189 177.303 308.375 177.303 304.251V206.34ZM259.849 279.145V331.858L305.5 358.213L351.15 331.858V279.145L305.5 252.789L259.849 279.145ZM327.276 144.9C308.512 130.418 283.445 124.543 258.782 131.15C224.002 140.471 200.931 171.691 200.445 205.995V293.286C200.445 295.923 201.875 298.381 204.158 299.7L236.707 318.493V203.856C236.707 199.731 238.909 195.916 242.483 193.853L327.276 144.9ZM433.137 177.867C407.675 152.407 369.103 148.038 339.149 164.769L263.55 208.415C261.265 209.734 259.852 212.202 259.852 214.838V252.423L359.132 195.105C362.703 193.041 367.108 193.041 370.682 195.105L455.473 244.06C458.635 220.567 451.189 195.922 433.135 177.867H433.137Z"/></g>"#,
};

pub static ICON_ANTIGRAVITY: Icon = Icon {
    name: "t3-antigravity",
    view: 16.0,
    body: r#"<path d="M3.2 13.2C5.2 10.5 6.4 3.2 8 3.2C9.6 3.2 10.8 10.5 12.8 13.2C11.1 11.7 9.6 10.8 8 10.8C6.4 10.8 4.9 11.7 3.2 13.2Z" fill="currentColor"/>"#,
};

pub static ICON_GAUGE: Icon = Icon {
    name: "t3-gauge",
    view: 16.0,
    body: r#"<path d="M3 11.5A5.5 5.5 0 1 1 13 11.5M8 9.2L10.8 6.4" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" fill="none"/><circle cx="8" cy="9.4" r="1" fill="currentColor"/>"#,
};

/// Downward burndown line chart icon matching the Limits view toggle.
pub static ICON_TREND_DOWN: Icon = Icon {
    name: "t3-trend-down",
    view: 16.0,
    body: r#"<path d="M2.5 4.2L6.2 7.8L9.0 5.8L13.5 10.6M13.5 7.8V10.6H10.7M2.5 13H13.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_PR_MERGED: Icon = Icon {
    name: "t3-pr-merged",
    view: 16.0,
    body: r#"<circle cx="4.5" cy="4" r="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><circle cx="4.5" cy="12" r="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><circle cx="11.5" cy="12" r="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M4.5 5.5V10.5M4.5 5.5C4.5 8.8 11.5 7.6 11.5 10.5" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" fill="none"/>"#,
};

pub static ICON_PR_CLOSED: Icon = Icon {
    name: "t3-pr-closed",
    view: 16.0,
    body: r#"<circle cx="4.5" cy="4" r="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><circle cx="4.5" cy="12" r="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><circle cx="11.5" cy="12" r="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M4.5 5.5V10.5M11.5 10.5V7.4M9.9 2.6L13.1 5.4M13.1 2.6L9.9 5.4" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" fill="none"/>"#,
};

pub static ICON_MAXIMIZE: Icon = Icon {
    name: "t3-maximize",
    view: 16.0,
    body: r#"<path d="M9.5 3H13V6.5M13 3L8.8 7.2M6.5 13H3V9.5M3 13L7.2 8.8" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_MINIMIZE: Icon = Icon {
    name: "t3-minimize",
    view: 16.0,
    body: r#"<path d="M13 6.5H9.5V3M9.5 6.5L13 3M3 9.5H6.5V13M6.5 9.5L3 13" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_SLASH: Icon = Icon {
    name: "t3-slash",
    view: 16.0,
    body: r#"<path d="M10.2 3L5.8 13" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};

pub static ICON_CHECK_CIRCLE: Icon = Icon {
    name: "t3-check-circle",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M5.6 8.2L7.2 9.8L10.6 6.2" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Putting the draft away: an arrow into a tray.
pub static ICON_STASH: Icon = Icon {
    name: "t3-stash",
    view: 16.0,
    body: r#"<path d="M8 2.6V8.6M5.4 6.2L8 8.8L10.6 6.2M2.8 9.6V12C2.8 12.7 3.3 13.2 4 13.2H12C12.7 13.2 13.2 12.7 13.2 12V9.6" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// The drafts put away: pages behind a page.
pub static ICON_STASHED: Icon = Icon {
    name: "t3-stashed",
    view: 16.0,
    body: r#"<rect x="2.6" y="7" width="10.8" height="6.2" rx="1.4" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M4 4.9H12M5.4 2.8H10.6" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" fill="none"/>"#,
};

/// Letting someone else in: a person and a plus.
pub static ICON_GUEST: Icon = Icon {
    name: "t3-guest",
    view: 16.0,
    body: r#"<circle cx="6.4" cy="5.2" r="2.4" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M2.2 13.2C2.2 10.8 4 9.4 6.4 9.4C8.8 9.4 10.6 10.8 10.6 13.2M12.4 5.4V9.4M10.4 7.4H14.4" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" fill="none"/>"#,
};

/// The tree of a workspace's files, beside the open one.
pub static ICON_FILE_TREE: Icon = Icon {
    name: "t3-file-tree",
    view: 16.0,
    body: r#"<path d="M3.2 2.8V10.6C3.2 11.4 3.8 12 4.6 12H6.6M3.2 5.6H6.6M9 5.6H13M9 12H13" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Something waits on the user: a triangle with an exclamation mark.
pub static ICON_ALERT: Icon = Icon {
    name: "t3-alert",
    view: 16.0,
    body: r#"<path d="M7.1 3.1C7.5 2.4 8.5 2.4 8.9 3.1L13.7 11.6C14.1 12.3 13.6 13.2 12.8 13.2H3.2C2.4 13.2 1.9 12.3 2.3 11.6L7.1 3.1Z" stroke="currentColor" stroke-width="1.25" stroke-linejoin="round" fill="none"/><path d="M8 6.4V9" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/><circle cx="8" cy="11" r="0.8" fill="currentColor"/>"#,
};

pub static ICON_MIC: Icon = Icon {
    name: "t3-mic",
    view: 16.0,
    body: r#"<rect x="6" y="2.4" width="4" height="6.8" rx="2" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M4 7.6A4 4 0 0 0 12 7.6M8 11.6V13.8M5.8 13.8H10.2" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" fill="none"/>"#,
};

pub static ICON_PEN: Icon = Icon {
    name: "t3-pen",
    view: 16.0,
    body: r#"<path d="M11.3 2.9L13.1 4.7L5.6 12.2L3 13L3.8 10.4L11.3 2.9Z" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_QUOTE: Icon = Icon {
    name: "t3-quote",
    view: 16.0,
    body: r#"<path d="M3.2 7.5H6.4V11.2H3.2V7.5ZM3.2 7.5C3.2 5.4 4.4 4.2 6.2 3.8M9.6 7.5H12.8V11.2H9.6V7.5ZM9.6 7.5C9.6 5.4 10.8 4.2 12.6 3.8" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_CPU: Icon = Icon {
    name: "t3-cpu",
    view: 16.0,
    body: r#"<rect x="4.5" y="4.5" width="7" height="7" rx="1.2" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M6.5 2.4V4.5M9.5 2.4V4.5M6.5 11.5V13.6M9.5 11.5V13.6M2.4 6.5H4.5M2.4 9.5H4.5M11.5 6.5H13.6M11.5 9.5H13.6" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"#,
};

pub static ICON_EXTERNAL: Icon = Icon {
    name: "t3-external",
    view: 16.0,
    body: r#"<path d="M9.5 3H13V6.5M13 3L7.5 8.5M11.8 9.2V12C11.8 12.6 11.3 13 10.7 13H4C3.4 13 3 12.6 3 12V5.3C3 4.7 3.4 4.2 4 4.2H6.8" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Lucide `TriangleAlert` icon matching Electron's `PullRequestGlyph.conflicting`.
pub static ICON_ALERT_TRIANGLE: Icon = Icon {
    name: "t3-alert-triangle",
    view: 24.0,
    body: r#"<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3Z" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M12 9v4" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/><path d="M12 17h.01" stroke="currentColor" stroke-width="2.1" stroke-linecap="round"/>"#,
};

/// Lucide `ArrowUp` and `ArrowDown` icons.
pub static ICON_ARROW_UP: Icon = Icon {
    name: "t3-arrow-up",
    view: 24.0,
    body: r#"<path d="m5 12 7-7 7 7M12 19V5" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static ICON_ARROW_DOWN: Icon = Icon {
    name: "t3-arrow-down",
    view: 24.0,
    body: r#"<path d="M12 5v14m7-7-7 7-7-7" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Lucide `Inbox` icon.
pub static ICON_INBOX: Icon = Icon {
    name: "t3-inbox",
    view: 24.0,
    body: r#"<path d="M22 12h-6l-2 3h-4l-2-3H2" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11Z" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Lucide `Mail` icon.
pub static ICON_MAIL: Icon = Icon {
    name: "t3-mail",
    view: 24.0,
    body: r#"<rect width="20" height="16" x="2" y="4" rx="2" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="m22 7-8.97 5.7a1.94 1.94 0 0 1-2.06 0L2 7" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Lucide `MailOpen` icon.
pub static ICON_MAIL_OPEN: Icon = Icon {
    name: "t3-mail-open",
    view: 24.0,
    body: r#"<path d="M21.2 8.4c.5.38.8.97.8 1.6v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V10a2 2 0 0 1 .8-1.6l8-6a2 2 0 0 1 2.4 0l8 6Z" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="m22 10-8.97 5.7a1.94 1.94 0 0 1-2.06 0L2 10" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Lucide `Share` icon (box with upward arrow).
pub static ICON_SHARE: Icon = Icon {
    name: "t3-share",
    view: 24.0,
    body: r#"<path d="M12 2v13" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="m16 6-4-4-4 4" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M4 12v8a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-8" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Colors for what usage is made of. Each differs from its neighbors in a share bar, also for
/// color-blind readers, and none is a provider's.
pub struct UsageColors {
    pub input: Color,
    pub cache_read: Color,
    pub cache_write: Color,
    /// Thinking is output too, so it takes a shade of its color.
    pub thinking: Color,
    pub output: Color,
    pub human_time: Color,
    pub agent_time: Color,
}

pub fn usage_colors(dark: bool) -> UsageColors {
    let (blue, aqua, gold, plum, pink) = if dark {
        (0x338ced, 0x00a888, 0xd28e05, 0xa83c70, 0xea689e)
    } else {
        (0x257de0, 0x00907a, 0xb87a00, 0xe27aa8, 0xb02d67)
    };
    UsageColors {
        input: Color::srgb(blue),
        cache_read: Color::srgb(aqua),
        cache_write: Color::srgb(gold),
        thinking: Color::srgb(plum),
        output: Color::srgb(pink),
        human_time: Color::srgb(aqua),
        agent_time: Color::srgb(blue),
    }
}

/// Exact provider presentation color matching `apps/web/src/components/usage/usageProviders.ts`.
pub fn provider_color(provider: &str, dark: bool) -> Color {
    let lower = provider.to_ascii_lowercase();
    if lower.contains("claude") {
        hex("#d97757").unwrap_or(Color::WHITE)
    } else if lower.contains("codex") || lower.contains("openai") {
        if dark {
            hex("#f5f5f5").unwrap_or(Color::WHITE)
        } else {
            hex("#141414").unwrap_or(Color::BLACK)
        }
    } else if lower.contains("antigravity") {
        hex("#8c7bd1").unwrap_or(Color::WHITE)
    } else if lower.contains("opencode") {
        hex("#5b9bbd").unwrap_or(Color::WHITE)
    } else if lower == "pi" || lower.starts_with("pi-") {
        hex("#4d9f8a").unwrap_or(Color::WHITE)
    } else if lower.contains("copilot") {
        hex("#be62bb").unwrap_or(Color::WHITE)
    } else if lower.contains("muse") {
        hex("#0866ff").unwrap_or(Color::WHITE)
    } else if lower.contains("cursor") {
        hex("#8b8b8b").unwrap_or(Color::WHITE)
    } else if lower.contains("grok") {
        if dark {
            hex("#a8a8a8").unwrap_or(Color::WHITE)
        } else {
            hex("#5a5a5a").unwrap_or(Color::BLACK)
        }
    } else {
        hex("#346bf1").unwrap_or(Color::WHITE)
    }
}

/// Chart-tuned provider presentation color: keeps upstream icon hues intact via
/// [`provider_color`], while softening Codex's stark monochrome (`#f5f5f5` / `#141414`) so stacked
/// usage bars stay balanced against Claude and Antigravity.
pub fn provider_chart_color(provider: &str, dark: bool) -> Color {
    let lower = provider.to_ascii_lowercase();
    if lower.contains("codex") || lower.contains("openai") {
        if dark {
            hex("#c9c9d4").unwrap_or(Color::WHITE)
        } else {
            hex("#3f3f4a").unwrap_or(Color::BLACK)
        }
    } else {
        provider_color(provider, dark)
    }
}

pub fn provider_display_name(provider: &str) -> &str {
    let lower = provider.to_ascii_lowercase();
    if lower.contains("claude") {
        "Claude Code"
    } else if lower.contains("codex") {
        "Codex"
    } else if lower.contains("antigravity") {
        "Antigravity"
    } else if lower.contains("opencode") {
        "OpenCode"
    } else if lower == "pi" {
        "Pi"
    } else if lower.contains("copilot") {
        "GitHub Copilot"
    } else if lower.contains("muse") {
        "Muse Code"
    } else if lower.contains("grok") {
        "Grok Build (legacy ACP)"
    } else if lower.contains("cursor") {
        "Grok Build"
    } else {
        provider
    }
}

/// Compact provider mark used in sidebar rows and usage lists.
pub fn provider_badge_mark(provider: &str, size: f32, dark: bool, k: &Kit) -> El {
    let lower = provider.to_ascii_lowercase();
    let color = provider_color(provider, dark);
    if lower.contains("antigravity") {
        return row()
            .size(size, size)
            .center()
            .child(rune::icon(&ICON_ANTIGRAVITY, size).color(color));
    }
    let brand = if lower.contains("claude") {
        Some(&ICON_CLAUDE)
    } else if lower.contains("codex") || lower.contains("openai") {
        Some(&ICON_OPENAI)
    } else {
        None
    };
    if let Some(mark) = brand {
        return row()
            .size(size, size)
            .center()
            .child(rune::icon(mark, size - 1.0).color(color));
    }
    let initial = provider.chars().next().unwrap_or('?').to_uppercase().to_string();
    let ch = if lower.contains("opencode") {
        "OC"
    } else if lower == "pi" || lower.starts_with("pi-") {
        "π"
    } else if lower.contains("copilot") {
        "CP"
    } else if lower.contains("muse") {
        "M"
    } else if lower.contains("grok") || lower.contains("cursor") {
        "G"
    } else {
        initial.as_str()
    };
    let mut font = k.ty.small_medium;
    font.size = (size * 0.56).clamp(8.5, 11.0);
    row()
        .size(size, size)
        .radius(size * 0.28)
        .center()
        .fill(color.alpha(0.16))
        .child(text(ch.to_owned()).font(font).color(color))
}

pub fn runtime_mode_label(mode: &str) -> &str {
    match mode {
        "full-access" => "Full access",
        "auto-accept-edits" => "Auto edits",
        "approval-required" => "Supervised",
        "auto" => "Auto",
        "default" | "" => "Default",
        other => other,
    }
}

/// "macOS, arm64" from the server's "darwin" and "aarch64".
pub fn platform_label(os: &str, arch: &str) -> String {
    let os = match os {
        "darwin" | "macos" => "macOS".to_owned(),
        "win32" => "Windows".to_owned(),
        other => sentence_case(other),
    };
    let arch = match arch {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    match (os.is_empty(), arch.is_empty()) {
        (true, true) => "Unknown".to_owned(),
        (true, false) => arch.to_owned(),
        (false, true) => os,
        (false, false) => format!("{os}, {arch}"),
    }
}

/// What a thread is doing in a word: what it needs from you first, then whether it's running.
pub fn thread_state(thread: &crate::protocol::ThreadShell, k: &Kit) -> (&'static str, Color) {
    let c = &k.c;
    if let Some(attention) = thread_attention(thread, k) {
        attention
    } else if thread.is_waiting() {
        ("Waiting", c.text_muted)
    } else if thread.is_busy() {
        ("Working", c.text_accent)
    } else {
        ("Done", c.success.fg)
    }
}

/// [`thread_attention`], or what the thread's subagent or side chat asks. That comes after what
/// the thread asks itself and before its failures, which can wait.
pub fn thread_attention_with(
    thread: &crate::protocol::ThreadShell,
    child: Option<&crate::protocol::ThreadShell>,
    k: &Kit,
) -> Option<(&'static str, Color)> {
    let child = child.filter(|_| !thread.is_waiting_on_user());
    child.and_then(|child| thread_attention(child, k)).or_else(|| thread_attention(thread, k))
}

pub fn thread_attention(
    thread: &crate::protocol::ThreadShell,
    k: &Kit,
) -> Option<(&'static str, Color)> {
    let c = &k.c;
    if let Some(req) = &thread.pending_runtime_request {
        return Some(match req.request_kind.as_deref() {
            Some("user_input" | "user-input") => ("Input", c.info.fg),
            Some("secret") => ("Secret", c.warning.fg),
            Some("dynamic_tool_call" | "auth_refresh") => ("Needs you", c.info.fg),
            _ => ("Approval", c.warning.fg),
        });
    }
    if thread.waits_on_user_action()
        || (!thread.is_busy() && !thread.is_waiting() && thread.has_unseen_permission_denial())
    {
        Some(("Needs you", c.info.fg))
    } else if matches!(thread.status.as_str(), "error" | "failed") || thread.last_error.is_some() {
        Some(("Failed", c.danger.fg))
    } else {
        None
    }
}

/// Calibrates `rune_kit::Kit` for r3's default dark ("Graphite") and light palettes:
/// dark uses `#16181c` sidebar/chrome, `#1d2026` canvas, `#252931` cards/code, `#2f343f` bubbles,
/// `#dee2ea` prose / `#f4f6f9` headings / `#bac1cf` muted, `#346bf1` accent, and `#6cb4ff` links.
pub fn t3_kit(dark: bool) -> Kit {
    thread_local! {
        static KIT_CACHE: RefCell<(Option<Kit>, Option<Kit>)> = const { RefCell::new((None, None)) };
    }
    KIT_CACHE.with(|cache| {
        let mut slot = cache.borrow_mut();
        if dark {
            slot.0.get_or_insert_with(|| build_t3_kit(true)).clone()
        } else {
            slot.1.get_or_insert_with(|| build_t3_kit(false)).clone()
        }
    })
}

fn build_t3_kit(dark: bool) -> Kit {
    let mut k = build_t3_palette(dark);
    // The kit gives knobs the text color, which is a black knob on a blue track in the light theme.
    k.c.knob = Color::WHITE;
    k.c.knob_on = Color::WHITE;
    apply_t3_elevation(&mut k);
    k.metrics.segmented = Some(SegmentedMetrics {
        padding_x: 10.0,
        radius: 8.0,
        inset: 2.0,
        gap: 2.0,
        ..SegmentedMetrics::kit(&k)
    });
    k.metrics.segmented_look = Some(segmented_look(&k));
    k.metrics.badge = Some(BadgeMetrics {
        height: 18.0,
        padding_x: 6.0,
        radius: 4.0,
        ..BadgeMetrics::kit(&k)
    });
    k
}

/// Standard 3-tier elevation recipes calibrated for dark and light modes.
/// Leaves out outer spread rings so each surface controls its hairline via `.border(...)` and
/// user customization border rules continue to work cleanly.
pub fn apply_t3_elevation(k: &mut Kit) {
    if is_dark(k) {
        k.elevation.raised = vec![
            Shadow { y: 1.0, blur: 2.0, color: Color::BLACK.alpha(0.30), ..Shadow::default() },
            Shadow {
                y: 1.0,
                blur: 0.5,
                color: Color::WHITE.alpha(0.04),
                inset: true,
                ..Shadow::default()
            },
        ];
        k.elevation.floating = vec![
            Shadow { y: 2.0, blur: 6.0, color: Color::BLACK.alpha(0.30), ..Shadow::default() },
            Shadow { y: 12.0, blur: 32.0, color: Color::BLACK.alpha(0.45), ..Shadow::default() },
            Shadow {
                y: 1.0,
                blur: 0.5,
                color: Color::WHITE.alpha(0.05),
                inset: true,
                ..Shadow::default()
            },
        ];
        k.elevation.overlay = vec![
            Shadow { y: 4.0, blur: 12.0, color: Color::BLACK.alpha(0.35), ..Shadow::default() },
            Shadow { y: 24.0, blur: 64.0, color: Color::BLACK.alpha(0.55), ..Shadow::default() },
            Shadow {
                y: 1.0,
                blur: 0.5,
                color: Color::WHITE.alpha(0.06),
                inset: true,
                ..Shadow::default()
            },
        ];
    } else {
        k.elevation.raised = vec![Shadow {
            y: 1.0,
            blur: 2.0,
            color: Color::BLACK.alpha(0.06),
            ..Shadow::default()
        }];
        k.elevation.floating = vec![
            Shadow { y: 2.0, blur: 6.0, color: Color::BLACK.alpha(0.06), ..Shadow::default() },
            Shadow { y: 12.0, blur: 32.0, color: Color::BLACK.alpha(0.12), ..Shadow::default() },
        ];
        k.elevation.overlay = vec![
            Shadow { y: 4.0, blur: 12.0, color: Color::BLACK.alpha(0.08), ..Shadow::default() },
            Shadow { y: 24.0, blur: 64.0, color: Color::BLACK.alpha(0.18), ..Shadow::default() },
        ];
    }
}

fn apply_shadow_layers(mut e: El, layers: &[Shadow]) -> El {
    for &s in layers.iter().rev() {
        e = if s.inset || s.spread != 0.0 {
            e.box_shadow(s)
        } else {
            e.drop_shadow(s.x, s.y, s.blur, s.color)
        };
    }
    e
}

/// Subtle raised elevation for composer cards, active pill thumbs, and grounded cards.
pub fn elevate_raised(e: El, k: &Kit) -> El {
    apply_shadow_layers(e, &k.elevation.raised)
}

/// Floating elevation for menus, pickers, toasts, and the floating thread workspace card.
pub fn elevate_floating(e: El, k: &Kit) -> El {
    apply_shadow_layers(e, &k.elevation.floating)
}

/// Modal overlay elevation for Command Palette, Settings, Connect, and approval dialogs.
pub fn elevate_overlay(e: El, k: &Kit) -> El {
    apply_shadow_layers(e, &k.elevation.overlay)
}

/// How a segmented control is drawn, in the colors of `k`.
/// Follows macOS depth semantics: a recessed track with a lifted thumb (`layer_01` white on
/// `layer_02` groove in light mode; `layer_02` on `bg_deep` groove in dark mode).
pub fn segmented_look(k: &Kit) -> SegmentedLook {
    if is_dark(k) {
        SegmentedLook {
            track_fill: k.c.bg_deep,
            track_border_width: 1.0,
            track_border_color: k.c.border_weak,
            indicator_fill: k.c.layer_02,
            indicator_border_width: 0.5,
            indicator_border_color: Color::WHITE.alpha(0.08),
            active_ink: k.c.text_strong,
            inactive_ink: k.c.text_muted,
            ..SegmentedLook::kit(k)
        }
    } else {
        SegmentedLook {
            track_fill: k.c.layer_02,
            track_border_width: 1.0,
            track_border_color: k.c.border_muted,
            indicator_fill: k.c.layer_01,
            indicator_border_width: 0.5,
            indicator_border_color: Color::BLACK.alpha(0.08),
            active_ink: k.c.text_strong,
            inactive_ink: k.c.text_muted,
            ..SegmentedLook::kit(k)
        }
    }
}

fn build_t3_palette(dark: bool) -> Kit {
    let mut k = if dark {
        let accent = hex("#346bf1").unwrap_or_else(|| oklch(0.571, 0.21, 264.0));
        let link = hex("#6cb4ff").unwrap_or(accent);
        let mut k = Kit::from_palette_focus(
            PaletteSeed {
                bg: hex("#1d2026").unwrap_or(Color::BLACK),
                fg: hex("#dee2ea").unwrap_or(Color::WHITE),
                accent,
            },
            PaletteFocus::Accent,
        );
        // Graphite dark surface ladder: lifted studio-neutral chrome (`#16181c`),
        // main canvas (`#1d2026`), cards/composer (`#252931`), raised pills/bubbles (`#2f343f`).
        k.c.page = hex("#1d2026").unwrap_or(Color::BLACK);
        k.c.bg_deep = hex("#1d2026").unwrap_or(Color::BLACK);
        k.c.bg_base = hex("#16181c").unwrap_or(Color::BLACK);
        k.c.layer_01 = hex("#252931").unwrap_or(k.c.layer_01);
        k.c.layer_02 = hex("#2f343f").unwrap_or(k.c.layer_02);
        k.c.layer_03 = hex("#383e4b").unwrap_or(k.c.layer_03);
        k.c.layer_04 = hex("#444b5a").unwrap_or(k.c.layer_04);
        // The kit rings neutral buttons in `border_base`; the fill lifts them off a card.
        k.c.bg_button_neutral = k.c.layer_02;
        k.c.surface_base = hex("#1d2026").unwrap_or(k.c.surface_base);
        k.c.surface_raised = hex("#252931").unwrap_or(k.c.surface_raised);
        k.c.surface_weak = hex("#2f343f").unwrap_or(k.c.surface_weak);
        k.c.surface_float = hex("#292d36").unwrap_or(k.c.surface_float);

        // Crisp graphite borders with readable separation across panes, cards, and inputs.
        k.c.border_muted = hex("#292d36").unwrap_or(k.c.border_muted);
        k.c.border_weak = hex("#333844").unwrap_or(k.c.border_weak);
        k.c.border_base = hex("#464d5d").unwrap_or(k.c.border_base);
        k.c.border_strong = hex("#5e677b").unwrap_or(k.c.border_strong);
        k.c.border_focus = accent;

        // Even 4-step dark ink ladder: clear separation across strong / base / muted / faint while
        // every level clears WCAG AA (>= 4.5:1) even on `layer_03`.
        k.c.text_strong = hex("#f4f6f9").unwrap_or(k.c.text_strong);
        k.c.text_base = hex("#dee2ea").unwrap_or(k.c.text_base);
        k.c.text_muted = hex("#bac1cf").unwrap_or(k.c.text_muted);
        k.c.text_faint = hex("#a2aab9").unwrap_or(k.c.text_faint);
        k.c.text_accent = link;
        k.c.icon_muted = hex("#aeb6c5").unwrap_or(k.c.icon_muted);
        k.c.icon_accent = link;
        k.c.bg_accent = accent;

        // Laid over whatever is under them, so hovering always lifts: an opaque step would
        // darken a button already lighter than it.
        k.c.hover = Color::WHITE.alpha(0.07);
        k.c.pressed = Color::WHITE.alpha(0.12);
        k.c.scrim = Color::BLACK.alpha(0.56);
        k.c.success.fg = hex("#4ade80").unwrap_or(k.c.success.fg);
        k.c.warning.fg = hex("#fbbf24").unwrap_or(k.c.warning.fg);
        k.c.danger.fg = hex("#f87171").unwrap_or(k.c.danger.fg);
        k.c.info.fg = link;

        // Markdown link & inline code roles calibrated for Graphite (`#6cb4ff` links, neutral code ink).
        k.roles.link = Some(link);
        k.roles.code = Some(k.c.text_base);
        k
    } else {
        let accent = hex("#1b4ed8").unwrap_or_else(|| oklch(0.488, 0.217, 264.0));
        let mut k = Kit::from_palette_focus(
            PaletteSeed {
                bg: hex("#f6f6f9").unwrap_or(Color::WHITE),
                fg: hex("#18181b").unwrap_or(Color::BLACK),
                accent,
            },
            PaletteFocus::Accent,
        );
        // High-contrast light surface ladder: crisp `#ffffff` cards lifted cleanly off `#f6f6f9` canvas
        // and `#ededf2` sidebar, with `#e6e6ee` bubbles and quiet neutral borders.
        k.c.page = hex("#f6f6f9").unwrap_or(k.c.page);
        k.c.bg_deep = hex("#f6f6f9").unwrap_or(k.c.bg_deep);
        k.c.bg_base = hex("#ededf2").unwrap_or(k.c.bg_base);
        k.c.layer_01 = Color::WHITE;
        k.c.layer_02 = hex("#e6e6ee").unwrap_or(k.c.layer_02);
        k.c.layer_03 = hex("#d8d8e3").unwrap_or(k.c.layer_03);
        k.c.layer_04 = hex("#cacad8").unwrap_or(k.c.layer_04);
        k.c.bg_button_neutral = Color::WHITE;
        k.c.surface_base = hex("#f6f6f9").unwrap_or(k.c.surface_base);
        k.c.surface_raised = Color::WHITE;
        k.c.surface_weak = hex("#e6e6ee").unwrap_or(k.c.surface_weak);
        k.c.surface_float = Color::WHITE;
        k.c.border_muted = hex("#e0e0e6").unwrap_or(k.c.border_muted);
        k.c.border_weak = hex("#d6d6de").unwrap_or(k.c.border_weak);
        k.c.border_base = hex("#c4c4cc").unwrap_or(k.c.border_base);
        k.c.border_strong = hex("#9a9aa6").unwrap_or(k.c.border_strong);
        k.c.border_focus = accent;
        k.c.bg_accent = accent;
        k.c.text_strong = hex("#09090b").unwrap_or(k.c.text_strong);
        k.c.text_base = hex("#18181b").unwrap_or(k.c.text_base);
        k.c.text_muted = hex("#44444e").unwrap_or(k.c.text_muted);
        k.c.text_faint = hex("#5b5b68").unwrap_or(k.c.text_faint);
        k.c.text_accent = accent;
        k.c.icon_muted = hex("#4c4c57").unwrap_or(k.c.icon_muted);
        k.c.icon_accent = accent;
        k.c.hover = Color::BLACK.alpha(0.07);
        k.c.pressed = Color::BLACK.alpha(0.13);
        k.c.success.fg = hex("#047857").unwrap_or(k.c.success.fg);
        k.c.warning.fg = hex("#92400e").unwrap_or(k.c.warning.fg);
        k.c.danger.fg = hex("#b91c1c").unwrap_or(k.c.danger.fg);
        k.c.info.fg = accent;
        k.c.scrim = Color::BLACK.alpha(0.32);

        k.roles.link = Some(accent);
        k.roles.code = Some(hex("#18181b").unwrap_or(k.c.text_base));
        k
    };

    // Match Electron thread prose & monospace sizing (`text-sm leading-relaxed`, 12.5px mono),
    // and establish a legible 12/16 metadata tier (`text_xsmall`) between 11px micro badges and
    // 13px UI copy.
    k.ty.body = rune::TextStyle::new(14.0, 400.0).lh(22.75);
    k.ty.body_medium = rune::TextStyle::new(14.0, 500.0).lh(22.75);
    k.ty.text_xsmall = rune::TextStyle::new(12.0, 400.0).lh(16.0);
    k.ty.text_xsmall_medium = rune::TextStyle::new(12.0, 500.0).lh(16.0);
    k.ty.mono = rune::TextStyle::new(12.5, 400.0).lh(19.5).mono();
    k.radius.xs = 4.0;
    k.radius.sm = 6.0;
    k.radius.md = 8.0;
    k.radius.lg = 12.0;
    k.radius.xl = 16.0;
    k
}

/// Editorial chat column max-width matching `--chat-content-max-width: 46rem` (736px).
pub const CHAT_COLUMN_MAX_WIDTH: f32 = 736.0;

/// Standard inline control height ladder (compact / toolbar / medium / primary).
pub const CONTROL_H_SM: f32 = 24.0;
pub const CONTROL_H_TOOLBAR: f32 = 28.0;
pub const CONTROL_H_MD: f32 = 30.0;
pub const CONTROL_H_LG: f32 = 32.0;

/// Readable 12/16 metadata type tier (timestamps, status labels, counts, descriptions).
pub fn meta_font(k: &Kit) -> TextStyle {
    k.ty.text_xsmall
}

/// Medium-weight 12/16 metadata type tier.
pub fn meta_medium_font(k: &Kit) -> TextStyle {
    k.ty.text_xsmall_medium
}

/// Secondary monospace style derived from `k.ty.mono` so custom user `mono_font` overrides apply
/// everywhere (logs, code headers, diffs, paths) instead of falling back to generic system mono.
pub fn mono_small(k: &Kit) -> TextStyle {
    TextStyle { size: k.text_size(12.0), line_height: k.text_size(17.5), ..k.ty.mono }
}

/// Compact 11/14 monospace style derived from `k.ty.mono` for keycaps and tight badges.
pub fn mono_tiny(k: &Kit) -> TextStyle {
    TextStyle { size: k.text_size(11.0), line_height: k.text_size(14.0), ..k.ty.mono }
}

/// Proportional text element rendered with OpenType tabular figures (`tnum`) for crisp, jitter-free
/// KPIs, timers, counters, and diff statistics.
pub fn num(label: impl Into<String>, style: TextStyle, color: Color) -> El {
    text(label.into())
        .font(style)
        .color(color)
        .font_features([(*b"tnum", 1)])
        .shrink_by(0.0)
}

pub fn project_hue(name: &str) -> f32 {
    let hash = name
        .bytes()
        .fold(0u32, |acc, b| acc.wrapping_mul(31).wrapping_add(u32::from(b)));
    (hash % 360) as f32
}

pub fn status_dot(color: Color) -> El {
    el().size(7.0, 7.0).radius(3.5).fill(color)
}

/// A status in words: a dot and plain text in the status's color.
pub fn status_label(label: impl Into<String>, color: Color, k: &Kit) -> El {
    row()
        .gap(5.0)
        .center_y()
        .shrink_by(0.0)
        .child(status_dot(color))
        .child(status_text(label, color, k))
}

/// [`status_label`] for a row that already starts with its dot.
pub fn status_text(label: impl Into<String>, color: Color, k: &Kit) -> El {
    text(label.into()).font(meta_medium_font(k)).color(color).shrink_by(0.0)
}

/// Small text set for reading over more than one line. The kit's small type is spaced for
/// single-line labels.
pub fn small_prose(k: &Kit) -> rune::TextStyle {
    TextStyle { line_height: k.text_size(17.0), ..k.ty.text_xsmall }
}

/// Pulls a borderless button at the end of a row out by its own padding, so that its label,
/// not its invisible edge, lines up with the content below.
pub fn flush_end(button: El, k: &Kit) -> El {
    let sizes = k.metrics.button.unwrap_or_else(|| rune_kit::ButtonMetrics::kit(k));
    button.mr(-sizes.small.padding_x)
}

/// A quiet fact beside a title: a count, a version, a schedule.
pub fn meta_text(label: impl Into<String>, k: &Kit) -> El {
    text(label.into()).font(meta_font(k)).color(k.c.text_muted).shrink_by(0.0)
}

/// Low-emphasis metadata (timestamps, paths, secondary counts) using the faint ink tier.
pub fn faint_meta(label: impl Into<String>, k: &Kit) -> El {
    text(label.into()).font(meta_font(k)).color(k.c.text_faint).shrink_by(0.0)
}

/// `waiting_for_input` or `full-access` from the server, as words: `Waiting for input`.
pub fn sentence_case(raw: &str) -> String {
    let spaced = raw.replace(['_', '-'], " ");
    let mut chars = spaced.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// `12345` as `12,345`.
pub fn group_digits(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Formats a count with its singular or plural noun, e.g. `1 file` / `3 files`.
pub fn count_label(n: usize, singular: &str, plural: &str) -> String {
    format!("{n} {}", if n == 1 { singular } else { plural })
}

/// Fast non-cryptographic 64-bit hasher for UI memo keys (avoids SipHash overhead on hot
/// per-frame view-hashing paths).
#[derive(Clone, Copy, Default)]
pub struct FastHasher(u64);

impl FastHasher {
    const K: u64 = 0x517cc1b727220a95;

    #[inline]
    pub const fn new() -> Self {
        Self(0)
    }

    #[inline]
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(Self::K);
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        let mut h = self.0;
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51afd7ed558ccd);
        h ^= h >> 33;
        h = h.wrapping_mul(0xc4ceb9fe1a85ec53);
        h ^= h >> 33;
        h
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rem) = bytes.as_chunks::<8>();
        for &chunk in chunks {
            self.add(u64::from_ne_bytes(chunk));
        }
        if !rem.is_empty() {
            let mut tail = [0u8; 8];
            tail[..rem.len()].copy_from_slice(rem);
            self.add(u64::from_ne_bytes(tail) ^ (rem.len() as u64));
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add(u64::from(i));
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.add(u64::from(i));
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add(u64::from(i));
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
}

/// Hashes an unordered collection (`HashMap` / `HashSet`) into `h` independently of iteration
/// order by feeding `len` and the XOR of per-item hashes.
pub fn hash_unordered<H, I, F>(len: usize, items: I, h: &mut H, mut f: F)
where
    H: Hasher + Default,
    I: IntoIterator,
    F: FnMut(I::Item, &mut H),
{
    len.hash(h);
    if len == 0 {
        return;
    }
    let mut xor = 0u64;
    for item in items {
        let mut ih = H::default();
        f(item, &mut ih);
        xor ^= ih.finish();
    }
    xor.hash(h);
}

/// Lines added and removed, the same way everywhere: `+1,204 −38`. A side with no lines is quiet.
pub fn diff_stat(added: usize, removed: usize, k: &Kit) -> El {
    let c = &k.c;
    let side = |sign: char, n: usize, color: Color| {
        num(
            format!("{sign}{}", group_digits(n as u64)),
            meta_medium_font(k),
            if n > 0 { color } else { c.text_faint },
        )
    };
    row()
        .gap(6.0)
        .center_y()
        .shrink_by(0.0)
        .child(side('+', added, c.success.fg))
        .child(side('−', removed, c.danger.fg))
}

/// A quiet heading over a group of rows, with how many there are when that helps.
pub fn group_label(label: impl Into<String>, count: Option<usize>, k: &Kit) -> El {
    let c = &k.c;
    row()
        .gap(6.0)
        .center_y()
        .child(text(label.into()).font(meta_medium_font(k)).color(c.text_muted).shrink_by(0.0))
        .children(count.map(|n| num(group_digits(n as u64), meta_font(k), c.text_faint)))
}

/// The key or keys that do something, beside what they do.
pub fn key_cap(label: impl Into<String>, k: &Kit) -> El {
    let c = &k.c;
    row()
        .min_w(18.0)
        .h(18.0)
        .px(5.0)
        .radius(k.radius.xs)
        .center()
        .shrink_by(0.0)
        .fill(c.layer_02)
        .border(1.0, c.border_weak)
        .child(text(label.into()).font(k.ty.small).color(c.text_muted))
}

/// Compact monospace keyboard-shortcut badge used in hover tooltips and inline option rows.
pub fn key_cap_mono(label: &str, k: &Kit) -> El {
    let c = &k.c;
    row()
        .min_w(18.0)
        .h(18.0)
        .px(5.0)
        .radius(k.radius.xs)
        .center()
        .shrink_by(0.0)
        .fill(c.layer_02)
        .border(1.0, c.border_weak)
        .child(text(label).font(mono_tiny(k)).color(c.text_muted))
}

/// Full-width 1px horizontal divider rule in `k.c.border_weak`.
pub fn h_rule(k: &Kit) -> El {
    el().w_full().h(1.0).fill(k.c.border_weak)
}

/// Full-width 1px quiet internal hairline divider in `k.c.border_muted`.
pub fn h_hairline(k: &Kit) -> El {
    el().w_full().h(1.0).fill(k.c.border_muted)
}

/// Full-height 1px vertical divider rule in `k.c.border_weak`.
pub fn v_rule(k: &Kit) -> El {
    el().w(1.0).h_full().fill(k.c.border_weak)
}

/// Full-height 1px quiet vertical hairline divider in `k.c.border_muted`.
pub fn v_hairline(k: &Kit) -> El {
    el().w(1.0).h_full().fill(k.c.border_muted)
}

/// Square clickable icon tile (`role("button")`, centered glyph, pointer cursor, subtle hover).
/// Callers chain `.key(...)`, `.on_press(...)`, or override `.size(...)` / `.hover_fill(...)`.
pub fn icon_tile(
    size: f32,
    radius: f32,
    label: impl Into<String>,
    glyph: &'static Icon,
    icon_size: f32,
    color: Color,
    k: &Kit,
) -> El {
    row()
        .role("button")
        .label(label)
        .size(size, size)
        .shrink_by(0.0)
        .radius(radius)
        .center()
        .cursor(Cursor::Pointer)
        .hover_fill(k.c.hover)
        .child(rune::icon(glyph, icon_size).color(color))
}

/// Compact square close/dismiss icon button wrapping [`icon_tile`] with [`ICON_CLOSE`].
pub fn close_icon_btn(size: f32, label: impl Into<String>, k: &Kit) -> El {
    let radius = if size >= 20.0 { 5.0 } else { 4.0 };
    let icon_size = (size * 0.5 + 0.5).clamp(9.0, 14.0);
    icon_tile(size, radius, label, &ICON_CLOSE, icon_size, k.c.text_muted, k)
}

/// Centered empty, loading, or error status column: optional leading indicator inline beside
/// the title, optional muted body copy, and an optional action control. Callers can chain
/// `.key(...)`, `.grow(1.0).min_h(0.0)`, or `.py(...)` to fit a full pane or scroll feed.
pub fn centered_status(
    leading: Option<El>,
    title: impl Into<String>,
    body: Option<&str>,
    action: Option<El>,
    k: &Kit,
) -> El {
    let c = &k.c;
    let title_el = text(title.into()).font(k.ty.body_medium).color(c.text_base);
    let heading = match leading {
        Some(lead) => row().gap(8.0).center_y().child(lead).child(title_el),
        None => title_el,
    };
    col()
        .w_full()
        .px(24.0)
        .py(48.0)
        .center()
        .gap(8.0)
        .child(heading)
        .children(body.filter(|b| !b.is_empty()).map(|line| {
            text(line)
                .font(k.ty.ui)
                .color(c.text_muted)
                .align(rune::Align::Center)
                .wrap()
        }))
        .children(action)
}

/// Full-bleed vertical scroll viewport wrapped in [`rune_kit::scroll_bar`], sizing both the
/// outer scroll area and inner viewport to fill available space
/// (`.w_full().grow(1.0).min_h(0.0)`). Pass a scroll-configured viewport (e.g.
/// `col().scroll(ScrollSpec::default()).child(...)`, or with `stick_bottom`, `.scroll_anchor()`,
/// `.on_scroll_offset(...)`, padding, or fills).
pub fn scroll_pane(
    area_key: impl Into<String>,
    scroll_key: impl Into<String>,
    content: El,
    k: &Kit,
) -> El {
    let area = area_key.into();
    let scroll = scroll_key.into();
    rune_kit::scroll_bar(k, &area, &scroll, content.w_full().grow(1.0).min_h(0.0))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
}

/// Electron-style horizontal scrollbar pinned along the bottom edge of overflowing Markdown tables
/// and unwrapped code blocks: a 6pt rounded pill (`h-1.5`) with 4pt end insets (`mx-1`) that stays
/// visible whenever horizontal overflow exists and hides automatically when the content fits.
pub fn horizontal_scrollbar_style(k: &Kit) -> rune_kit::ScrollBarStyle {
    let thumb = k.c.text_muted.alpha(0.55);
    let thumb_hover = k.c.text_muted.alpha(0.82);
    rune_kit::ScrollBarStyle::native(thumb, thumb_hover)
        .webkit_parts(10.0, 2.0, 4.0)
        .inside()
        .always_visible()
        .horizontal()
}

/// Active macOS Speech dictation indicator pill with live audio level bar.
/// Defaults to toggling dictation on press; callers may chain `.on_press(...)` to override.
pub fn voice_listening_pill(key: impl Into<String>, level: f32, show_label: bool, k: &Kit) -> El {
    let c = &k.c;
    let level_w = if show_label {
        (8.0 + level * 26.0).clamp(8.0, 34.0)
    } else {
        (8.0 + level * 20.0).clamp(8.0, 28.0)
    };
    row()
        .key(key.into())
        .role("button")
        .label("Stop voice dictation")
        .h(26.0)
        .px(8.0)
        .gap(if show_label { 6.0 } else { 5.0 })
        .radius(7.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .fill(c.danger.bg.alpha(0.35))
        .border(1.0, c.danger.fg.alpha(0.65))
        .on_press(|s: &mut AppState| s.toggle_speech_dictation())
        .child(rune::icon(&ICON_MIC, 12.0).color(c.danger.fg))
        .children(show_label.then(|| {
            text("Listening…")
                .font(k.ty.small_medium)
                .color(c.danger.fg)
        }))
        .child(el().w(level_w).h(4.0).radius(2.0).fill(c.danger.fg))
}

/// Recessed segmented-pill track housing [`pill_segment`] options.
/// Mirrors [`segmented_look`] depth polarity across dark and light modes.
/// Callers can chain `.key(...)`, `.gap(...)`, `.radius(...)`, and `.child(...)`.
pub fn pill_track(k: &Kit) -> El {
    let c = &k.c;
    let (fill, border) = if is_dark(k) {
        (c.bg_deep, c.border_weak)
    } else {
        (c.layer_02, c.border_muted)
    };
    row()
        .px(2.0)
        .py(2.0)
        .gap(2.0)
        .radius(k.radius.md)
        .fill(fill)
        .border(1.0, border)
}

/// Selectable segment inside a [`pill_track`], with an optional leading icon.
/// Callers chain `.on_press(...)` (and optionally `.h(...)`, `.px(...)`, `.radius(...)`, or
/// `.tab_stop(k)`). Pass `""` for `key` when an outer wrapper such as [`icon_tooltip`] sets it.
pub fn pill_segment(
    key: impl Into<String>,
    label: &str,
    active: bool,
    leading: Option<El>,
    k: &Kit,
) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let key = key.into();
    let active_fill = if dark { c.layer_02 } else { c.layer_01 };
    let mut seg = row()
        .role("button")
        .label(label)
        .a11y_selected(active)
        .h(CONTROL_H_SM)
        .px(8.0)
        .gap(4.0)
        .radius(k.radius.sm)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(if active { active_fill } else { c.hover })
        .fill(if active { active_fill } else { Color::TRANSPARENT })
        .children(leading)
        .child(
            text(label)
                .font(if active {
                    meta_medium_font(k)
                } else {
                    meta_font(k)
                })
                .color(if active { c.text_strong } else { c.text_muted }),
        );
    if active {
        seg = elevate_raised(seg, k);
    }
    if !key.is_empty() {
        seg = seg.key(key);
    }
    seg
}

/// Clickable popover/menu option row (`role("button")`, `a11y_selected`, keyboard [`TabStop`],
/// full width, fixed `height` when positive or `py(5.0)` otherwise, hover and selected fills).
/// Returns an empty styled `row()` so callers chain `.on_press(...)` and append any leading
/// icon, label text, count, or checkmark.
pub fn menu_option_row(
    key: impl Into<String>,
    label: impl Into<String>,
    selected: bool,
    height: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let mut r = row()
        .key(key.into())
        .role("button")
        .label(label)
        .a11y_selected(selected)
        .tab_stop(k)
        .w_full()
        .shrink_by(0.0)
        .px(8.0)
        .gap(7.0)
        .radius(k.radius.sm)
        .center_y()
        .cursor(Cursor::Pointer)
        .fill(if selected {
            c.layer_02
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if selected { c.layer_03 } else { c.layer_02 });
    if height > 0.0 {
        r = r.h(height);
    } else {
        r = r.py(5.0);
    }
    r
}

/// What a row you can press looks like: the selection tint when it's the picked one, otherwise
/// clear until the pointer is over it.
pub fn pressable(row: El, selected: bool, k: &Kit) -> El {
    let c = &k.c;
    let row = row.cursor(Cursor::Pointer).tab_stop(k);
    if selected {
        let fill = selection_fill(k);
        row.fill(fill).hover_fill(fill)
    } else {
        row.hover_fill(c.layer_02).press_fill(c.layer_03)
    }
}

/// The kit for a `Switch`. Its track is a surface while it is off, and where words have to be
/// readable on every surface, the strongest one can be the color of the card it lies on.
pub fn switch_kit(k: &Kit) -> std::rc::Rc<Kit> {
    crate::ui::custom::derived_kit_rc(k, crate::ui::custom::KIT_SLOT_SWITCH, |k| {
        let mut k = k.clone();
        k.c.layer_04 = k.c.border_strong;
        k
    })
}

/// An on/off setting. `label` is what it turns on, for screen readers: the row beside it already
/// says so in text.
pub fn toggle(
    key: impl rune::IntoMemoKey,
    label: impl Into<String>,
    on: bool,
    on_toggle: impl Fn(&mut AppState) + 'static,
    k: &Kit,
) -> El {
    Switch::new(on)
        .label(label)
        .hide_label()
        .on_toggle(on_toggle)
        .build(&switch_kit(k))
        .key(key)
}

/// The app's one toggle between a few views. `options` are `(element key, label, value)`.
pub fn segmented<T: Copy + PartialEq + 'static>(
    key: &'static str,
    options: &[(&'static str, &'static str, T)],
    active: T,
    on_select: impl Fn(&mut AppState, T, &mut Tx) + Clone + 'static,
    k: &Kit,
) -> El {
    let labels: Vec<&str> = options.iter().map(|o| o.1).collect();
    let values: Vec<T> = options.iter().map(|o| o.2).collect();
    let mut control =
        SegmentedControl::new(&labels, values.iter().position(|v| *v == active)).key(key).fit();
    for (i, option) in options.iter().enumerate() {
        control = control.segment_key(i, option.0);
    }
    control.on_pick(move |s: &mut AppState, i, tx| on_select(s, values[i], tx)).build(k)
}

pub fn compact_host(url: &str) -> &str {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
}

/// Smooth GPU-rotated 270-degree spinner arc (zero CPU rebuilds while animating).
pub fn loading_spinner(size: f32, color: Color) -> El {
    row()
        .size(size, size)
        .center()
        .shrink_by(0.0)
        .shader(crate::ui::timeline::spinner_rotate_shader())
        .child(rune::icon(&ICON_SPINNER_ARC, size).color(color))
}

/// Compact 24×24 ghost icon button whose `&ICON_REFRESH` glyph smoothly rotates on GPU while
/// `refreshing` is active and stops crisply when done.
pub fn refresh_icon_button(
    key: &'static str,
    label: &'static str,
    busy_label: &'static str,
    refreshing: bool,
    on_press: impl Fn(&mut AppState) + 'static,
    k: &Kit,
) -> El {
    let c = &k.c;
    let mut glyph = row().size(16.0, 16.0).center().child(
        rune::icon(&ICON_REFRESH, 14.0).color(if refreshing { c.text_base } else { c.icon_muted }),
    );
    if refreshing {
        glyph = glyph.shader(crate::ui::timeline::spinner_rotate_shader());
    }
    let btn = row()
        .role("button")
        .label(if refreshing { busy_label } else { label })
        .size(24.0, 24.0)
        .radius(k.radius.sm)
        .center()
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .fill(if refreshing {
            c.layer_02.alpha(0.65)
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(c.layer_02)
        .press_fill(c.layer_03)
        .tab_stop(k)
        .on_press(on_press)
        .child(glyph);
    icon_tooltip(
        btn,
        key,
        if refreshing { busy_label } else { label },
        None,
        Placement::Bottom,
    )
}

/// Small labeled button with a leading `&ICON_REFRESH` glyph that smoothly rotates on GPU while
/// `refreshing` is active and stops cleanly when done.
#[allow(clippy::too_many_arguments)]
pub fn refresh_text_button(
    key: &'static str,
    label: &'static str,
    busy_label: &'static str,
    refreshing: bool,
    disabled: bool,
    outlined: bool,
    on_press: impl Fn(&mut AppState) + 'static,
    k: &Kit,
) -> El {
    let c = &k.c;
    let fg = if disabled {
        c.text_faint
    } else if refreshing || outlined {
        c.text_base
    } else {
        c.text_muted
    };
    let mut glyph = row()
        .size(14.0, 14.0)
        .center()
        .shrink_by(0.0)
        .child(rune::icon(&ICON_REFRESH, 12.5).color(fg));
    if refreshing {
        glyph = glyph.shader(crate::ui::timeline::spinner_rotate_shader());
    }
    let text_lbl = if refreshing { busy_label } else { label };
    let mut btn = row()
        .key(key)
        .role("button")
        .label(text_lbl)
        .h(26.0)
        .px(9.0)
        .gap(5.5)
        .radius(k.radius.sm)
        .center_y()
        .shrink_by(0.0)
        .fill(if outlined {
            c.bg_button_neutral
        } else if refreshing {
            c.layer_02.alpha(0.65)
        } else {
            Color::TRANSPARENT
        })
        .child(glyph)
        .child(text(text_lbl).font(k.ty.small_medium).color(fg).shrink_by(0.0));
    if outlined {
        btn = btn.border(1.0, c.border_base);
    }
    if disabled {
        btn.cursor(Cursor::Default)
    } else {
        btn.cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .press_fill(c.layer_03)
            .tab_stop(k)
            .on_press(on_press)
    }
}

/// Attaches a snappy GPU-rendered action + keyboard-shortcut hover tooltip (`rune_kit::Tooltip`)
/// anchored to `anchor_key` without disturbing the wrapped element's instant visual hover styles.
/// Clears its tooltip immediately on press-down and synchronously on unmount (before paint) so
/// closing a tab, dismissing a card, or mutating a PR header never leaves an orphaned overlay
/// pointing at a vanished anchor key.
pub fn icon_tooltip(
    el: El,
    anchor_key: impl Into<String>,
    action: impl Into<String>,
    shortcut: Option<&'static str>,
    placement: Placement,
) -> El {
    let key = anchor_key.into();
    let key_hover = key.clone();
    let key_press = key.clone();
    let key_unmount = key.clone();
    let action_str = action.into();
    el.key(key)
        .hover_delays(Duration::from_millis(160), Duration::from_millis(40))
        .chain_on_hover_change_handler(rune::BoolHandler::new(
            move |s: &mut AppState, hovered: bool, tx: &mut rune::Tx| {
                tx.local_only();
                if hovered {
                    s.show_tooltip(key_hover.clone(), action_str.clone(), shortcut, placement);
                } else if !s.hide_tooltip(&key_hover) {
                    tx.live_only();
                }
            },
        ))
        .chain_on_pressing_change_handler(rune::BoolHandler::new(
            move |s: &mut AppState, pressing: bool, tx: &mut rune::Tx| {
                tx.local_only();
                if !pressing || !s.hide_tooltip(&key_press) {
                    tx.live_only();
                }
            },
        ))
        .on_unmount(move |s: &mut AppState, tx: &mut rune::Tx| {
            tx.local_only();
            if !s.hide_tooltip(&key_unmount) {
                tx.live_only();
            }
        })
}

/// Reaching a control that isn't a kit one with Tab, and pressing it with Return or Space.
/// Clicking it leaves focus where a click on plain content would.
pub trait TabStop {
    fn tab_stop(self, k: &Kit) -> Self;
}

impl TabStop for El {
    fn tab_stop(self, k: &Kit) -> Self {
        self.focusable(true)
            .keyboard_focus_only()
            .press_on_return()
            .focus_ring(2.0, 0.0, k.c.border_focus)
    }
}

/// Accent badges tinted like the other status badges; the kit's own accent badge puts
/// `text_contrast` on a solid fill, which is dark ink on blue in the dark theme.
pub trait AccentBadge {
    fn tinted(self, variant: rune_kit::BadgeVariant, k: &Kit) -> Self;
}

impl AccentBadge for rune_kit::Badge {
    fn tinted(self, variant: rune_kit::BadgeVariant, k: &Kit) -> Self {
        let badge = self.variant(variant);
        if variant == rune_kit::BadgeVariant::Accent {
            let c = &k.c;
            badge.colors(
                c.bg_accent.alpha(0.16),
                c.text_accent,
                Some(c.bg_accent.alpha(0.45)),
            )
        } else {
            badge
        }
    }
}

/// Whether the resolved kit is dark. Views ask the kit, which already follows the theme picked in
/// Settings or else the system's, so that nothing on screen disagrees with it.
pub fn is_dark(k: &Kit) -> bool {
    k.c.bg_base.luminance() < 0.5
}

/// The purple of a merged pull request or a closed issue.
pub fn merged_color(k: &Kit) -> Color {
    if is_dark(k) {
        oklch(0.74, 0.14, 300.0)
    } else {
        oklch(0.48, 0.19, 300.0)
    }
}

/// How a pull request's state looks and what it is called.
#[derive(Clone, Copy)]
pub struct PrLook {
    pub icon: &'static Icon,
    pub label: &'static str,
    pub color: Color,
}

/// The one look of a pull request's state, so the same pull request reads the same in the
/// sidebar, hover cards, search, the thread card and its own page.
pub fn pr_look(state: Option<&str>, is_draft: bool, k: &Kit) -> PrLook {
    let c = &k.c;
    let is = |name: &str| state.is_some_and(|s| s.eq_ignore_ascii_case(name));
    let (icon, label, color) = if is("merged") {
        (&ICON_PR_MERGED, "Merged", merged_color(k))
    } else if is("closed") {
        (&ICON_PR_CLOSED, "Closed", c.danger.fg)
    } else if is_draft || is("draft") {
        (&ICON_PR, "Draft", c.text_muted)
    } else {
        (&ICON_PR, "Open", c.success.fg)
    };
    PrLook { icon, label, color }
}

/// Sort priority for linked pull requests: open (`0`), draft (`1`), merged (`2`), closed (`3`).
pub fn pr_state_rank(pr: &ResolvedThreadPr) -> u8 {
    let is = |name: &str| pr.state.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(name));
    if is("merged") {
        2
    } else if is("closed") {
        3
    } else if pr.is_draft || is("draft") {
        1
    } else {
        0
    }
}

/// The kit for form fields. The kit fills a field with the sidebar's color, which sits into a
/// dark card but makes a light one look disabled: there a field is white.
pub fn field_kit(k: &Kit) -> std::rc::Rc<Kit> {
    crate::ui::custom::derived_kit_rc(k, crate::ui::custom::KIT_SLOT_FIELD, |k| {
        let mut k = k.clone();
        if !is_dark(&k) {
            k.c.bg_base = Color::WHITE;
        }
        k
    })
}

/// The kit for a diff in a pane. The kit gives unchanged lines the sidebar's color, which is a
/// dark band in a pane: they belong to the pane.
pub fn diff_kit(k: &Kit) -> std::rc::Rc<Kit> {
    crate::ui::custom::derived_kit_rc(k, crate::ui::custom::KIT_SLOT_DIFF, |k| {
        let mut k = k.clone();
        k.c.bg_base = k.c.bg_deep;
        k
    })
}

/// The kit for a file in a pane. The kit gives line numbers a band of the card color that stops
/// under the last line: they sit on the pane instead.
pub fn code_kit(k: &Kit) -> std::rc::Rc<Kit> {
    crate::ui::custom::derived_kit_rc(k, crate::ui::custom::KIT_SLOT_CODE, |k| {
        let mut k = k.clone();
        k.c.layer_01 = k.c.bg_deep;
        k.c.border_muted = Color::TRANSPARENT;
        k
    })
}

/// The box of a checkbox whose whole row can be pressed.
pub fn check_box(checked: bool, k: &Kit) -> El {
    let c = &k.c;
    let square = row().size(14.0, 14.0).center().radius(3.5).shrink_by(0.0);
    if checked {
        square
            .fill(c.info.fg)
            .border(1.0, c.info.fg)
            .child(rune::icon(&ICON_CHECK, 9.5).color(c.bg_base))
    } else {
        square.border(1.0, c.border_base)
    }
}

/// How far a scrolling list fades out toward an edge with more under it.
pub const SCROLL_FADE: f32 = 22.0;

/// The app's button: the kit's, with an outline that shows on a card, a filled look for accent
/// and destructive actions, and a disabled primary button quieter than an enabled one.
pub struct Button {
    inner: rune_kit::Button,
    variant: ButtonVariant,
    disabled: bool,
    destructive: bool,
    accent: bool,
    key: Option<String>,
}

impl Button {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            inner: rune_kit::Button::new(label),
            variant: ButtonVariant::default(),
            disabled: false,
            destructive: false,
            accent: false,
            key: None,
        }
    }

    pub fn key(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        if !key.is_empty() {
            self.key = Some(key);
        }
        self
    }

    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    /// Fills the button red: pressing it loses something for good.
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    /// Fills the button with the theme's accent color and high-contrast ink for primary CTAs.
    pub fn accent(mut self) -> Self {
        self.accent = true;
        self
    }

    pub fn control_size(mut self, size: ControlSize) -> Self {
        self.inner = self.inner.control_size(size);
        self
    }

    pub fn icon(mut self, icon: &'static Icon) -> Self {
        self.inner = self.inner.icon(icon);
        self
    }

    /// An icon built from the label's color, for one at its own size.
    pub fn leading_with(mut self, icon: impl FnMut(Color) -> El + 'static) -> Self {
        self.inner = self.inner.leading_with(icon);
        self
    }

    /// An icon after the label, built from its color.
    pub fn trailing_with(mut self, icon: impl FnMut(Color) -> El + 'static) -> Self {
        self.inner = self.inner.trailing_with(icon);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled |= disabled;
        self
    }

    pub fn on_press<M>(mut self, handler: impl IntoPressHandler<M>) -> Self {
        self.inner = self.inner.on_press(handler);
        self
    }

    fn skin(&self, k: &Kit) -> Option<ButtonSkin> {
        let c = &k.c;
        let filled = self.destructive
            || self.accent
            || matches!(self.variant, ButtonVariant::Contrast | ButtonVariant::Submit);
        if filled && self.disabled {
            return Some(
                ButtonSkin::for_variant(k, ButtonVariant::Contrast)
                    .fill(c.layer_02)
                    .sheen(None)
                    .shadows(Vec::new())
                    .ring(Some((1.0, c.border_weak)))
                    .ink(c.text_faint)
                    .icon(c.text_faint)
                    .disabled_opacity(1.0),
            );
        }
        if self.destructive {
            return Some(
                ButtonSkin::for_variant(k, ButtonVariant::Contrast)
                    .fill(destructive_fill(k))
                    .hover(Color::WHITE.alpha(0.12))
                    .pressed(Color::BLACK.alpha(0.14))
                    .ink(Color::WHITE)
                    .icon(Color::WHITE),
            );
        }
        if self.accent {
            let fill = c.bg_accent;
            let ink = on_accent_ink(rune_kit::over(fill, c.bg_deep));
            let light_ink = ink.luminance() > 0.5;
            return Some(
                ButtonSkin::for_variant(k, ButtonVariant::Contrast)
                    .fill(fill)
                    .sheen(Some([k.light_on(0.08, fill), k.light(0.0)]))
                    .ring(Some((
                        1.0,
                        if light_ink {
                            k.light_on(0.14, fill)
                        } else {
                            Color::BLACK.alpha(0.12)
                        },
                    )))
                    .hover(if light_ink {
                        Color::WHITE.alpha(0.12)
                    } else {
                        Color::BLACK.alpha(0.08)
                    })
                    .pressed(Color::BLACK.alpha(0.14))
                    .ink(ink)
                    .icon(ink),
            );
        }
        match self.variant {
            ButtonVariant::Outline | ButtonVariant::Neutral => {
                Some(ButtonSkin::for_variant(k, self.variant).ring(Some((1.0, c.border_base))))
            }
            ButtonVariant::Ghost => Some(
                ButtonSkin::for_variant(k, ButtonVariant::Ghost)
                    .ink(c.text_muted)
                    .icon(c.icon_muted),
            ),
            _ => None,
        }
    }

    pub fn build(self, k: &Kit) -> El {
        let skin = self.skin(k);
        let mut inner = self.inner.variant(self.variant).disabled(self.disabled);
        if let Some(skin) = skin {
            inner = inner.skin(skin);
        }
        let el = inner.build(k);
        match self.key {
            Some(key) => el.key(key),
            None => el,
        }
    }
}

/// Small [`Button`] pre-configured with [`ControlSize::Small`], `variant`, and an optional element
/// `key` (pass `""` to omit `.key(...)`). Chain `.disabled(...)`, `.icon(...)`, `.on_press(...)`,
/// and `.build(k)`.
pub fn small_button(
    key: impl Into<String>,
    label: impl Into<String>,
    variant: ButtonVariant,
) -> Button {
    Button::new(label)
        .variant(variant)
        .control_size(ControlSize::Small)
        .key(key)
}

/// White or black ink chosen for higher WCAG contrast on an accent fill (white on T3's dark/light
/// blue accents; black on bright custom theme accents).
pub fn on_accent_ink(fill: Color) -> Color {
    let lum = fill.luminance();
    let white_ratio = 1.05 / (lum + 0.05);
    let black_ratio = (lum + 0.05) / 0.05;
    if white_ratio >= black_ratio {
        Color::WHITE
    } else {
        Color::BLACK
    }
}

/// The red under white text on a button that destroys something: dark enough to read on, unlike
/// the theme's red for text.
pub fn destructive_fill(k: &Kit) -> Color {
    if is_dark(k) {
        Color::srgb(0xc93a3a)
    } else {
        Color::srgb(0xb91c1c)
    }
}

pub fn selection_fill(k: &Kit) -> Color {
    k.c.bg_accent.alpha(if is_dark(k) { 0.18 } else { 0.10 })
}

/// Neutral structural selection fill for secondary navigation rails, palette scopes, and picker
/// provider columns so electric accent stays focused on active content selection.
pub fn neutral_selection_fill(k: &Kit) -> Color {
    if is_dark(k) {
        k.c.layer_02
    } else {
        Color::BLACK.alpha(0.06)
    }
}

pub fn sidebar_row_fill(k: &Kit, selected: bool, hovered: bool) -> Color {
    let c = &k.c;
    match (selected, hovered) {
        (true, _) => selection_fill(k),
        (false, true) if is_dark(k) => c.layer_01.alpha(0.82),
        (false, true) => c.layer_01.alpha(0.5),
        (false, false) => Color::TRANSPARENT,
    }
}

pub static ICON_KEYBOARD: Icon = Icon {
    name: "t3-keyboard",
    view: 24.0,
    body: r#"<rect width="20" height="14" x="2" y="5" rx="2" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="M6 9h.01M10 9h.01M14 9h.01M18 9h.01M6 12.5h.01M10 12.5h.01M14 12.5h.01M18 12.5h.01M8 16h8" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};

pub static ICON_INFO: Icon = Icon {
    name: "t3-info",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="9" stroke="currentColor" stroke-width="1.8" fill="none"/><path d="M12 11v5M12 8h.01" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};

pub static ICON_LINK: Icon = Icon {
    name: "t3-link",
    view: 24.0,
    body: r#"<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_THREADS: Icon = Icon {
    name: "t3-threads",
    view: 24.0,
    body: r#"<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ICON_GEAR: Icon = Icon {
    name: "t3-gear",
    view: 24.0,
    body: r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="12" cy="12" r="3" stroke="currentColor" stroke-width="1.75" fill="none"/>"#,
};

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG contrast between two opaque colors.
    fn contrast(a: Color, b: Color) -> f32 {
        let (a, b) = (a.luminance(), b.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn small_text_can_be_read_in_both_themes() {
        for dark in [true, false] {
            let k = t3_kit(dark);
            let c = &k.c;
            for surface in [c.bg_base, c.bg_deep, c.layer_01, c.layer_02, c.layer_03] {
                let ratio = contrast(c.text_faint, surface);
                assert!(ratio >= 4.5, "faint text on {surface:?}, dark {dark}: {ratio}");
                let ratio = contrast(c.text_muted, surface);
                assert!(ratio >= 4.5, "muted text on {surface:?}, dark {dark}: {ratio}");
            }
            assert!(contrast(c.success.fg, c.layer_01) >= 4.5, "a shell badge, dark {dark}");
            assert!(contrast(Color::WHITE, destructive_fill(&k)) >= 4.5);
        }
    }

    #[test]
    fn buttons_stand_out_from_the_card_they_are_on() {
        let k = t3_kit(true);
        let c = &k.c;
        assert!(contrast(c.border_base, c.layer_01) > 1.4, "an outline that shows");
        assert!(contrast(c.bg_button_neutral, c.layer_01) > 1.1, "a fill that shows");
        for dark in [true, false] {
            let k = t3_kit(dark);
            let off = Button::new("Save").variant(ButtonVariant::Contrast).disabled(true);
            assert!(off.skin(&k).is_some(), "a primary button that is off has its own quiet look");
            assert!(Button::new("Save").variant(ButtonVariant::Contrast).skin(&k).is_none());

            let accent = Button::new("New work").accent();
            let skin = accent.skin(&k).expect("accent button supplies an explicit skin");
            assert_eq!(skin.fill, k.c.bg_accent);
            assert!(
                contrast(skin.ink, skin.fill) >= 4.5,
                "accent button ink clears WCAG AA, dark {dark}: {:?}",
                skin.ink
            );
            let accent_off = Button::new("New work").accent().disabled(true);
            let off_skin = accent_off.skin(&k).expect("disabled accent button uses quiet disabled skin");
            assert_eq!(off_skin.fill, k.c.layer_02);
        }
        assert_eq!(on_accent_ink(Color::srgb(0xfbbf24)), Color::BLACK);
        assert_eq!(on_accent_ink(Color::srgb(0x346bf1)), Color::WHITE);
    }

    #[test]
    fn a_pull_request_looks_the_same_however_its_state_is_written() {
        let k = t3_kit(true);
        let look = |state, draft| {
            let look = pr_look(Some(state), draft, &k);
            (look.label, look.icon.name, look.color)
        };
        assert_eq!(look("closed", false), look("CLOSED", false));
        assert_eq!(look("merged", false), look("MERGED", true), "merged is no longer a draft");
        let all = [look("open", false), look("open", true), look("merged", false), look("closed", false)];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert!(a.0 != b.0 && a.2 != b.2, "{a:?} and {b:?} can be told apart");
            }
        }
    }
}
