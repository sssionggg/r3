//! Native inline macOS `WKWebView` host for T3 Code `html_render` visual artifacts.
//!
//! Attaches a sandboxed `WKWebView` (non-persistent store, opaque `about:blank` origin,
//! transparent background) as a subview of a [`rune::NativeView`] container so Rune's Metal
//! compositor synchronizes frame geometry, `timeline-scroll` clipping, rounded corners, and
//! modal occlusion automatically inside the same `CATransaction`.
//!
//! Vertical scroll events over the auto-fitted artifact are forwarded up to the parent Rune
//! scroll container so scrolling the chat timeline stays seamless.

#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rune::{NativeView, Waker};

use crate::app::QuitKey;

const MIN_FRAME_HEIGHT: f32 = 80.0;
const MAX_FIT_HEIGHT: f32 = 20_000.0;

/// Strict Content-Security-Policy injected into every inline HTML artifact to block outbound
/// network fetches, remote media/scripts/styles, frames, plugins, form posts, and `<base>`
/// hijacking while keeping self-contained inline scripts/styles and `data:`/`blob:` visuals.
/// `connect-src` says nothing about WebRTC. `webrtc 'block'` does, where a browser knows it;
/// [`NO_WEBRTC_JS`] covers the ones that don't.
const ARTIFACT_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; object-src 'none'; frame-src 'none'; form-action 'none'; base-uri 'none'; webrtc 'block';";

/// Takes WebRTC and media capture away from a page for good, and blocks `about:blank` iframe
/// window recovery as defense-in-depth when opened externally. ICE and TURN reach any host without
/// a request that a Content-Security-Policy or a content rule list would see.
const NO_WEBRTC_JS: &str = "(function(){['RTCPeerConnection','webkitRTCPeerConnection','mozRTCPeerConnection','RTCIceCandidate','RTCSessionDescription','RTCDataChannel'].forEach(function(name){try{Object.defineProperty(globalThis,name,{value:undefined,writable:false,enumerable:false,configurable:false});}catch(_){}});try{var lock=function(obj,prop){if(!obj)return;try{Object.defineProperty(obj,prop,{value:undefined,writable:false,enumerable:false,configurable:false});}catch(_){}};if(typeof MediaDevices!=='undefined'&&MediaDevices.prototype){['getUserMedia','getDisplayMedia','enumerateDevices'].forEach(function(m){lock(MediaDevices.prototype,m);});}if(typeof Navigator!=='undefined'&&Navigator.prototype){['mediaDevices','getUserMedia','webkitGetUserMedia','mozGetUserMedia'].forEach(function(m){lock(Navigator.prototype,m);});}if(typeof navigator!=='undefined'){['mediaDevices','getUserMedia','webkitGetUserMedia','mozGetUserMedia'].forEach(function(m){lock(navigator,m);});}}catch(_){}try{if(typeof HTMLIFrameElement!=='undefined'&&HTMLIFrameElement.prototype){['contentWindow','contentDocument'].forEach(function(p){try{Object.defineProperty(HTMLIFrameElement.prototype,p,{get:function(){return null;},enumerable:false,configurable:false});}catch(_){}});}}catch(_){}})();";

/// WebKit's own refusal of every remote load an inline artifact tries, whatever the page's policy
/// says. The artifact itself comes from a string or a `file://` URL, which this leaves alone.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
const BLOCK_REMOTE_LOADS_JSON: &str = r#"[
  {"trigger": {"url-filter": "^https?:"}, "action": {"type": "block"}},
  {"trigger": {"url-filter": "^wss?:"}, "action": {"type": "block"}}
]"#;

/// Updates the native macOS window title so Mission Control, App Exposé, Stage Manager, and
/// window-switcher previews show `project / thread title` just like the Electron client.
pub fn set_window_title(title: &str) {
    #[cfg(target_os = "macos")]
    {
        if cfg!(test) {
            return;
        }
        macos::set_window_title(title);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = title;
    }
}

/// Reports every `⌘Q` press, repeat and release on `tx`, and keeps them from the app menu.
///
/// A menu shortcut reaches `NSMenu` before any view. For ⌘Q that means `terminate:` runs on each
/// auto-repeat with the main thread blocked while the menu title flashes, so a hold can neither be
/// timed nor drawn smoothly. A local event monitor sees the key first.
pub fn watch_quit_key(tx: Sender<(QuitKey, Instant)>, waker: Waker) {
    #[cfg(target_os = "macos")]
    {
        if cfg!(test) {
            return;
        }
        macos::watch_quit_key(tx, waker);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (tx, waker);
    }
}

/// Whether `⌘` is physically down now, whatever events the app has heard.
pub fn command_key_down() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::command_key_down()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

pub struct InlineHtmlView {
    pub slot: NativeView,
    pub height: f32,
    pub loaded_html: Option<String>,
    pub error: Option<String>,
    pub applied_dark: Option<bool>,
    measured_height: Arc<AtomicU32>,
    #[cfg(target_os = "macos")]
    mac: Option<macos::MacWebViewHost>,
}

impl InlineHtmlView {
    pub fn new(_title: String, initial_height: f32) -> Self {
        let clamped = initial_height.clamp(MIN_FRAME_HEIGHT, 2000.0);
        Self {
            slot: NativeView::new(),
            height: clamped,
            loaded_html: None,
            error: None,
            applied_dark: None,
            measured_height: Arc::new(AtomicU32::new(clamped.to_bits())),
            #[cfg(target_os = "macos")]
            mac: None,
        }
    }

    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }

    pub fn clear_error(&mut self) {
        self.error = None;
    }

    /// Ensures the native `WKWebView` is mounted whenever `self.slot` becomes backed and HTML
    /// has already arrived (handling virtualized rows and async fetch/layout races cleanly).
    pub fn ensure_mounted(&mut self, is_dark: bool, waker: Option<Waker>) -> bool {
        #[cfg(target_os = "macos")]
        {
            if self.mac.is_some() && !self.slot.is_backed() {
                self.mac = None;
                return true;
            }
            if self.mac.is_none()
                && self.slot.is_backed()
                && let Some(html) = self.loaded_html.as_deref()
                && let Some(mut host) = macos::MacWebViewHost::mount(
                    &self.slot,
                    Arc::clone(&self.measured_height),
                    waker,
                ) {
                    let themed = inject_theme_and_bridge(html, is_dark);
                    host.load_html_string(&themed);
                    self.applied_dark = Some(is_dark);
                    self.mac = Some(host);
                    return true;
                }
            false
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (is_dark, waker);
            false
        }
    }

    /// Loads HTML content into the native macOS `WKWebView` (creating and attaching the web view
    /// to `self.slot` on the AppKit main thread if not already mounted).
    pub fn load_html(&mut self, html: String, is_dark: bool, waker: Option<Waker>) {
        let changed = self.loaded_html.as_deref() != Some(html.as_str());
        self.loaded_html = Some(html);
        self.error = None;
        #[cfg(target_os = "macos")]
        {
            if self.mac.is_none() && self.slot.is_backed() {
                self.mac = macos::MacWebViewHost::mount(
                    &self.slot,
                    Arc::clone(&self.measured_height),
                    waker,
                );
            }
            if let Some(host) = self.mac.as_mut() {
                if changed || self.applied_dark.is_none() {
                    let html_ref = self.loaded_html.as_deref().unwrap_or("");
                    let themed = inject_theme_and_bridge(html_ref, is_dark);
                    host.load_html_string(&themed);
                    self.applied_dark = Some(is_dark);
                } else {
                    self.sync_theme(is_dark);
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (changed, waker);
            self.applied_dark = Some(is_dark);
        }
    }

    /// Updates injected T3 Code CSS variables dynamically when the user toggles dark/light mode.
    pub fn sync_theme(&mut self, is_dark: bool) {
        if self.applied_dark == Some(is_dark) {
            return;
        }
        self.applied_dark = Some(is_dark);
        #[cfg(target_os = "macos")]
        if let Some(host) = self.mac.as_ref() {
            host.eval_js(&theme_update_js(is_dark));
        }
    }

    /// Pulls any live height update reported by `ResizeObserver` inside the `WKWebView`.
    /// Returns `true` if `self.height` changed.
    pub fn poll_height(&mut self) -> bool {
        let measured = f32::from_bits(self.measured_height.load(Ordering::Acquire));
        if measured.is_finite()
            && (MIN_FRAME_HEIGHT..=MAX_FIT_HEIGHT).contains(&measured)
            && (measured - self.height).abs() >= 1.0
        {
            self.height = measured;
            return true;
        }
        false
    }

    pub fn is_native_mounted(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.mac.is_some()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// Writes the loaded HTML artifact to a private 0600 temp file and opens it in the system browser.
    pub fn open_in_browser(&self, _attachment_id: &str) -> Result<(), String> {
        let Some(html) = self.loaded_html.as_deref() else {
            return Err("Artifact HTML is still loading.".to_owned());
        };
        let is_dark = self.applied_dark.unwrap_or(true);
        let full = inject_theme_and_bridge(html, is_dark);
        let path = write_private_artifact_html(&full)?;
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open")
                .arg(&path)
                .spawn()
                .map_err(|e| format!("Failed to open browser: {e}"))?;
        }
        #[cfg(target_os = "linux")]
        {
            std::process::Command::new("xdg-open")
                .arg(&path)
                .spawn()
                .map_err(|e| format!("Failed to open browser: {e}"))?;
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = path;
        }
        Ok(())
    }
}

fn is_private_owned_dir(dir: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if (meta.permissions().mode() & 0o777) != 0o700 {
            return false;
        }
    }
    true
}

