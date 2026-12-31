#![forbid(unsafe_code)]

//! The browser a server runs: its tabs, the local sites it can open, and what is said on the
//! stream that shows a page.

use serde_json::{Value, json};
use url::{Host, Url};

use super::{is_loopback_host, is_unsafe_display_char};

/// The longest address the server takes.
const MAX_ADDRESS: usize = 2048;
/// Where the address field looks for words that are not an address.
const SEARCH: &str = "https://duckduckgo.com/";

fn text(val: &Value, key: &str) -> Option<String> {
    val.get(key)?.as_str().map(str::to_owned)
}

fn flag(val: &Value, key: &str) -> bool {
    val.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn number(val: &Value, key: &str) -> Option<f32> {
    val.get(key)?.as_f64().map(|n| n as f32).filter(|n| n.is_finite())
}

/// How far a tab got with its page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum PageLoad {
    #[default]
    Blank,
    Loading,
    Loaded,
    Failed {
        /// The browser's name for what went wrong, such as `ERR_CONNECTION_REFUSED`.
        reason: String,
    },
    /// The address was a file that the browser can't show, so it was downloaded.
    File(PageFile),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PageFile {
    pub id: String,
    pub name: String,
}

/// Strips path separators, control, bidirectional and invisible characters, and leading dots from
/// server-supplied filenames so a remote site cannot suggest traversal paths or spoofed filenames
/// (`invoice⟨U+202E⟩gpj.exe` reads as `invoiceexe.jpg`) to the Save dialog.
pub fn sanitize_file_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = base
        .chars()
        .filter(|&c| !c.is_control() && !is_unsafe_display_char(c) && !matches!(c, '/' | '\\'))
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.');
    let truncated: String = trimmed.chars().take(180).collect();
    let truncated = truncated.trim();
    if truncated.is_empty() || matches!(truncated, "." | "..") {
        "download".to_owned()
    } else {
        truncated.to_owned()
    }
}