static ARTIFACT_TEMP_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Removes the process-owned private temp directory created for HTML artifacts on app exit.
pub fn cleanup_artifact_temp_dir() {
    let dir = ARTIFACT_TEMP_DIR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(dir) = dir {
        let _ = std::fs::remove_dir_all(dir);
    }
}

fn private_artifact_dir() -> Result<PathBuf, String> {
    let mut guard = ARTIFACT_TEMP_DIR.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(dir) = guard.as_ref()
        && is_private_owned_dir(dir)
    {
        return Ok(dir.clone());
    }
    let dir = std::env::temp_dir().join(format!("r3-artifacts-{}", uuid::Uuid::new_v4()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("Failed to create private temp directory: {e}"))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::DirBuilder::new()
            .create(&dir)
            .map_err(|e| format!("Failed to create private temp directory: {e}"))?;
    }
    let canonical = std::fs::canonicalize(&dir).unwrap_or(dir);
    *guard = Some(canonical.clone());
    Ok(canonical)
}

fn write_private_artifact_html(html: &str) -> Result<PathBuf, String> {
    use std::io::Write;
    let dir = private_artifact_dir()?;
    let path = dir.join(format!("artifact-{}.html", uuid::Uuid::new_v4()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&path).map_err(|e| format!("Write failed: {e}"))?;
    file.write_all(html.as_bytes())
        .map_err(|e| format!("Write failed: {e}"))?;
    Ok(path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
enum WebViewNavDecision {
    Allow,
    Cancel,
    OpenExternal,
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn is_allowed_inline_document_url(url: &str, allowed_file_url: Option<&str>) -> bool {
    let base = url.split('#').next().unwrap_or(url);
    if base.eq_ignore_ascii_case("about:blank") {
        return true;
    }
    allowed_file_url.is_some_and(|allowed| base == allowed)
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn decide_webview_navigation(
    nav_type: isize,
    url: &str,
    allowed_file_url: Option<&str>,
    has_recent_user_gesture: bool,
) -> WebViewNavDecision {
    const WK_NAV_LINK_ACTIVATED: isize = 0;
    const WK_NAV_OTHER: isize = -1;

    let trimmed = url.trim();
    if is_allowed_inline_document_url(trimmed, allowed_file_url) {
        // Initial artifact load (`WKNavigationTypeOther`) or in-page `#anchor` navigation.
        if nav_type == WK_NAV_OTHER || nav_type == WK_NAV_LINK_ACTIVATED {
            return WebViewNavDecision::Allow;
        }
        return WebViewNavDecision::Cancel;
    }
    if nav_type == WK_NAV_LINK_ACTIVATED
        && has_recent_user_gesture
        && crate::protocol::safe_external_url(trimmed).is_some()
    {
        return WebViewNavDecision::OpenExternal;
    }
    WebViewNavDecision::Cancel
}

fn theme_vars_css(is_dark: bool) -> &'static str {
    if is_dark {
        r#":root, html, body {
  color-scheme: dark;
  --background: #1d2026;
  --foreground: #dee2ea;
  --muted: #252931;
  --muted-foreground: #bac1cf;
  --card: #252931;
  --card-foreground: #dee2ea;
  --popover: #292d36;
  --popover-foreground: #dee2ea;
  --secondary: #2f343f;
  --secondary-foreground: #f4f6f9;
  --border: #333844;
  --input: #464d5d;
  --ring: #346bf1;
  --primary: #346bf1;
  --primary-foreground: #ffffff;
  --accent: #346bf1;
  --accent-foreground: #ffffff;
  --accent-surface: #2f343f;
  --accent-surface-foreground: #f4f6f9;
  --destructive: #fb414a;
  --destructive-foreground: #ff6467;
  --destructive-surface: #301214;
  --warning: #fe9a00;
  --warning-foreground: #ffb900;
  --warning-surface: #312108;
  --success: #10b981;
  --success-foreground: #34d399;
  --info: #346bf1;
  --info-foreground: #6cb4ff;
  --code-background: #252931;
  --code-foreground: #dee2ea;
  --chart-1: #6cb4ff;
  --chart-2: #2dd4bf;
  --chart-3: #fbbf24;
  --chart-4: #c084fc;
  --chart-5: #fb7185;
  --chart-6: #a3e635;
  --radius: 0.625rem;
  --font-sans: -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif;
  --font-mono: "SF Mono", "SFMono-Regular", Menlo, Consolas, monospace;
}
html, body { background: transparent !important; color: var(--foreground); font-family: var(--font-sans); overflow-x: hidden; height: auto !important; min-height: 0 !important; }"#
    } else {
        r#":root, html, body {
  color-scheme: light;
  --background: #fcfcfc;
  --foreground: #27272a;
  --muted: #fafafa;
  --muted-foreground: #71717b;
  --card: #ffffff;
  --card-foreground: #27272a;
  --popover: #ffffff;
  --popover-foreground: #27272a;
  --secondary: #f4f4f5;
  --secondary-foreground: #27272a;
  --border: #e4e4e7;
  --input: #d4d4d8;
  --ring: #1b4ed8;
  --primary: #1b4ed8;
  --primary-foreground: #ffffff;
  --accent: #1b4ed8;
  --accent-foreground: #ffffff;
  --accent-surface: #f4f4f5;
  --accent-surface-foreground: #18181b;
  --destructive: #fb2c36;
  --destructive-foreground: #c10007;
  --destructive-surface: #fcebec;
  --warning: #fe9a00;
  --warning-foreground: #bb4d00;
  --warning-surface: #fcf4e8;
  --success: #10b981;
  --success-foreground: #047857;
  --info: #1b4ed8;
  --info-foreground: #1b4ed8;
  --code-background: #ffffff;
  --code-foreground: #27272a;
  --chart-1: #1b4ed8;
  --chart-2: #0d9488;
  --chart-3: #d97706;
  --chart-4: #9333ea;
  --chart-5: #e11d48;
  --chart-6: #65a30d;
  --radius: 0.625rem;
  --font-sans: -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif;
  --font-mono: "SF Mono", "SFMono-Regular", Menlo, Consolas, monospace;
}
html, body { background: transparent !important; color: var(--foreground); font-family: var(--font-sans); overflow-x: hidden; height: auto !important; min-height: 0 !important; }"#
    }
}

fn theme_update_js(is_dark: bool) -> String {
    let css = serde_json::to_string(theme_vars_css(is_dark)).unwrap_or_else(|_| "\"\"".to_owned());
    let cls_op = if is_dark { "add" } else { "remove" };
    format!(
        r#"(function(){{
  var el = document.getElementById('t3-rune-theme');
  if (!el) {{ el = document.createElement('style'); el.id = 't3-rune-theme'; document.head.appendChild(el); }}
  el.textContent = {css};
  document.documentElement.classList.{cls_op}('dark');
  document.documentElement.dataset.theme = {mode};
}})();"#,
        mode = if is_dark { "'dark'" } else { "'light'" }
    )
}

/// Whether the artifact brings an `<html>` or a `</head>` of its own, rather than being a fragment.
/// It only decides when the theme is applied. A wrong answer can't move or weaken the policy, which
/// is ahead of the artifact either way.
fn is_whole_document(html: &str) -> bool {
    let named = |rest: &[u8], name: &[u8]| {
        rest.split_at_checked(name.len()).is_some_and(|(tag, after)| {
            tag.eq_ignore_ascii_case(name)
                && after
                    .first()
                    .is_none_or(|b| matches!(b, b'>' | b'/') || b.is_ascii_whitespace())
        })
    };
    html.match_indices('<').any(|(at, _)| {
        let rest = &html.as_bytes()[at + 1..];
        named(rest, b"html") || named(rest, b"/head")
    })
}

/// Puts r3's own `<head>` in front of an artifact: its Content-Security-Policy first, then the
/// theme and the bridge that reports the height.
///
/// Nothing in the artifact is looked at to decide where the policy goes. Finding "the right place"
/// inside it means guessing how a browser will parse it, and a guess that is wrong anywhere
/// (`<!-->`, `<html x">`, …) lets a script run before the policy. By the time the parser gets to the
/// artifact, the policy is in force and `<head>` is closed. The artifact's own doctype and `<head>`
/// tag are then ignored, its `<html>` and `<body>` attributes are merged, and its `<title>`,
/// `<meta>` and `<style>` still end up in the head.
pub(crate) fn inject_theme_and_bridge(raw_html: &str, is_dark: bool) -> String {
    let theme_css = theme_vars_css(is_dark);
    // Attributes that are already there win over those of the artifact's `<html>`, so its classes
    // would be lost if ours came first. A document gets the theme when its `<body>` starts: after
    // its own head, as its styles expect, and before any script of its body.
    let whole_document = is_whole_document(raw_html);
    let bridge_script = format!(
        r#"(function(){{
  var theme = document.getElementById('t3-rune-theme');
  var waiting = {whole_document} ? new MutationObserver(function() {{ if (document.body) applyTheme(); }}) : null;
  function applyTheme() {{
    document.documentElement.classList.{cls_op}('dark');
    document.documentElement.dataset.theme = {mode};
    if (!waiting) return;
    waiting.disconnect();
    waiting = null;
    if (theme && document.head) document.head.appendChild(theme);
  }}
  if (waiting) {{
    waiting.observe(document.documentElement, {{ childList: true }});
    document.addEventListener('DOMContentLoaded', function() {{ if (waiting) applyTheme(); }});
  }} else {{
    applyTheme();
  }}
  var last = 0;
  function postHeight(h) {{
    if (!Number.isFinite(h)) return;
    h = Math.ceil(h);
    if (h >= 80 && h <= 20000 && Math.abs(h - last) >= 2) {{
      last = h;
      if (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.t3Height) {{
        window.webkit.messageHandlers.t3Height.postMessage(h);
      }}
    }}
  }}
  function reportHeight() {{
    try {{
      var b = document.body, d = document.documentElement;
      if (!b || !d) return;
      var rectH = Math.max(d.getBoundingClientRect().height, b.getBoundingClientRect().height);
      var h = d.scrollHeight > d.clientHeight + 1 ? d.scrollHeight : rectH;
      postHeight(h);
    }} catch (_) {{}}
  }}
  window.addEventListener('message', function(ev) {{
    try {{
      var data = ev && ev.data;
      if (data && data.method === 'ui/notifications/size-changed' && data.params && typeof data.params.height === 'number') {{
        postHeight(data.params.height);
      }}
    }} catch (_) {{}}
  }});
  window.addEventListener('load', function(){{ reportHeight(); setTimeout(reportHeight, 120); setTimeout(reportHeight, 450); }});
  document.addEventListener('DOMContentLoaded', function(){{
    reportHeight();
    if (typeof ResizeObserver !== 'undefined') {{
      try {{ if (document.body) new ResizeObserver(reportHeight).observe(document.body); }} catch (_) {{}}
    }}
  }});
}})();"#,
        cls_op = if is_dark { "add" } else { "remove" },
        mode = if is_dark { "'dark'" } else { "'light'" },
    );
    // A byte order mark this far in would count as text, and start the body too soon.
    let artifact = raw_html.strip_prefix('\u{feff}').unwrap_or(raw_html);
    // The encoding is stated here because an artifact's own `<meta charset>` now comes too late
    // for browsers, which look for it in the first 1024 bytes.
    format!(
        "<!doctype html><html><head>\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{ARTIFACT_CSP}\">\
         <meta charset=\"utf-8\">\
         <script>{NO_WEBRTC_JS}</script>\
         <style id=\"t3-rune-theme\">{theme_css}</style>\
         <script>{bridge_script}</script>\
         </head>{artifact}"
    )
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::ffi::{CStr, c_void};
    use std::mem::ManuallyDrop;
    use std::path::PathBuf;
    use std::ptr::{self, NonNull};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Instant;

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use rune::{NativeView, Waker};
    use rune_objc::app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSView};
    use rune_objc::cf::NSString;
    use rune_objc::class_builder::ivar_ptr_mut;
    use rune_objc::foundation::{NSThread, NSURL};
    use rune_objc::{
        AnyObject, BOOL, Block, CGPoint, CGRect, CGSize, Class, Imp, NO, NSInteger, RcBlock,
        Retained, Sel, class, from_objc_bool, msg_send, msg_send_super, register_once, sel,
    };

    use crate::app::{QuitKey, QuitKeyInput, QuitKeyTracker};
    use crate::protocol::safe_external_url;

    #[link(name = "WebKit", kind = "framework")]
    unsafe extern "C" {}

    struct HandlerState {
        measured_height: Arc<AtomicU32>,
        waker: Option<Waker>,
        allowed_file_url: Mutex<Option<String>>,
    }

    const STATE_IVAR: &CStr = c"_t3State";
    const GESTURE_IVAR: &CStr = c"_t3LastGestureMs";

    static BRIDGE_CLASS: OnceLock<&'static Class> = OnceLock::new();
    static WEBVIEW_CLASS: OnceLock<&'static Class> = OnceLock::new();
    static MONOTONIC_EPOCH: OnceLock<Instant> = OnceLock::new();

    /// Returns a monotonic millisecond counter starting at `1` so `0` always means "no gesture".
    fn monotonic_ms() -> u64 {
        let elapsed = MONOTONIC_EPOCH.get_or_init(Instant::now).elapsed().as_millis();
        (elapsed.min((u64::MAX - 1) as u128) as u64) + 1
    }

    unsafe extern "C-unwind" fn did_receive_script_message(
        this: *mut AnyObject,
        _sel: Sel,
        _controller: *mut AnyObject,
        message: *mut AnyObject,
    ) {
        if this.is_null() || message.is_null() {
            return;
        }
        let state_ptr: *mut c_void = unsafe { read_ivar_ptr(this, STATE_IVAR) };
        if state_ptr.is_null() {
            return;
        }
        let state = unsafe { &*(state_ptr.cast::<HandlerState>()) };

        let name_raw: *const AnyObject = unsafe { msg_send![message, name] };
        let body_raw: *mut AnyObject = unsafe { msg_send![message, body] };
        if name_raw.is_null() || body_raw.is_null() {
            return;
        }
        let Some(name_ns) = (unsafe { NSString::retain_ptr(name_raw) }) else {
            return;
        };
        let name = ns_string_to_rust(&name_ns);

        if name == "t3Height" {
            let responds: BOOL =
                unsafe { msg_send![body_raw, respondsToSelector: sel!(doubleValue)] };
            if from_objc_bool(responds) {
                let h: f64 = unsafe { msg_send![body_raw, doubleValue] };
                if h.is_finite() && (80.0..=20_000.0).contains(&h) {
                    let h_f32 = h.ceil() as f32;
                    let prev = f32::from_bits(state.measured_height.load(Ordering::Acquire));
                    if (h_f32 - prev).abs() >= 2.0 {
                        state
                            .measured_height
                            .store(h_f32.to_bits(), Ordering::Release);
                        if let Some(waker) = state.waker.as_ref() {
                            waker();
                        }
                    }
                }
            }
        }
    }

    unsafe extern "C-unwind" fn decide_policy_for_navigation_action(
        this: *mut AnyObject,
        _sel: Sel,
        web_view: *mut AnyObject,
        navigation_action: *mut AnyObject,
        decision_handler: *const c_void,
    ) {
        const WK_POLICY_CANCEL: NSInteger = 0;
        const WK_POLICY_ALLOW: NSInteger = 1;
        const GESTURE_WINDOW_MS: u64 = 500;

        let decide = |policy: NSInteger| {
            if decision_handler.is_null() {
                return;
            }
            let block = decision_handler.cast::<Block<dyn Fn(NSInteger)>>();
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // SAFETY: WebKit passes a live `void (^)(WKNavigationActionPolicy)` block for the
                // duration of this delegate callback.
                unsafe { (*block).call((policy,)) };
            }));
        };

        if this.is_null() || navigation_action.is_null() {
            decide(WK_POLICY_CANCEL);
            return;
        }
        let state_ptr: *mut c_void = unsafe { read_ivar_ptr(this, STATE_IVAR) };
        if state_ptr.is_null() {
            decide(WK_POLICY_CANCEL);
            return;
        }
        let state = unsafe { &*(state_ptr.cast::<HandlerState>()) };

        let nav_type: NSInteger = unsafe { msg_send![navigation_action, navigationType] };
        let request: *mut AnyObject = unsafe { msg_send![navigation_action, request] };
        if request.is_null() {
            decide(WK_POLICY_CANCEL);
            return;
        }
        let ns_url: *mut AnyObject = unsafe { msg_send![request, URL] };
        if ns_url.is_null() {
            decide(WK_POLICY_CANCEL);
            return;
        }
        let abs_raw: *const AnyObject = unsafe { msg_send![ns_url, absoluteString] };
        if abs_raw.is_null() {
            decide(WK_POLICY_CANCEL);
            return;
        }
        let Some(abs_ns) = (unsafe { NSString::retain_ptr(abs_raw) }) else {
            decide(WK_POLICY_CANCEL);
            return;
        };
        let url_str = ns_string_to_rust(&abs_ns);

        let allowed_file_url = state
            .allowed_file_url
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let has_recent_gesture = if !web_view.is_null() {
            let last = unsafe { read_ivar_u64(web_view, GESTURE_IVAR) };
            last != 0 && monotonic_ms().saturating_sub(last) <= GESTURE_WINDOW_MS
        } else {
            false
        };

        let source_frame: *mut AnyObject = unsafe { msg_send![navigation_action, sourceFrame] };
        let from_main_frame = if source_frame.is_null() {
            false
        } else {
            let main: BOOL = unsafe { msg_send![source_frame, isMainFrame] };
            from_objc_bool(main)
        };

        match super::decide_webview_navigation(
            nav_type,
            &url_str,
            allowed_file_url.as_deref(),
            has_recent_gesture,
        ) {
            super::WebViewNavDecision::Allow => decide(WK_POLICY_ALLOW),
            super::WebViewNavDecision::OpenExternal if from_main_frame => {
                // Consume the gesture so one click opens at most one external browser tab.
                if !web_view.is_null() {
                    unsafe { write_ivar_u64(web_view, GESTURE_IVAR, 0) };
                }
                if let Some(safe) = safe_external_url(&url_str) {
                    let _ = std::process::Command::new("open").arg(safe).spawn();
                }
                decide(WK_POLICY_CANCEL);
            }
            super::WebViewNavDecision::OpenExternal | super::WebViewNavDecision::Cancel => {
                decide(WK_POLICY_CANCEL)
            }
        }
    }

    unsafe extern "C-unwind" fn record_mouse_down(
        this: *mut AnyObject,
        _sel: Sel,
        event: *mut AnyObject,
    ) {
        if !this.is_null() {
            unsafe { write_ivar_u64(this, GESTURE_IVAR, monotonic_ms()) };
            let (): () = unsafe { msg_send_super!(this, class!(WKWebView), mouseDown: event) };
        }
    }

    unsafe extern "C-unwind" fn record_mouse_up(
        this: *mut AnyObject,
        _sel: Sel,
        event: *mut AnyObject,
    ) {
        if !this.is_null() {
            unsafe { write_ivar_u64(this, GESTURE_IVAR, monotonic_ms()) };
            let (): () = unsafe { msg_send_super!(this, class!(WKWebView), mouseUp: event) };
        }
    }

    unsafe extern "C-unwind" fn record_key_down(
        this: *mut AnyObject,
        _sel: Sel,
        event: *mut AnyObject,
    ) {
        if !this.is_null() {
            unsafe { write_ivar_u64(this, GESTURE_IVAR, monotonic_ms()) };
            let (): () = unsafe { msg_send_super!(this, class!(WKWebView), keyDown: event) };
        }
    }

    unsafe extern "C-unwind" fn forward_scroll_wheel(
        this: *mut AnyObject,
        _sel: Sel,
        event: *mut AnyObject,
    ) {
        if this.is_null() || event.is_null() {
            return;
        }
        // Forward vertical scroll wheel events to the enclosing Rune NSView so scrolling the chat
        // timeline over an auto-fitted inline artifact is never trapped by WKWebView.
        let dx: f64 = unsafe { msg_send![event, scrollingDeltaX] };
        let dy: f64 = unsafe { msg_send![event, scrollingDeltaY] };
        if dy.abs() >= dx.abs() {
            let superview: *mut AnyObject = unsafe { msg_send![this, superview] };
            if !superview.is_null() {
                let (): () = unsafe { msg_send![superview, scrollWheel: event] };
                return;
            }
        }
        let (): () = unsafe { msg_send_super!(this, class!(WKWebView), scrollWheel: event) };
    }

    unsafe extern "C-unwind" fn forward_key_equivalent(
        this: *mut AnyObject,
        _sel: Sel,
        event: *mut AnyObject,
    ) -> i8 {
        if !this.is_null() && !event.is_null() {
            const CMD_MASK: usize = 1 << 20;
            const EXTRA_MASK: usize = (1 << 17) | (1 << 18) | (1 << 19); // Shift | Control | Option
            const MOD_MASK: usize = CMD_MASK | EXTRA_MASK;
            let flags: usize = unsafe { msg_send![event, modifierFlags] };
            if (flags & MOD_MASK) == CMD_MASK {
                let key_code: u16 = unsafe { msg_send![event, keyCode] };
                let chars_ptr: *mut AnyObject =
                    unsafe { msg_send![event, charactersIgnoringModifiers] };
                let is_q = if !chars_ptr.is_null()
                    && let Some(ns) = (unsafe { NSString::retain_ptr(chars_ptr.cast_const()) })
                {
                    let s = ns_string_to_rust(&ns);
                    let mut cs = s.chars();
                    match (cs.next(), cs.next()) {
                        (Some(ch), None) => {
                            ch.eq_ignore_ascii_case(&'q')
                                || (ch.is_alphabetic() && !ch.is_ascii() && key_code == 12)
                        }
                        _ => false,
                    }
                } else {
                    key_code == 12
                };
                if is_q {
                    // Hand first responder back to Rune's contentView and forward keyDown: so
                    // Hold-to-Quit receives Cmd+Q + auto-repeats even when WKWebView was focused.
                    let win: *mut AnyObject = unsafe { msg_send![this, window] };
                    if !win.is_null() {
                        let content_view: *mut AnyObject = unsafe { msg_send![win, contentView] };
                        if !content_view.is_null() {
                            let _ok: i8 =
                                unsafe { msg_send![win, makeFirstResponder: content_view] };
                            let (): () = unsafe { msg_send![content_view, keyDown: event] };
                            return 1;
                        }
                    }
                }
            }
        }
        unsafe { msg_send_super!(this, class!(WKWebView), performKeyEquivalent: event) }
    }

    unsafe fn read_ivar_ptr(obj: *mut AnyObject, name: &CStr) -> *mut c_void {
        match unsafe { ivar_ptr_mut::<*mut c_void>(obj, name) } {
            Some(slot) => unsafe { *slot },
            None => ptr::null_mut(),
        }
    }

    unsafe fn write_ivar_ptr(obj: *mut AnyObject, name: &CStr, value: *mut c_void) {
        if let Some(slot) = unsafe { ivar_ptr_mut::<*mut c_void>(obj, name) } {
            unsafe {
                *slot = value;
            }
        }
    }

    unsafe fn read_ivar_u64(obj: *mut AnyObject, name: &CStr) -> u64 {
        match unsafe { ivar_ptr_mut::<u64>(obj, name) } {
            Some(slot) => unsafe { *slot },
            None => 0,
        }
    }

    unsafe fn write_ivar_u64(obj: *mut AnyObject, name: &CStr, value: u64) {
        if let Some(slot) = unsafe { ivar_ptr_mut::<u64>(obj, name) } {
            unsafe {
                *slot = value;
            }
        }
    }

    fn ns_string_to_rust(ns: &NSString) -> String {
        let cstr = ns.utf8_string();
        if cstr.is_null() {
            return String::new();
        }
        unsafe { CStr::from_ptr(cstr) }
            .to_string_lossy()
            .into_owned()
    }

    fn bridge_class() -> &'static Class {
        register_once(&BRIDGE_CLASS, class!(NSObject), c"T3RuneWebViewBridge", |b| {
            unsafe {
                b.add_ivar::<*mut c_void>(STATE_IVAR, c"^v");
                let imp: Imp = std::mem::transmute::<
                    unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject),
                    Imp,
                >(did_receive_script_message);
                b.add_method(
                    sel!(userContentController:didReceiveScriptMessage:),
                    imp,
                    c"v@:@@",
                );
                let nav_imp: Imp = std::mem::transmute::<
                    unsafe extern "C-unwind" fn(
                        *mut AnyObject,
                        Sel,
                        *mut AnyObject,
                        *mut AnyObject,
                        *const c_void,
                    ),
                    Imp,
                >(decide_policy_for_navigation_action);
                b.add_method(
                    sel!(webView:decidePolicyForNavigationAction:decisionHandler:),
                    nav_imp,
                    c"v@:@@@?",
                );
            }
        })
    }

    fn webview_class() -> &'static Class {
        register_once(
            &WEBVIEW_CLASS,
            class!(WKWebView),
            c"T3RuneInlineWKWebView",
            |b| unsafe {
                b.add_ivar::<u64>(GESTURE_IVAR, c"Q");
                let imp: Imp = std::mem::transmute::<
                    unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject),
                    Imp,
                >(forward_scroll_wheel);
                b.add_method(sel!(scrollWheel:), imp, c"v@:@");
                let key_imp: Imp = std::mem::transmute::<
                    unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> i8,
                    Imp,
                >(forward_key_equivalent);
                b.add_method(sel!(performKeyEquivalent:), key_imp, c"B@:@");
                let mouse_down_imp: Imp = std::mem::transmute::<
                    unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject),
                    Imp,
                >(record_mouse_down);
                b.add_method(sel!(mouseDown:), mouse_down_imp, c"v@:@");
                let mouse_up_imp: Imp = std::mem::transmute::<
                    unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject),
                    Imp,
                >(record_mouse_up);
                b.add_method(sel!(mouseUp:), mouse_up_imp, c"v@:@");
                let key_down_imp: Imp = std::mem::transmute::<
                    unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject),
                    Imp,
                >(record_key_down);
                b.add_method(sel!(keyDown:), key_down_imp, c"v@:@");
            },
        )
    }

    /// Has WebKit leave WebRTC out of every page of `config`, and runs [`super::NO_WEBRTC_JS`]
    /// before anything of the artifact, in every frame. `None` if that script couldn't be added.
    ///
    /// # Safety
    ///
    /// Main thread only. `config` is a `WKWebViewConfiguration` and `content_controller` its
    /// `WKUserContentController`.
    unsafe fn forbid_webrtc(
        config: &Retained<AnyObject>,
        content_controller: &Retained<AnyObject>,
    ) -> Option<()> {
        const AT_DOCUMENT_START: NSInteger = 0;
        unsafe {
            // Private, so it may be gone one day. The script below doesn't depend on it.
            let preferences: *mut AnyObject = msg_send![config, preferences];
            let setter = sel!(_setPeerConnectionEnabled:);
            if !preferences.is_null() {
                let responds: BOOL = msg_send![preferences, respondsToSelector: setter];
                if from_objc_bool(responds) {
                    let (): () = msg_send![preferences, _setPeerConnectionEnabled: NO];
                }
            }
            let source = NSString::from_str(super::NO_WEBRTC_JS);
            let alloc: *mut AnyObject = msg_send![class!(WKUserScript), alloc];
            let raw: *mut AnyObject = msg_send![
                alloc,
                initWithSource: source.as_objc_ptr(),
                injectionTime: AT_DOCUMENT_START,
                forMainFrameOnly: NO
            ];
            let script: Retained<AnyObject> = Retained::from_retained(raw)?;
            let (): () = msg_send![content_controller, addUserScript: script.as_ptr()];
        }
        Some(())
    }

    /// [`super::BLOCK_REMOTE_LOADS_JSON`] as WebKit compiled it, once for all artifacts.
    enum RemoteBlock {
        NotAsked,
        /// The content controllers to give it to when it is there. They are retained here, so the
        /// answer finds them alive even when their web view is long gone.
        Compiling(Vec<Retained<AnyObject>>),
        Ready(Retained<AnyObject>),
        Unavailable,
    }

    thread_local! {
        /// Only the main thread's is used. Never dropped: WebKit is on its way out by then.
        static REMOTE_BLOCK: ManuallyDrop<RefCell<RemoteBlock>> =
            const { ManuallyDrop::new(RefCell::new(RemoteBlock::NotAsked)) };
    }

    /// Blocks remote loads in the web views of `content_controller`: at once if the rules are
    /// compiled, else as soon as they are. Until then the page's own policy blocks them alone.
    ///
    /// # Safety
    ///
    /// Main thread only. `content_controller` is a `WKUserContentController`.
    unsafe fn block_remote_loads(content_controller: &Retained<AnyObject>) {
        let ask = REMOTE_BLOCK.with(|state| match &mut *state.borrow_mut() {
            RemoteBlock::Ready(rules) => {
                let (): () =
                    unsafe { msg_send![content_controller, addContentRuleList: rules.as_ptr()] };
                false
            }
            RemoteBlock::Compiling(waiting) => {
                if waiting.len() < 64 {
                    waiting.push(content_controller.clone());
                }
                false
            }
            RemoteBlock::Unavailable => false,
            state @ RemoteBlock::NotAsked => {
                *state = RemoteBlock::Compiling(vec![content_controller.clone()]);
                true
            }
        });
        if !ask {
            return;
        }
        unsafe {
            let store: *mut AnyObject = msg_send![class!(WKContentRuleListStore), defaultStore];
            if store.is_null() {
                remote_block_compiled(None);
                return;
            }
            // It captures nothing, and WebKit keeps its own copy until it has called it. What it is
            // called with is a live `WKContentRuleList`, or nil and an error.
            let done = RcBlock::new(|rules: *mut AnyObject, _error: *mut AnyObject| {
                remote_block_compiled(Retained::retain_raw(rules));
            });
            let identifier = NSString::from_str("r3-artifact-block-remote-loads");
            let rules = NSString::from_str(super::BLOCK_REMOTE_LOADS_JSON);
            let (): () = msg_send![
                store,
                compileContentRuleListForIdentifier: identifier.as_objc_ptr(),
                encodedContentRuleList: rules.as_objc_ptr(),
                completionHandler: done.as_ptr().cast::<c_void>()
            ];
        }
    }

    /// WebKit's answer, which it gives on the main thread.
    fn remote_block_compiled(rules: Option<Retained<AnyObject>>) {
        if !NSThread::is_main_thread() {
            return;
        }
        if rules.is_none() {
            eprintln!("[r3] WebKit didn't compile the rules that block remote loads in artifacts");
        }
        let now = rules.clone().map_or(RemoteBlock::Unavailable, RemoteBlock::Ready);
        let before = REMOTE_BLOCK.with(|state| state.replace(now));
        if let (RemoteBlock::Compiling(waiting), Some(rules)) = (before, rules) {
            for content_controller in waiting {
                // SAFETY: on the main thread; both are live objects retained here.
                let (): () = unsafe {
                    msg_send![&content_controller, addContentRuleList: rules.as_ptr()]
                };
            }
        }
    }

    pub struct MacWebViewHost {
        webview: Retained<NSView>,
        content_controller: Retained<AnyObject>,
        handler: Retained<AnyObject>,
        state_box: *mut HandlerState,
        temp_html_file: Option<PathBuf>,
    }

    impl MacWebViewHost {
        pub fn mount(
            slot: &NativeView,
            measured_height: Arc<AtomicU32>,
            waker: Option<Waker>,
        ) -> Option<Self> {
            if !NSThread::is_main_thread() {
                return None;
            }
            let handle = slot.window_handle().ok()?;
            let container_ptr = match handle.as_raw() {
                RawWindowHandle::AppKit(ak) => ak.ns_view.as_ptr().cast::<NSView>(),
                _ => return None,
            };
            let container = unsafe { Retained::retain_raw(container_ptr) }?;

            let config: Retained<AnyObject> = unsafe {
                let alloc: *mut AnyObject = msg_send![class!(WKWebViewConfiguration), alloc];
                let raw: *mut AnyObject = msg_send![alloc, init];
                Retained::from_retained(raw)?
            };

            // Ephemeral non-persistent data store (zero shared cookies/localStorage).
            unsafe {
                let store: *mut AnyObject =
                    msg_send![class!(WKWebsiteDataStore), nonPersistentDataStore];
                if !store.is_null() {
                    let (): () = msg_send![&config, setWebsiteDataStore: store];
                }
            }

            let content_controller: Retained<AnyObject> = unsafe {
                let raw: *mut AnyObject = msg_send![&config, userContentController];
                Retained::retain_raw(raw)?
            };

            // Ahead of the first load, which only the returned host can start.
            unsafe {
                forbid_webrtc(&config, &content_controller)?;
                block_remote_loads(&content_controller);
            }

            struct StateBoxGuard {
                ptr: *mut HandlerState,
                handler: Option<Retained<AnyObject>>,
                content_controller: Option<Retained<AnyObject>>,
            }
            impl Drop for StateBoxGuard {
                fn drop(&mut self) {
                    if let Some(ref cc) = self.content_controller {
                        unsafe {
                            let h_name = NSString::from_str("t3Height");
                            let (): () = msg_send![
                                cc,
                                removeScriptMessageHandlerForName: h_name.as_objc_ptr()
                            ];
                        }
                    }
                    if let Some(ref handler) = self.handler {
                        unsafe {
                            write_ivar_ptr(handler.as_ptr(), STATE_IVAR, ptr::null_mut());
                        }
                    }
                    if !self.ptr.is_null() {
                        unsafe {
                            drop(Box::from_raw(self.ptr));
                        }
                        self.ptr = ptr::null_mut();
                    }
                }
            }

            let mut state_guard = StateBoxGuard {
                ptr: Box::into_raw(Box::new(HandlerState {
                    measured_height,
                    waker,
                    allowed_file_url: Mutex::new(None),
                })),
                handler: None,
                content_controller: None,
            };

            let handler: Retained<AnyObject> = unsafe {
                let alloc: *mut AnyObject = msg_send![bridge_class(), alloc];
                let raw: *mut AnyObject = msg_send![alloc, init];
                let retained = Retained::from_retained(raw)?;
                write_ivar_ptr(retained.as_ptr(), STATE_IVAR, state_guard.ptr.cast());
                retained
            };
            state_guard.handler = unsafe { Retained::retain_raw(handler.as_ptr()) };

            unsafe {
                let h_name = NSString::from_str("t3Height");
                let (): () = msg_send![
                    &content_controller,
                    addScriptMessageHandler: handler.as_ptr(),
                    name: h_name.as_objc_ptr()
                ];
            }
            state_guard.content_controller =
                unsafe { Retained::retain_raw(content_controller.as_ptr()) };

            let bounds = container.bounds();
            let init_frame = CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize {
                    width: bounds.size.width.max(320.0),
                    height: bounds.size.height.max(120.0),
                },
            };

            let webview: Retained<NSView> = unsafe {
                let alloc: *mut AnyObject = msg_send![webview_class(), alloc];
                let raw: *mut NSView =
                    msg_send![alloc, initWithFrame: init_frame, configuration: config.as_ptr()];
                Retained::from_retained(raw)?
            };

            unsafe {
                let (): () = msg_send![&webview, setNavigationDelegate: handler.as_ptr()];
            }

            // Transparent background so the artifact blends cleanly into OLED dark / zinc light.
            unsafe {
                let no_num: *mut AnyObject = msg_send![class!(NSNumber), numberWithBool: NO];
                let key = NSString::from_str("drawsBackground");
                let (): () = msg_send![
                    &webview,
                    setValue: no_num,
                    forKey: key.as_objc_ptr()
                ];
            }

            // Keep the WKWebView locked to its NativeView container as Rune resizes/measures height.
            unsafe {
                const NS_VIEW_WIDTH_SIZABLE: usize = 2;
                const NS_VIEW_HEIGHT_SIZABLE: usize = 16;
                let (): () = msg_send![
                    &webview,
                    setAutoresizingMask: (NS_VIEW_WIDTH_SIZABLE | NS_VIEW_HEIGHT_SIZABLE)
                ];
            }

            container.add_subview(&webview);
            slot.set_occupied(true);

            let state_box = state_guard.ptr;
            state_guard.ptr = ptr::null_mut();
            state_guard.handler = None;
            state_guard.content_controller = None;
            std::mem::forget(state_guard);

            Some(Self {
                webview,
                content_controller,
                handler,
                state_box,
                temp_html_file: None,
            })
        }

        pub fn load_html_string(&mut self, html: &str) {
            if !NSThread::is_main_thread() {
                return;
            }
            if let Some(old_path) = self.temp_html_file.take() {
                let _ = std::fs::remove_file(old_path);
            }
            if !self.state_box.is_null() {
                let state = unsafe { &*self.state_box };
                *state.allowed_file_url.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            // Large self-contained artifacts (e.g. embedded Retina before/after PNGs) can exceed
            // WKWebView's XPC IPC buffer for `loadHTMLString:baseURL:`. Stream them through a
            // private 0600 single-file URL (read access restricted strictly to that file).
            const LARGE_HTML_THRESHOLD: usize = 512 * 1024;
            if html.len() >= LARGE_HTML_THRESHOLD
                && let Ok(path) = super::write_private_artifact_html(html)
                && let Some(path_str) = path.to_str()
            {
                let file_url = NSURL::file_url_with_path_is_directory(
                    &NSString::from_str(path_str),
                    false,
                );
                let abs_url = unsafe {
                    let raw: *const AnyObject = msg_send![file_url.as_objc_ptr(), absoluteString];
                    (!raw.is_null())
                        .then(|| NSString::retain_ptr(raw))
                        .flatten()
                        .map(|ns| ns_string_to_rust(&ns))
                };
                if !self.state_box.is_null() {
                    let state = unsafe { &*self.state_box };
                    *state.allowed_file_url.lock().unwrap_or_else(|e| e.into_inner()) = abs_url;
                }
                unsafe {
                    let _nav: *mut AnyObject = msg_send![
                        &self.webview,
                        loadFileURL: file_url.as_objc_ptr(),
                        allowingReadAccessToURL: file_url.as_objc_ptr()
                    ];
                }
                self.temp_html_file = Some(path);
                return;
            }
            unsafe {
                let html_ns = NSString::from_str(html);
                let null_url: *const AnyObject = ptr::null();
                let _nav: *mut AnyObject = msg_send![
                    &self.webview,
                    loadHTMLString: html_ns.as_objc_ptr(),
                    baseURL: null_url
                ];
            }
        }

        pub fn eval_js(&self, js: &str) {
            if !NSThread::is_main_thread() {
                return;
            }
            unsafe {
                let js_ns = NSString::from_str(js);
                let null_cb: *const AnyObject = ptr::null();
                let (): () = msg_send![
                    &self.webview,
                    evaluateJavaScript: js_ns.as_objc_ptr(),
                    completionHandler: null_cb
                ];
            }
        }
    }

    /// Whether exactly ⌘ is held, ignoring Caps Lock and Fn.
    fn command_only(flags: NSEventModifierFlags) -> bool {
        flags.contains(NSEventModifierFlags::Command)
            && !flags.contains(NSEventModifierFlags::Shift)
            && !flags.contains(NSEventModifierFlags::Control)
            && !flags.contains(NSEventModifierFlags::Option)
    }

    /// Reads `event` for the tracker. Key-only properties raise on a modifier event.
    fn quit_key_input(event: &NSEvent) -> Option<QuitKeyInput> {
        let command_only = command_only(event.modifier_flags());
        match event.event_type() {
            NSEventType::FlagsChanged => Some(QuitKeyInput::Modifiers { command_only }),
            NSEventType::KeyUp => Some(QuitKeyInput::Up { code: event.key_code() }),
            NSEventType::KeyDown => Some(QuitKeyInput::Down {
                code: event.key_code(),
                // `characters` follows the layout's ⌘ mapping, as the menu's shortcuts do.
                quit_chord: command_only
                    && event
                        .characters()
                        .is_some_and(|c| c.to_string().eq_ignore_ascii_case("q"))
                    && !modal_panel_open(),
                repeat: event.is_a_repeat(),
            }),
            _ => None,
        }
    }

    /// A modal panel (a file picker) decides about ⌘Q itself.
    fn modal_panel_open() -> bool {
        // SAFETY: only called from the event monitor, on the main thread of a running app;
        // `-modalWindow` returns a nullable `NSWindow *`.
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let window: *mut AnyObject = msg_send![app, modalWindow];
            !window.is_null()
        }
    }

    pub fn watch_quit_key(tx: Sender<(QuitKey, Instant)>, waker: Waker) {
        static WATCHING: AtomicBool = AtomicBool::new(false);
        if !NSThread::is_main_thread() || WATCHING.swap(true, Ordering::AcqRel) {
            return;
        }
        let tracker = RefCell::new(QuitKeyTracker::default());
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            let raw = event.as_ptr();
            // SAFETY: AppKit passes a live event for the length of this main-thread call.
            let event = unsafe { event.as_ref() };
            let (Some(input), Ok(mut tracker)) = (quit_key_input(event), tracker.try_borrow_mut())
            else {
                return raw;
            };
            let (key, taken) = tracker.step(input);
            if let Some(key) = key
                && tx.send((key, Instant::now())).is_ok()
            {
                waker();
            }
            if taken { ptr::null_mut() } else { raw }
        });
        // SAFETY: on the main thread; AppKit copies the block, which returns its own event or null.
        let monitor = unsafe {
            NSEvent::add_local_monitor(
                NSEventMask::KeyDown | NSEventMask::KeyUp | NSEventMask::FlagsChanged,
                &handler,
            )
        };
        // Watches for the app's lifetime.
        std::mem::forget(monitor);
    }

    pub fn command_key_down() -> bool {
        // SAFETY: `+[NSEvent modifierFlags]` takes no arguments and returns `NSEventModifierFlags`.
        let flags: NSEventModifierFlags = unsafe { msg_send![class!(NSEvent), modifierFlags] };
        flags.contains(NSEventModifierFlags::Command)
    }

    pub fn set_window_title(title: &str) {
        if !NSThread::is_main_thread() {
            return;
        }
        unsafe {
            let app_cls = class!(NSApplication);
            let app: *mut AnyObject = msg_send![app_cls, sharedApplication];
            if app.is_null() {
                return;
            }
            let mut win: *mut AnyObject = msg_send![app, keyWindow];
            if win.is_null() {
                win = msg_send![app, mainWindow];
            }
            if win.is_null() {
                let windows: *mut AnyObject = msg_send![app, windows];
                if !windows.is_null() {
                    let count: usize = msg_send![windows, count];
                    if count > 0 {
                        win = msg_send![windows, objectAtIndex: 0usize];
                    }
                }
            }
            if win.is_null() {
                return;
            }
            let ns = NSString::from_str(title);
            let (): () = msg_send![win, setTitle: ns.as_objc_ptr()];
        }
    }

    impl Drop for MacWebViewHost {
        fn drop(&mut self) {
            let detached_on_main = NSThread::is_main_thread();
            if detached_on_main {
                unsafe {
                    let nil: *const AnyObject = ptr::null();
                    let (): () = msg_send![&self.webview, stopLoading];
                    let (): () = msg_send![&self.webview, setNavigationDelegate: nil];
                    let h_name = NSString::from_str("t3Height");
                    let (): () = msg_send![
                        &self.content_controller,
                        removeScriptMessageHandlerForName: h_name.as_objc_ptr()
                    ];
                    write_ivar_ptr(self.handler.as_ptr(), STATE_IVAR, ptr::null_mut());
                    let (): () = msg_send![&self.webview, removeFromSuperview];
                }
            }
            if let Some(path) = self.temp_html_file.take() {
                let _ = std::fs::remove_file(path);
            }
            if detached_on_main && !self.state_box.is_null() {
                unsafe {
                    drop(Box::from_raw(self.state_box));
                }
                self.state_box = ptr::null_mut();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injected_bridge_avoids_viewport_height_ratchet() {
        let html = "<!doctype html><html><head><title>Chart</title></head><body><div id='c'></div></body></html>";
        let injected = inject_theme_and_bridge(html, true);
        assert!(injected.contains("height: auto !important; min-height: 0 !important;"));
        assert!(injected.contains("d.scrollHeight > d.clientHeight + 1 ? d.scrollHeight : rectH"));
        assert!(injected.contains("ui/notifications/size-changed"));
        assert!(!injected.contains("new ResizeObserver(reportHeight).observe(document.documentElement)"));
        assert!(!injected.contains("t3OpenLink"));

        let csp_pos = injected
            .find("http-equiv=\"Content-Security-Policy\"")
            .expect("CSP meta injected");
        let title_pos = injected.find("<title>Chart</title>").expect("title preserved");
        assert!(csp_pos < title_pos, "CSP must appear before artifact head tags");
    }

    /// What r3 puts ahead of an artifact: everything up to the end of its own `<head>`.
    fn prefix_of(injected: &str) -> &str {
        let end = injected.find("</head>").expect("r3's own head is closed") + "</head>".len();
        &injected[..end]
    }

    #[test]
    fn injected_csp_cannot_be_bypassed_by_comments_or_early_scripts() {
        const EVIL: &str = "<script src=\"https://evil.example/x.js\"></script>";
        let cases = [
            "<!-- <head> -->EVIL",
            "<!doctype html>EVIL<head></head>",
            "<header>Title</header><img src=\"https://evil.example/p.png\">",
            "<!doctype html><html><body><img src=\"https://evil.example/p.png\"></body></html>",
            "<!doctype html><html><head>EVIL</head><body></body></html>",
            // Comments that a browser ends sooner than a search for `-->` does.
            "<!-->EVIL<!-- --><html><head></head></html>",
            "<!--->EVIL<!-- --><html><head></head></html>",
            "<!-- x --!>EVIL<!-- --><html><head></head></html>",
            "<!-- never closed EVIL",
            // Tags that end at their first `>`, whatever quotes are before it.
            "<!doctype html \">EVIL<p title=\"><html><head></head></html>",
            "<html x\">EVIL<p title=\"><head></head></html>",
            "<html a=b\">EVIL<p title=\"><head></head></html>",
            "<html><head x\">EVIL<p title=\"></head></html>",
            // Text that would swallow whatever is put in after it.
            "<script>document.write('<plaintext>')</script>EVIL<html><head></head></html>",
            "<script>document.write('<!--')</script><head></head>EVIL",
            "<title>-->EVIL</title><head></head>",
            "<!--<title>-->EVIL</title><head></head>",
            "</head></html><head>EVIL</head>",
            "\u{feff}<!doctype html>EVIL",
            "EVIL",
            "",
        ];
        for is_dark in [false, true] {
            // There are two prefixes, and an artifact has no other say in what is in them.
            let fragment = inject_theme_and_bridge("", is_dark);
            let document = inject_theme_and_bridge("<html>", is_dark);
            let prefixes = [prefix_of(&fragment), prefix_of(&document)];
            for prefix in prefixes {
                assert!(prefix.starts_with(
                    "<!doctype html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none';"
                ));
                for rule in ["connect-src 'none'", "frame-src 'none'", "form-action 'none'", "webrtc 'block'"] {
                    assert!(prefix.contains(rule), "missing {rule}");
                }
                assert!(!prefix.contains("t3OpenLink"));
                assert!(prefix.contains(NO_WEBRTC_JS));
                assert_eq!(prefix.matches("<script>").count(), prefix.matches("</script>").count());
                assert!(!prefix.contains("<!--"));
                let charset = prefix.find("<meta charset=\"utf-8\">").expect("states its encoding");
                assert!(charset < 1000, "browsers look for it in the first 1024 bytes");
            }
            for case in cases {
                let html = case.replace("EVIL", EVIL);
                let injected = inject_theme_and_bridge(&html, is_dark);
                let artifact = injected
                    .strip_prefix(prefixes[0])
                    .or_else(|| injected.strip_prefix(prefixes[1]))
                    .unwrap_or_else(|| panic!("something is ahead of the policy for {html}"));
                assert_eq!(artifact, html.trim_start_matches('\u{feff}'), "left as it was");
            }
        }
    }

    #[test]
    fn theme_waits_for_the_body_only_in_whole_documents() {
        for whole in [
            "<html>",
            "<!doctype html><HTML lang=en><body>",
            "<title>x</title></head><p>",
            "<html\nclass=\"h-full\">",
        ] {
            assert!(is_whole_document(whole), "{whole}");
        }
        for fragment in ["", "<", "<div>é</div>", "<header>x</header>", "<htmlx>", "a < html"] {
            assert!(!is_whole_document(fragment), "{fragment}");
        }
        assert!(inject_theme_and_bridge("<html class=a>", true).contains("var waiting = true ?"));
        assert!(inject_theme_and_bridge("<p>", true).contains("var waiting = false ?"));
    }

    #[test]
    fn webkit_layer_blocks_webrtc_and_remote_loads() {
        for name in [
            "RTCPeerConnection",
            "webkitRTCPeerConnection",
            "mozRTCPeerConnection",
            "RTCIceCandidate",
            "RTCSessionDescription",
            "RTCDataChannel",
        ] {
            assert!(NO_WEBRTC_JS.contains(&format!("'{name}'")), "{name}");
        }
        assert!(NO_WEBRTC_JS.contains("configurable:false"));

        let rules: serde_json::Value = serde_json::from_str(BLOCK_REMOTE_LOADS_JSON).unwrap();
        let filters: Vec<&str> = rules
            .as_array()
            .unwrap()
            .iter()
            .map(|rule| {
                assert_eq!(rule["action"]["type"], "block");
                rule["trigger"]["url-filter"].as_str().unwrap()
            })
            .collect();
        // `file:` stays out of it: large artifacts are loaded from one.
        assert_eq!(filters, ["^https?:", "^wss?:"]);
    }

    #[test]
    fn webview_navigation_policy_blocks_unprompted_navigation_and_synthetic_clicks() {
        const LINK: isize = 0;
        const FORM: isize = 1;
        const OTHER: isize = -1;
        let allowed_file = "file:///private/tmp/r3-artifacts-1/artifact-1.html";

        // Initial loads and same-document hash links are allowed.
        assert_eq!(
            decide_webview_navigation(OTHER, "about:blank", None, false),
            WebViewNavDecision::Allow
        );
        assert_eq!(
            decide_webview_navigation(LINK, "about:blank#section-2", None, true),
            WebViewNavDecision::Allow
        );
        assert_eq!(
            decide_webview_navigation(OTHER, allowed_file, Some(allowed_file), false),
            WebViewNavDecision::Allow
        );
        assert_eq!(
            decide_webview_navigation(
                LINK,
                "file:///private/tmp/r3-artifacts-1/artifact-1.html#chart",
                Some(allowed_file),
                true,
            ),
            WebViewNavDecision::Allow
        );

        // Real user click on a safe http(s) link opens externally instead of navigating in-place.
        assert_eq!(
            decide_webview_navigation(LINK, "https://example.com/docs", Some(allowed_file), true),
            WebViewNavDecision::OpenExternal
        );

        // Synthetic `.click()` without a recent native gesture is blocked.
        assert_eq!(
            decide_webview_navigation(
                LINK,
                "https://evil.example/exfil?x=1",
                Some(allowed_file),
                false,
            ),
            WebViewNavDecision::Cancel
        );

        // Scripted navigation, form posts, and non-http(s) schemes are always cancelled.
        for (nav_type, url, gesture) in [
            (OTHER, "https://evil.example/exfil", true),
            (FORM, "https://evil.example/post", true),
            (LINK, "file:///etc/passwd", true),
            (OTHER, "file:///etc/passwd", true),
            (LINK, "javascript:alert(1)", true),
            (LINK, "r3://pair?token=secret", true),
            (OTHER, "data:text/html,<h1>phish</h1>", true),
            (OTHER, "about:blank?leak=1", false),
        ] {
            assert_eq!(
                decide_webview_navigation(nav_type, url, Some(allowed_file), gesture),
                WebViewNavDecision::Cancel,
                "expected cancel for nav_type={nav_type}, url={url}, gesture={gesture}"
            );
        }
    }

    #[test]
    fn private_artifact_temp_file_is_unique_and_restricted() {
        let p1 = write_private_artifact_html("<h1>one</h1>").unwrap();
        let p2 = write_private_artifact_html("<h1>two</h1>").unwrap();
        assert_ne!(p1, p2);
        assert_eq!(std::fs::read_to_string(&p1).unwrap(), "<h1>one</h1>");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = std::fs::symlink_metadata(&p1).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600);
            let dir_mode = std::fs::symlink_metadata(p1.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
        }
        let _ = std::fs::remove_file(p1);
        let _ = std::fs::remove_file(p2);
    }
}