impl PageFile {
    fn from_wire(val: &Value) -> Option<Self> {
        Some(Self { id: text(val, "id")?, name: sanitize_file_name(&text(val, "fileName")?) })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowserTab {
    pub thread_id: String,
    pub tab_id: String,
    pub url: String,
    pub title: String,
    pub load: PageLoad,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// An agent works in it and doesn't show it.
    pub in_background: bool,
    /// An agent, or another client, asked for it to be shown.
    pub revealed: bool,
    /// Which time it was asked for, and whether what is on screen has to give way.
    pub reveal_request: Option<(String, bool)>,
    /// The tab whose page opened this one.
    pub opener: Option<String>,
}

impl BrowserTab {
    /// `None` for a tab that runs in a desktop client and not on the server.
    pub fn from_wire(val: &Value) -> Option<Self> {
        if val.get("runtime")?.as_str()? != "server" {
            return None;
        }
        let status = val.get("navStatus")?;
        let load = match status.get("_tag")?.as_str()? {
            "Idle" => PageLoad::Blank,
            "Loading" => PageLoad::Loading,
            "LoadFailed" => failure(status),
            _ => PageLoad::Loaded,
        };
        let request = val.get("revealRequest");
        Some(Self {
            thread_id: text(val, "threadId")?,
            tab_id: text(val, "tabId")?,
            url: text(status, "url").unwrap_or_default(),
            title: text(status, "title").unwrap_or_default(),
            load,
            can_go_back: flag(val, "canGoBack"),
            can_go_forward: flag(val, "canGoForward"),
            in_background: val.get("reveal").and_then(Value::as_bool) == Some(false),
            revealed: flag(val, "reveal"),
            reveal_request: request.and_then(|r| Some((text(r, "id")?, flag(r, "force")))),
            opener: text(val, "openerTabId"),
        })
    }

    /// What to call it: the title of its page, or where that is.
    pub fn label(&self) -> String {
        let title = self.title.trim();
        if !title.is_empty() {
            return title.to_owned();
        }
        match site_of(&self.url) {
            site if site.is_empty() => "New tab".to_owned(),
            site => site,
        }
    }
}

fn failure(val: &Value) -> PageLoad {
    match val.get("download").and_then(PageFile::from_wire) {
        Some(file) => PageLoad::File(file),
        None => PageLoad::Failed { reason: text(val, "description").unwrap_or_default() },
    }
}

/// Why a page didn't load, in words.
pub fn load_failure(reason: &str) -> &str {
    match reason {
        "ERR_NAME_NOT_RESOLVED" | "ERR_NAME_RESOLUTION_FAILED" => "There is no site at this address",
        "ERR_CONNECTION_REFUSED" => "Nothing answers at this address. Is the server running?",
        "ERR_CONNECTION_RESET" => "The connection was reset",
        "ERR_CONNECTION_CLOSED" => "The connection was closed",
        "ERR_CONNECTION_TIMED_OUT" | "ERR_TIMED_OUT" => "It took too long to answer",
        "ERR_INTERNET_DISCONNECTED" => "The server has no internet connection",
        "ERR_CERT_AUTHORITY_INVALID" => "Its certificate is not from a known authority",
        "ERR_CERT_COMMON_NAME_INVALID" => "Its certificate is for another site",
        "ERR_CERT_DATE_INVALID" => "Its certificate has expired or is not valid yet",
        "ERR_TOO_MANY_REDIRECTS" => "It sends the browser from page to page without end",
        "" => "The page could not be loaded",
        other => other,
    }
}

/// The tabs of a thread, when they were asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowserTabList {
    pub tabs: Vec<BrowserTab>,
    /// Which run of the server counts the changes.
    pub epoch: String,
    /// The last change that is in it.
    pub revision: u64,
}

impl BrowserTabList {
    pub fn from_wire(val: &Value) -> Option<Self> {
        Some(Self {
            tabs: val.get("sessions")?.as_array()?.iter().filter_map(BrowserTab::from_wire).collect(),
            epoch: text(val, "serverEpoch")?,
            revision: val.get("revision")?.as_u64()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserTabChange {
    /// It is new, or another page is in it.
    Now(Box<BrowserTab>),
    Failed {
        url: String,
        title: String,
        load: PageLoad,
        can_go_back: Option<bool>,
        can_go_forward: Option<bool>,
    },
    Closed,
}

/// A change to one of the tabs of any thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserNews {
    pub thread_id: String,
    pub tab_id: String,
    pub epoch: String,
    pub revision: u64,
    pub change: BrowserTabChange,
}

impl BrowserNews {
    pub fn from_wire(val: &Value) -> Option<Self> {
        let change = match val.get("type")?.as_str()? {
            "opened" | "navigated" | "resized" => {
                BrowserTabChange::Now(Box::new(BrowserTab::from_wire(val.get("snapshot")?)?))
            }
            "failed" => BrowserTabChange::Failed {
                url: text(val, "url")?,
                title: text(val, "title").unwrap_or_default(),
                load: failure(val),
                can_go_back: val.get("canGoBack").and_then(Value::as_bool),
                can_go_forward: val.get("canGoForward").and_then(Value::as_bool),
            },
            "closed" => BrowserTabChange::Closed,
            _ => return None,
        };
        Some(Self {
            thread_id: text(val, "threadId")?,
            tab_id: text(val, "tabId")?,
            epoch: text(val, "serverEpoch")?,
            revision: val.get("revision")?.as_u64()?,
            change,
        })
    }
}

/// Something that listens on the server's machine and may be a site.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LocalSite {
    pub url: String,
    pub port: u16,
    pub process: Option<String>,
    /// The thread whose terminal or agent started it.
    pub thread_id: Option<String>,
}

impl LocalSite {
    fn from_wire(val: &Value) -> Option<Self> {
        let of = |key: &str| val.get(key).and_then(|owner| text(owner, "threadId"));
        Some(Self {
            url: text(val, "url").filter(|url| is_web(url))?,
            port: u16::try_from(val.get("port")?.as_u64()?).ok()?,
            process: text(val, "processName").filter(|name| !name.trim().is_empty()),
            thread_id: of("terminal").or_else(|| of("agent")),
        })
    }

    pub fn list_from_wire(val: &Value) -> Option<Vec<Self>> {
        Some(val.get("servers")?.as_array()?.iter().filter_map(Self::from_wire).collect())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PageHolder {
    You,
    Agent,
    AnotherViewer,
    Nobody,
}

/// A question that stops the page until it is answered.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PageDialog {
    pub id: Option<String>,
    /// `alert`, `confirm`, `prompt`, `beforeunload` or `auth`.
    pub kind: String,
    pub message: String,
    pub default_value: String,
    /// The site asks for a name and a password.
    pub sign_in: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PageControl {
    /// Whether this sign-in may use the page at all.
    pub can_operate: bool,
    pub holder: PageHolder,
    pub dialog: Option<Box<PageDialog>>,
}

impl PageControl {
    pub fn is_yours(&self) -> bool {
        self.can_operate && self.holder == PageHolder::You
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageMenu {
    pub id: String,
    /// What each one says, and whether it can be chosen.
    pub options: Vec<(String, bool)>,
    pub selected: Option<usize>,
    /// Where the field is in the page: left, top, width and height.
    pub at: [f32; 4],
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileRequest {
    pub id: String,
    pub multiple: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PageDownload {
    pub file: PageFile,
    pub bytes: u64,
}

/// What the server needs before its browser can start.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HostSetup {
    pub libraries: bool,
    pub command: String,
}

impl HostSetup {
    pub fn from_text(raw: &str) -> Option<Self> {
        let val: Value = serde_json::from_str(raw).ok()?;
        Some(Self { libraries: val.get("need")?.as_str()? == "libraries", command: text(&val, "command")? })
    }
}

/// What the stream of a page says besides its pictures. Places are in the page's own pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum PageNews {
    TakesFrameCap,
    Size([f32; 2]),
    Control(PageControl),
    /// The page copied it.
    Copied(String),
    OpenedTab(String),
    /// Where the agent has its pointer.
    AgentPointer { at: [f32; 2], clicks: bool },
    Menu(PageMenu),
    MenuGone(String),
    WantsFiles(FileRequest),
    WantsNoFiles(String),
    Download(PageDownload),
    HostSetup(HostSetup),
    Unavailable(String),
}

impl PageNews {
    pub fn from_text(raw: &str) -> Option<Self> {
        let val: Value = serde_json::from_str(raw).ok()?;
        let val = &val;
        Some(match val.get("type")?.as_str()? {
            "frameCapSupported" => Self::TakesFrameCap,
            "viewport" => {
                let size = [number(val, "width")?, number(val, "height")?];
                if size.iter().any(|side| *side < 1.0) {
                    return None;
                }
                Self::Size(size)
            }
            "control" => Self::Control(PageControl {
                can_operate: val.get("canOperate")?.as_bool()?,
                holder: match val.get("controller")?.as_str()? {
                    "you" => PageHolder::You,
                    "agent" => PageHolder::Agent,
                    "another-viewer" => PageHolder::AnotherViewer,
                    _ => PageHolder::Nobody,
                },
                dialog: val.get("dialog").filter(|dialog| !dialog.is_null()).and_then(|dialog| {
                    Some(Box::new(PageDialog {
                        id: text(dialog, "dialogId"),
                        kind: text(dialog, "type")?,
                        message: text(dialog, "message").unwrap_or_default(),
                        default_value: text(dialog, "defaultValue").unwrap_or_default(),
                        sign_in: text(dialog, "authChallengeId"),
                    }))
                }),
            }),
            "clipboard" => Self::Copied(text(val, "text")?),
            "popup" => Self::OpenedTab(text(val, "tabId")?),
            "pointer" => Self::AgentPointer {
                at: [number(val, "x")?, number(val, "y")?],
                clicks: val.get("phase")?.as_str()? == "click",
            },
            "selectMenu" => {
                let options: Vec<(String, bool)> = val
                    .get("options")?
                    .as_array()?
                    .iter()
                    .map(|o| (text(o, "label").unwrap_or_default(), !flag(o, "disabled")))
                    .collect();
                let selected = val.get("selectedIndex").and_then(Value::as_u64);
                Self::Menu(PageMenu {
                    id: text(val, "id")?,
                    selected: selected.map(|at| at as usize).filter(|at| *at < options.len()),
                    options,
                    at: [
                        number(val, "x")?,
                        number(val, "y")?,
                        number(val, "width")?,
                        number(val, "height")?,
                    ],
                })
            }
            "selectMenuClosed" => Self::MenuGone(text(val, "id")?),
            "fileChooser" => Self::WantsFiles(FileRequest {
                id: text(val, "id")?,
                multiple: flag(val, "multiple"),
            }),
            "fileChooserClosed" => Self::WantsNoFiles(text(val, "id")?),
            "download" => Self::Download(PageDownload {
                file: PageFile::from_wire(val)?,
                bytes: val.get("sizeBytes").and_then(Value::as_u64).unwrap_or(0),
            }),
            "hostSetup" => Self::HostSetup(HostSetup::from_text(raw)?),
            "unavailable" => Self::Unavailable(text(val, "message")?),
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PageButton {
    Left,
    Middle,
    Right,
}

impl PageButton {
    /// Its bit among the buttons that are down.
    pub fn bit(self) -> u8 {
        match self {
            Self::Left => 1,
            Self::Right => 2,
            Self::Middle => 4,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Middle => "middle",
            Self::Right => "right",
        }
    }

    /// The one that counts while `buttons` are down.
    fn held(buttons: u8) -> &'static str {
        [Self::Left, Self::Right, Self::Middle]
            .into_iter()
            .find(|button| buttons & button.bit() != 0)
            .map_or("none", Self::name)
    }
}

/// The keys held with a click or another key, as the page counts them.
pub const PAGE_ALT: u8 = 1;
pub const PAGE_CTRL: u8 = 2;
pub const PAGE_META: u8 = 4;
pub const PAGE_SHIFT: u8 = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct PageKey {
    /// What it means, such as `a` or `Enter`.
    pub key: String,
    /// Where it is on the keyboard, such as `KeyA`.
    pub code: String,
    /// The number that old pages know it by.
    pub number: u8,
}

/// What is done to a page. Places are in the page's own pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum PageInput {
    TakeControl,
    ReleaseControl,
    Move { at: [f32; 2], buttons: u8, mods: u8 },
    Button { button: PageButton, down: bool, at: [f32; 2], buttons: u8, clicks: u32, mods: u8 },
    Wheel { at: [f32; 2], by: [f32; 2], mods: u8 },
    /// Text comes only with a key that goes down and types.
    Key { key: PageKey, down: bool, text: Option<String>, mods: u8 },
    Text(String),
    /// How large the page is on screen, and how many pixels that has.
    Room { size: [f32; 2], pixels: [u32; 2] },
    Go(String),
    Back,
    Forward,
    Reload { ignore_cache: bool },
    Stop,
    Choose { menu: String, index: usize },
    Answer {
        dialog_id: Option<String>,
        accept: bool,
        text: Option<String>,
        sign_in: Option<Box<PageSignIn>>,
    },
}

/// A name and password for a site. It is never kept, and says nothing about itself.
#[derive(Clone, PartialEq, Eq)]
pub struct PageSignIn {
    pub challenge: String,
    pub name: String,
    pub password: String,
}

impl std::fmt::Debug for PageSignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PageSignIn")
    }
}

impl PageInput {
    /// `None` for what is not said in one message.
    pub fn to_wire(&self) -> Option<Value> {
        Some(match self {
            Self::TakeControl => json!({ "type": "takeControl" }),
            Self::ReleaseControl => json!({ "type": "releaseControl" }),
            Self::Move { at: [x, y], buttons, mods } => json!({
                "type": "mouse",
                "action": "move",
                "x": x,
                "y": y,
                "button": PageButton::held(*buttons),
                "buttons": buttons,
                "clickCount": 0,
                "modifiers": mods,
            }),
            Self::Button { button, down, at: [x, y], buttons, clicks, mods } => json!({
                "type": "mouse",
                "action": if *down { "down" } else { "up" },
                "x": x,
                "y": y,
                "button": button.name(),
                "buttons": buttons,
                "clickCount": clicks,
                "modifiers": mods,
            }),
            Self::Wheel { at: [x, y], by: [dx, dy], mods } => json!({
                "type": "wheel",
                "x": x,
                "y": y,
                "deltaX": dx,
                "deltaY": dy,
                "modifiers": mods,
            }),
            Self::Key { key, down, text, mods } => {
                let mut said = json!({
                    "type": "key",
                    "action": if *down { "down" } else { "up" },
                    "key": key.key,
                    "code": key.code,
                    "keyCode": key.number,
                    "modifiers": mods,
                });
                if let Some(text) = text.as_ref().filter(|_| *down) {
                    said["text"] = json!(text);
                }
                said
            }
            Self::Text(text) => json!({ "type": "text", "text": text }),
            Self::Room { .. } => return None,
            Self::Go(url) => json!({ "type": "navigate", "url": url }),
            Self::Back => json!({ "type": "history", "delta": -1 }),
            Self::Forward => json!({ "type": "history", "delta": 1 }),
            Self::Reload { ignore_cache } => {
                json!({ "type": "reload", "ignoreCache": ignore_cache })
            }
            Self::Stop => json!({ "type": "stopLoading" }),
            Self::Choose { menu, index } => {
                json!({ "type": "selectMenu", "id": menu, "index": index })
            }
            Self::Answer { dialog_id, accept, text, sign_in } => {
                let mut said = json!({ "type": "dialog", "accept": accept });
                if let Some(dialog_id) = dialog_id {
                    said["dialogId"] = json!(dialog_id);
                }
                if let Some(text) = text {
                    said["promptText"] = json!(text);
                }
                if let Some(sign_in) = sign_in {
                    let PageSignIn { challenge, name, password } = &**sign_in;
                    said["authChallengeId"] = json!(challenge);
                    said["username"] = json!(name);
                    said["password"] = json!(password);
                }
                said
            }
        })
    }
}

fn is_web(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
}

/// Whether `url` is a site on the machine that opens it.
pub fn is_local_site(url: &str) -> bool {
    let Ok(url) = Url::parse(url.trim()) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(is_this_machine)
}

fn is_this_machine(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.');
    is_loopback_host(host)
        || matches!(host, "0.0.0.0" | "::")
        || host.to_ascii_lowercase().ends_with(".localhost")
}

/// The part of an address that names the site.
pub fn site_of(url: &str) -> String {
    let Ok(url) = Url::parse(url) else {
        return String::new();
    };
    match (url.host_str(), url.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_owned(),
        _ => String::new(),
    }
}

/// An address without what is the same in all of them.
pub fn short_address(url: &str) -> String {
    let short = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url);
    match short.strip_suffix('/') {
        Some(site) if !site.contains('/') => site.to_owned(),
        _ => short.to_owned(),
    }
}

fn search_for(words: &str) -> Option<String> {
    Url::parse_with_params(SEARCH, [("q", words)]).ok().map(String::from)
}

/// What typed text opens: the address it is, or a search for it. A site on this machine has no
/// certificate, so it opens over `http`. The error says why it opens nothing.
pub fn address_to_open(typed: &str) -> Result<String, &'static str> {
    const NOT_WEB: &str = "Only web addresses open here.";
    let typed = typed.trim();
    if typed.is_empty() {
        return Err("Type an address.");
    }
    let opened = match typed.split_once(':') {
        Some((scheme, rest)) if rest.starts_with("//") => {
            if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
                return Err(NOT_WEB);
            }
            Some(Url::parse(typed).map_err(|_| "That is not an address.")?)
        }
        Some((scheme, _)) if is_other_scheme(scheme) => return Err(NOT_WEB),
        _ => bare_address(typed),
    };
    let url = opened.map(String::from).or_else(|| search_for(typed)).ok_or("That is not an address.")?;
    if url.len() > MAX_ADDRESS {
        return Err("That address is too long.");
    }
    Ok(url)
}

fn is_other_scheme(scheme: &str) -> bool {
    matches!(
        scheme.to_ascii_lowercase().as_str(),
        "about" | "blob" | "chrome" | "data" | "file" | "ftp" | "javascript" | "mailto" | "sms"
            | "ssh" | "tel" | "view-source" | "ws" | "wss"
    )
}

/// The address that text without a scheme is, if it can be one.
fn bare_address(typed: &str) -> Option<Url> {
    if typed.contains(char::is_whitespace) {
        return None;
    }
    let site = typed.split(['/', '?', '#']).next().unwrap_or_default();
    // An email address.
    if site.contains('@') {
        return None;
    }
    let secure = Url::parse(&format!("https://{typed}")).ok()?;
    let host = secure.host()?;
    let this_machine = secure.host_str().is_some_and(is_this_machine);
    let has_port = site.rsplit_once(':').is_some_and(|(_, port)| port.parse::<u16>().is_ok());
    let names_a_site = match host {
        Host::Domain(name) => name.trim_end_matches('.').contains('.'),
        // `42` would be one as well.
        Host::Ipv4(_) => site.matches('.').count() == 3,
        Host::Ipv6(_) => true,
    };
    if this_machine {
        return Url::parse(&format!("http://{typed}")).ok();
    }
    (names_a_site || has_port).then_some(secure)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_text_is_an_address_or_a_search() {
        let opens = |typed: &str| address_to_open(typed).unwrap();
        for (typed, url) in [
            ("localhost:5173", "http://localhost:5173/"),
            ("localhost", "http://localhost/"),
            ("127.0.0.1:8080/a?b=1", "http://127.0.0.1:8080/a?b=1"),
            ("0.0.0.0:3000", "http://0.0.0.0:3000/"),
            ("[::1]:3000", "http://[::1]:3000/"),
            ("app.localhost:3000", "http://app.localhost:3000/"),
            ("example.com", "https://example.com/"),
            ("example.com/docs#top", "https://example.com/docs#top"),
            ("devbox:8080", "https://devbox:8080/"),
            ("http://example.com", "http://example.com/"),
            (" https://localhost:3000 ", "https://localhost:3000/"),
            ("192.168.1.4", "https://192.168.1.4/"),
        ] {
            assert_eq!(opens(typed), url, "{typed}");
        }
        for typed in ["rust slotmap", "slotmap", "std::vector", "42", "alice@example.com", "a b.com"] {
            assert!(opens(typed).starts_with("https://duckduckgo.com/?q="), "{typed}");
        }
        assert_eq!(opens("a & b"), "https://duckduckgo.com/?q=a+%26+b");
    }

    #[test]
    fn only_the_web_opens() {
        for typed in ["file:///etc/passwd", "javascript:alert(1)", "data:text/html,a", "ftp://a.com"] {
            assert_eq!(address_to_open(typed), Err("Only web addresses open here."), "{typed}");
        }
        assert!(address_to_open("  ").is_err());
        assert!(address_to_open("http://").is_err());
        assert!(address_to_open(&format!("example.com/{}", "a".repeat(MAX_ADDRESS))).is_err());
    }

    #[test]
    fn a_site_on_this_machine_is_told_from_others() {
        for url in ["http://localhost:3000", "https://127.0.0.1/", "http://[::1]:1/", "http://a.localhost"] {
            assert!(is_local_site(url), "{url}");
        }
        for url in ["http://localhost.example.com", "https://example.com", "ftp://localhost", "x"] {
            assert!(!is_local_site(url), "{url}");
        }
    }

    #[test]
    fn a_tab_is_called_by_its_title_or_its_site() {
        let tab = |title: &str, url: &str| BrowserTab {
            title: title.to_owned(),
            url: url.to_owned(),
            ..BrowserTab::default()
        };
        assert_eq!(tab("Docs", "https://example.com/a").label(), "Docs");
        assert_eq!(tab(" ", "http://localhost:5173/a").label(), "localhost:5173");
        assert_eq!(tab("", "").label(), "New tab");
        assert_eq!(short_address("http://localhost:5173/"), "localhost:5173");
        assert_eq!(short_address("https://example.com/a/"), "example.com/a/");
    }

    fn snapshot(status: Value) -> Value {
        json!({
            "threadId": "t", "tabId": "tab_1", "navStatus": status, "canGoBack": true,
            "canGoForward": false, "runtime": "server", "reveal": true,
            "revealRequest": { "id": "r1", "force": true }, "updatedAt": "now",
        })
    }

    #[test]
    fn tabs_come_from_the_wire() {
        let status = json!({ "_tag": "Success", "url": "http://localhost:3000/", "title": "App" });
        let list = json!({
            "sessions": [
                snapshot(status.clone()),
                { "threadId": "t", "tabId": "d", "navStatus": { "_tag": "Idle" }, "runtime": "desktop" },
                { "threadId": "t", "tabId": "old", "navStatus": { "_tag": "Idle" } },
            ],
            "serverEpoch": "e", "revision": 4,
        });
        let list = BrowserTabList::from_wire(&list).unwrap();
        assert_eq!((list.epoch.as_str(), list.revision), ("e", 4));
        assert_eq!(list.tabs.len(), 1, "a desktop's own tabs are not on the server");
        let tab = &list.tabs[0];
        assert_eq!((tab.load.clone(), tab.can_go_back), (PageLoad::Loaded, true));
        assert_eq!(tab.reveal_request, Some(("r1".to_owned(), true)));
        assert!(tab.revealed && !tab.in_background);

        let failed = json!({
            "_tag": "LoadFailed", "url": "http://localhost:1/", "title": "", "code": -102,
            "description": "ERR_CONNECTION_REFUSED",
        });
        let tab = BrowserTab::from_wire(&snapshot(failed)).unwrap();
        assert_eq!(tab.load, PageLoad::Failed { reason: "ERR_CONNECTION_REFUSED".to_owned() });
        assert!(load_failure("ERR_CONNECTION_REFUSED").contains("Is the server running?"));
        assert_eq!(load_failure("ERR_NEW"), "ERR_NEW");
    }

    #[test]
    fn changes_come_from_the_wire() {
        let event = |kind: &str, more: Value| {
            let mut event = json!({
                "type": kind, "threadId": "t", "tabId": "tab_1", "createdAt": "now",
                "serverEpoch": "e", "revision": 7,
            });
            event.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            BrowserNews::from_wire(&event)
        };
        let opened = event("opened", json!({ "snapshot": snapshot(json!({ "_tag": "Idle" })) }));
        assert!(matches!(opened.unwrap().change, BrowserTabChange::Now(tab) if tab.load == PageLoad::Blank));
        let failed = event(
            "failed",
            json!({
                "url": "http://a/x.zip", "title": "", "code": -3, "description": "ERR_ABORTED",
                "download": { "id": "d1", "fileName": "x.zip" },
            }),
        );
        let BrowserTabChange::Failed { load, can_go_back, .. } = failed.unwrap().change else {
            panic!("a failure");
        };
        let file = PageFile { id: "d1".to_owned(), name: "x.zip".to_owned() };
        assert_eq!((load, can_go_back), (PageLoad::File(file), None));
        assert_eq!(event("closed", json!({})).unwrap().change, BrowserTabChange::Closed);
        assert_eq!(event("new-kind", json!({})), None);
    }

    #[test]
    fn local_sites_come_from_the_wire() {
        let list = json!({ "scannedAt": "now", "servers": [
            { "host": "localhost", "port": 5173, "url": "http://localhost:5173", "processName": "node",
              "pid": 1, "terminal": { "threadId": "t", "terminalId": "term-1" } },
            { "host": "localhost", "port": 8000, "url": "http://localhost:8000", "processName": null,
              "pid": null, "terminal": null, "agent": { "threadId": "u" } },
            { "host": "localhost", "port": 1, "url": "file:///etc/passwd", "processName": null,
              "pid": null, "terminal": null },
        ] });
        let sites = LocalSite::list_from_wire(&list).unwrap();
        assert_eq!(sites.len(), 2);
        assert_eq!(sites[0].thread_id.as_deref(), Some("t"));
        assert_eq!((sites[1].thread_id.as_deref(), sites[1].process.as_deref()), (Some("u"), None));
    }

    #[test]
    fn a_page_says_what_happens_to_it() {
        let says = |val: Value| PageNews::from_text(&val.to_string());
        assert_eq!(
            says(json!({ "type": "viewport", "width": 800, "height": 600 })),
            Some(PageNews::Size([800.0, 600.0]))
        );
        assert_eq!(says(json!({ "type": "viewport", "width": 0, "height": 600 })), None);
        let dialog = json!({ "type": "prompt", "message": "Name?", "defaultValue": "a", "dialogId": "d" });
        let control = json!({
            "type": "control", "canOperate": true, "controller": "you", "generation": 1, "dialog": dialog,
        });
        let Some(PageNews::Control(control)) = says(control) else { panic!("who has control") };
        assert!(control.is_yours());
        assert_eq!(control.dialog.unwrap().default_value, "a");
        let menu = json!({
            "type": "selectMenu", "id": "m", "selectedIndex": -1, "x": 1, "y": 2, "width": 3, "height": 4,
            "options": [{ "label": "A", "disabled": false }, { "label": "B", "disabled": true }],
        });
        let Some(PageNews::Menu(menu)) = says(menu) else { panic!("a menu") };
        assert_eq!(menu.options, [("A".to_owned(), true), ("B".to_owned(), false)]);
        assert_eq!(menu.selected, None);
        assert_eq!(says(json!({ "type": "something-new" })), None);
        assert_eq!(PageNews::from_text("not json"), None);
    }

    #[test]
    fn what_is_done_to_a_page_goes_out_as_the_server_reads_it() {
        let sent = |input: PageInput| input.to_wire().unwrap();
        let drag = sent(PageInput::Move { at: [1.0, 2.0], buttons: 1, mods: PAGE_SHIFT });
        assert_eq!((&drag["button"], &drag["modifiers"]), (&json!("left"), &json!(8)));
        let key = |down| PageInput::Key {
            key: PageKey { key: "a".to_owned(), code: "KeyA".to_owned(), number: 65 },
            down,
            text: Some("a".to_owned()),
            mods: 0,
        };
        assert_eq!(sent(key(true))["text"], "a");
        assert_eq!(sent(key(false)).get("text"), None);
        assert_eq!(PageInput::Room { size: [1.0, 1.0], pixels: [1, 1] }.to_wire(), None);
        let sign_in = PageSignIn {
            challenge: "c".to_owned(),
            name: "alice".to_owned(),
            password: "hunter2".to_owned(),
        };
        let answer = PageInput::Answer {
            dialog_id: Some("dlg-1".to_owned()),
            accept: true,
            text: None,
            sign_in: Some(Box::new(sign_in)),
        };
        assert!(!format!("{answer:?}").contains("hunter2"), "a password is never logged");
        let answer_wire = sent(answer);
        assert_eq!(answer_wire["dialogId"], "dlg-1");
        assert_eq!(answer_wire["password"], "hunter2");
    }

    #[test]
    fn sanitize_file_name_strips_paths_and_controls() {
        assert_eq!(sanitize_file_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_file_name(r"C:\evil\payload.exe"), "payload.exe");
        assert_eq!(sanitize_file_name("...hidden.txt"), "hidden.txt");
        assert_eq!(sanitize_file_name("\u{0000}\n\r\t"), "download");
        assert_eq!(sanitize_file_name("report\u{001b}[31m.pdf"), "report[31m.pdf");
    }

    #[test]
    fn sanitize_file_name_strips_bidi_and_invisible_characters() {
        assert_eq!(sanitize_file_name("invoice\u{202E}gpj.exe"), "invoicegpj.exe");
        assert_eq!(sanitize_file_name("\u{2067}a\u{2069}\u{200F}.txt"), "a.txt");
        assert_eq!(sanitize_file_name("pay\u{200B}\u{00AD}\u{2060}load\u{FEFF}.sh"), "payload.sh");
        assert_eq!(sanitize_file_name("a\u{E0065}\u{E0078}\u{E0065}.pdf"), "a.pdf");
        // Nothing hidden may keep a leading dot, or a path, from being seen.
        assert_eq!(sanitize_file_name("\u{200B}.zshrc"), "zshrc");
        assert_eq!(sanitize_file_name("\u{202E}\u{200B}"), "download");
        assert_eq!(sanitize_file_name("Übersicht 日本.pdf"), "Übersicht 日本.pdf");
    }
}
