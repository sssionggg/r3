#![forbid(unsafe_code)]

//! Panels: interface an agent wrote, run in a sandbox. A panel's script gets a read-only copy of
//! what r3 shows and builds elements from it. It has no files and no other panels. What reaches
//! beyond the window (acting on threads and pull requests, and `fetch`) it can only ask r3 for,
//! which asks the user: see `app::panel_access`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rune::{Color, El, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{ButtonVariant, Kit, TextArea, TextInput};
use rune_psychoscript::{Completer, Data, Host as VmHost, HostCtx, HostNode, JsError, JsResult};
use rune_psychoscript::{LogLevel, NodeArgs, Press, Prop, Script, ScriptOptions, Sources, Val};
use serde_json::{Map, Value, json};

use super::{find, icons::icon_named, node_at};
use crate::app::AppState;
use crate::custom::color::{Paint, role};
use crate::custom::command::Command;
use crate::custom::fences::{
    CONTEXT_CLOSE, CONTEXT_OPEN, MASTER_CONTEXT_CLOSE, MASTER_CONTEXT_OPEN,
};
use crate::custom::net::{Answer, Asker, Request};
use crate::custom::permission::{Action, PrAction, SNOOZES, ThreadAction, fingerprint};
use crate::custom::spec::{Panel, Place, Slot, UiDoc, is_valid_id};
use crate::custom::store::{MAX_PANEL_DATA, Store};
use crate::protocol::is_unsafe_display_char;
use crate::ui::theme::{ICON_ALERT, small_button};

const TIME_LIMIT: Duration = Duration::from_millis(120);
const MEMORY_LIMIT: usize = 32 << 20;
/// How long after the user pressed something a panel may ask r3 to act. Long enough for an answer
/// from the network to come in between, too short to act when nobody expects it.
const PRESS_LASTS: Duration = Duration::from_secs(10);
/// How many requests of one panel can wait at once.
const MAX_WAITING: usize = 32;
/// How much a panel can ask r3 to do for one press.
const MAX_ACTIONS: usize = 100;
/// How many pages of the browser it can open for one press.
const MAX_OPENS: usize = 5;

/// What a script asked of r3, which happens once the script is done running.
pub enum Want {
    Do(Command),
    /// Show an address in the browser.
    Open(String),
    Act(Action, Completer),
    Fetch {
        request: Request,
        waiter: Waiter,
        /// Whether the user just pressed something, and so expects to be asked.
        expected: bool,
    },
}

/// A script waiting for an answer from the network.
pub struct Waiter {
    done: Completer,
    _count: Count,
}

/// One of the requests a panel has waiting, for as long as it does.
struct Count(Arc<AtomicUsize>);

impl Count {
    fn one_more(all: &Arc<AtomicUsize>) -> Count {
        all.fetch_add(1, Ordering::Relaxed);
        Count(Arc::clone(all))
    }
}

impl Drop for Count {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Asker for Waiter {
    fn waits(&self) -> bool {
        self.done.is_live()
    }

    fn answer(self: Box<Self>, answer: Result<Answer, String>) {
        let done = self.done;
        match answer {
            Ok(answer) => {
                let headers =
                    answer.headers.into_iter().map(|(k, v)| (k, Data::String(v))).collect();
                done.complete(Data::Map(BTreeMap::from([
                    ("status".to_owned(), Data::Integer(i64::from(answer.status))),
                    ("url".to_owned(), Data::String(answer.url)),
                    ("headers".to_owned(), Data::Map(headers)),
                    ("body".to_owned(), Data::String(answer.body)),
                ])));
            }
            Err(why) => done.reject(why),
        }
    }
}

/// What r3's side of a panel's script holds.
pub struct Host {
    /// What the panel can see, shared by all panels.
    data: Rc<RefCell<Value>>,
    kit: RefCell<Kit>,
    /// When the user last pressed or submitted something in it.
    pressed: Cell<Option<Instant>>,
    /// Whether what runs next is a press, when r3 knows better than [`was_pressed`].
    by_hand: Cell<Option<bool>>,
    /// How much it asked for since the last press, and how many pages it opened.
    asked: Cell<usize>,
    opened: Cell<usize>,
    /// Whether its `render` is running right now.
    drawing: Cell<bool>,
    wants: RefCell<Vec<Want>>,
    /// Its requests that have no answer yet.
    waiting: Arc<AtomicUsize>,
    waker: RefCell<Option<rune::Waker>>,
    kept: RefCell<Map<String, Value>>,
    kept_changed: Cell<bool>,
    inputs: RefCell<BTreeMap<String, Input>>,
    /// What last went wrong in a press or a timer.
    trouble: RefCell<Option<String>>,
}

#[derive(Clone)]
struct Input {
    value: String,
    placeholder: String,
    multiline: bool,
    on_change: Option<Press>,
    on_submit: Option<Press>,
}

pub struct Live {
    id: String,
    source: String,
    /// The [`fingerprint`] of `source`, which the user's answers are about.
    code: String,
    /// The drawing of the window it was last part of.
    drawn: Cell<u64>,
    script: Script,
    host: Rc<Host>,
    /// The last view that worked, shown while a later one doesn't.
    last: RefCell<Option<El>>,
    broken: RefCell<Option<String>>,
}

impl Drop for Live {
    fn drop(&mut self) {
        // Break any Rc/JS cycles held via Input `Press` handlers or host closures before dropping VM.
        self.host.inputs.borrow_mut().clear();
        self.host.wants.borrow_mut().clear();
        self.host.waker.borrow_mut().take();
        self.last.borrow_mut().take();
    }
}

pub struct Panels {
    live: BTreeMap<String, Rc<Live>>,
    data: Rc<RefCell<Value>>,
    /// What `data` was made of.
    version: u64,
    waker: Option<rune::Waker>,
    /// What each field's script last wanted in it.
    seen: HashMap<String, String>,
    /// How often the window was drawn.
    drawings: Cell<u64>,
}

impl Default for Panels {
    fn default() -> Panels {
        // Until r3 has something to show, the lists are there and empty.
        let nothing = json!({
            "app": {},
            "thread": null,
            "threads": [],
            "projects": [],
            "pullRequests": [],
            "limits": [],
            "hubEvents": [],
        });
        Panels {
            live: BTreeMap::new(),
            data: Rc::new(RefCell::new(nothing)),
            version: 0,
            waker: None,
            seen: HashMap::new(),
            drawings: Cell::new(0),
        }
    }
}

/// Whether the user did what `tx` came from: a press with the pointer or a key, or following a
/// link. Scripts also run when the pointer only passes over something, and when a list draws.
fn was_pressed(tx: &Tx) -> bool {
    tx.press_clicks() > 0 || tx.physical_key().is_some() || tx.link_rect().is_some()
}

/// A JSON value as the script sees it.
fn to_val(ctx: &mut HostCtx<'_>, v: &Value) -> Val {
    match v {
        Value::Null => Val::Null,
        Value::Bool(b) => Val::Bool(*b),
        Value::Number(n) => Val::Num(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => ctx.new_str(s),
        Value::Array(items) => {
            let vals: Vec<Val> = items.iter().map(|v| to_val(ctx, v)).collect();
            ctx.new_array_from(&vals)
        }
        Value::Object(map) => {
            let obj = ctx.new_object(map.len());
            for (name, value) in map {
                let val = to_val(ctx, value);
                ctx.obj_set_str(obj, name, val);
            }
            obj
        }
    }
}

fn from_data(d: &Data) -> Value {
    match d {
        Data::Bool(b) => Value::from(*b),
        Data::Integer(n) => Value::from(*n),
        Data::Number(n) if n.fract() == 0.0 && n.abs() < 9e15 => Value::from(*n as i64),
        Data::Number(n) => Value::from(*n),
        Data::String(s) => Value::from(s.as_str()),
        Data::List(items) => Value::Array(items.iter().map(from_data).collect()),
        Data::Map(map) => {
            Value::Object(map.iter().map(|(k, v)| (k.clone(), from_data(v))).collect())
        }
        _ => Value::Null,
    }
}

impl Host {
    fn just_pressed(&self) -> bool {
        self.pressed.get().is_some_and(|at| at.elapsed() < PRESS_LASTS)
    }

    /// Why the panel can't ask r3 for something now, if it can't.
    fn may_ask(&self) -> Result<(), String> {
        if self.drawing.get() || !self.just_pressed() {
            return Err("r3 can only be asked to do something after the user pressed or submitted \
                        something in the panel: from onPress or onSubmit, or right after them"
                .to_owned());
        }
        Ok(())
    }

    fn want(&self, want: Want) {
        self.wants.borrow_mut().push(want);
        // Nothing else has r3 look again when a timer or an answer led to this.
        if let Some(waker) = self.waker.borrow().as_ref() {
            waker();
        }
    }

    fn want_command(&self, ctx: &mut HostCtx<'_>, command: Result<Command, String>) -> Result<Val, Val> {
        match self.may_ask().and(command) {
            Ok(Command::Url(_)) if self.opened.get() >= MAX_OPENS => Err(ctx.error(&format!(
                "a panel can open at most {MAX_OPENS} addresses for one press"
            ))),
            Ok(command) => {
                self.want(match command {
                    Command::Url(url) => {
                        self.opened.set(self.opened.get() + 1);
                        Want::Open(url)
                    }
                    command => Want::Do(command),
                });
                Ok(Val::Undefined)
            }
            Err(why) => Err(ctx.error(&why)),
        }
    }
}

/// What a script passed to one of [`ACTIONS`].
struct Given {
    first: String,
    second: Option<String>,
    on: Option<bool>,
}

impl Given {
    fn thread(self, what: ThreadAction) -> Result<Action, String> {
        Ok(Action::Thread { id: self.first, what })
    }

    fn pull_request(self, what: PrAction) -> Result<Action, String> {
        Ok(Action::PullRequest { url: self.first, what })
    }
}

/// What a panel has to say to an agent. The user reads all of it before they let it through, so
/// it can't have in it what r3 doesn't show.
fn message(text: Option<&str>, usage: &str) -> Result<String, String> {
    // Every way to end a line is one that is drawn as such.
    let text = text.unwrap_or_default().replace("\r\n", "\n").replace('\r', "\n");
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("{usage} needs a text"));
    }
    if let Some(hidden) = text.chars().find(|&c| is_unsafe_display_char(c)) {
        return Err(format!(
            "a message can't have hidden or text-reordering characters in it, such as U+{:04X}",
            u32::from(hidden)
        ));
    }
    match [CONTEXT_OPEN, CONTEXT_CLOSE, MASTER_CONTEXT_OPEN, MASTER_CONTEXT_CLOSE]
        .iter()
        .find(|mark| text.contains(*mark))
    {
        Some(mark) => Err(format!("a message can't have {mark} in it")),
        None => Ok(text.to_owned()),
    }
}

type MakeAction = fn(Given) -> Result<Action, String>;

/// The things a script can ask r3 to do that change more than the window. Each gives a promise of
/// whether it was done.
const ACTIONS: [(&str, MakeAction); 11] = [
    ("sendMessage", |g| {
        let text = message(g.second.as_deref(), "sendMessage(threadId, text)")?;
        g.thread(ThreadAction::Send(text))
    }),
    ("startThread", |g| {
        let text = message(Some(&g.first), "startThread(text, projectId)")?;
        Ok(Action::Start { text, project: g.second })
    }),
    ("stopThread", |g| g.thread(ThreadAction::Stop)),
    ("settleThread", |g| {
        let on = g.on.unwrap_or(true);
        g.thread(ThreadAction::Settle(on))
    }),
    ("pinThread", |g| {
        let on = g.on.unwrap_or(true);
        g.thread(ThreadAction::Pin(on))
    }),
    ("snoozeThread", |g| {
        let until = g.second.clone().unwrap_or_else(|| "tomorrow".to_owned());
        if !SNOOZES.contains(&until.as_str()) {
            return Err(format!("snoozeThread: \"{until}\" is not one of {}", SNOOZES.join(", ")));
        }
        g.thread(ThreadAction::Snooze(Some(until)))
    }),
    ("wakeThread", |g| g.thread(ThreadAction::Snooze(None))),
    ("archiveThread", |g| g.thread(ThreadAction::Archive)),
    ("deleteThread", |g| g.thread(ThreadAction::Delete)),
    ("mergePullRequest", |g| g.pull_request(PrAction::Merge)),
    ("approvePullRequest", |g| g.pull_request(PrAction::Approve)),
];

/// What scripts call them.
#[cfg(test)]
pub fn action_names() -> impl Iterator<Item = &'static str> {
    ACTIONS.iter().map(|(name, _)| *name)
}

/// `fetch` as scripts know it, over the plain request r3 makes.
const FETCH: &str = r#"return (go, check) => function fetch(url, options) {
  check();
  const { method, headers, body } = options || {};
  if (body !== undefined && body !== null && typeof body !== "string") {
    throw new TypeError("fetch: body has to be a string, such as JSON.stringify(value)");
  }
  const sent = {};
  for (const name of Object.keys(headers || {})) sent[name] = String(headers[name]);
  return go(String(url), method === undefined ? "GET" : String(method), sent, body).then((r) => ({
    ok: r.status >= 200 && r.status < 300,
    status: r.status,
    url: r.url,
    headers: {
      get(name) { const v = r.headers[String(name).toLowerCase()]; return v === undefined ? null : v; },
      has(name) { return r.headers[String(name).toLowerCase()] !== undefined; },
    },
    text() { return Promise.resolve(r.body); },
    json() { return new Promise((resolve) => resolve(JSON.parse(r.body))); },
  }));
};"#;

fn bind_fetch(vm: &mut VmHost<'_>, host: &Rc<Host>, module: Val) -> JsResult<()> {
    let ctx = vm.ctx();
    let own = Rc::clone(host);
    let go = ctx.async_fn("fetch", move |ctx, args, done| {
        let mut headers = Vec::new();
        ctx.obj_for_each(args.get(2), |name, value| headers.push((name.to_owned(), value)));
        let headers = headers
            .into_iter()
            .map(|(name, value)| (name, ctx.as_str(value).unwrap_or_default()))
            .collect();
        let url = ctx.as_str(args.get(0)).unwrap_or_default();
        let method = ctx.as_str(args.get(1)).unwrap_or_default();
        let request = Request::new(&url, &method, headers, ctx.as_str(args.get(3)))
            .map_err(|why| ctx.error(&format!("fetch: {why}")))?;
        if own.waiting.load(Ordering::Relaxed) >= MAX_WAITING {
            return Err(ctx.error(&format!(
                "fetch: {MAX_WAITING} requests of this panel are still without an answer"
            )));
        }
        let waiter = Waiter { done, _count: Count::one_more(&own.waiting) };
        own.want(Want::Fetch { request, waiter, expected: own.just_pressed() });
        Ok(())
    });
    let own = Rc::clone(host);
    let check = ctx.new_local_fn("check", move |ctx, _| {
        if own.drawing.get() {
            return Err(ctx.error(
                "fetch can't be called while render() runs, which is often. Call it at the top of \
                 the file, from setInterval, or from onPress, and keep the answer in a variable",
            ));
        }
        Ok(Val::Undefined)
    });
    let made = ctx
        .eval_module(FETCH, "fetch.js")
        .and_then(|make| ctx.call_fn_val(make, Val::UNDEFINED, &[go, check]));
    let fetch = match made {
        Ok(fetch) => fetch,
        Err(why) => return Err(JsError::runtime(ctx.format_val(why))),
    };
    ctx.obj_set_str(module, "fetch", fetch);
    vm.global("fetch", fetch);
    Ok(())
}

/// Builds `require("@r3/host")`.
fn bind(vm: &mut VmHost<'_>, host: &Rc<Host>) -> JsResult<()> {
    let ctx = vm.ctx();
    let module = ctx.new_object(40);

    for name in ["app", "thread", "threads", "projects", "pullRequests", "limits", "hubEvents"] {
        let host = Rc::clone(host);
        let f = ctx.new_local_fn(name, move |ctx, _| {
            let data = host.data.borrow();
            Ok(to_val(ctx, data.get(name).unwrap_or(&Value::Null)))
        });
        ctx.obj_set_str(module, name, f);
    }

    let own = Rc::clone(host);
    let f = ctx.new_local_fn("events", move |ctx, args| {
        let data = own.data.borrow();
        let Some(items) = data.get("hubEvents").and_then(Value::as_array) else {
            return Ok(ctx.new_array_from(&[]));
        };
        let source = ctx.as_str(args.get(0));
        let filter = source.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let vals: Vec<Val> = match filter {
            None => items.iter().map(|v| to_val(ctx, v)).collect(),
            Some(want) => items
                .iter()
                .filter(|v| {
                    v.get("source")
                        .and_then(Value::as_str)
                        .is_some_and(|src| src.eq_ignore_ascii_case(want))
                })
                .map(|v| to_val(ctx, v))
                .collect(),
        };
        Ok(ctx.new_array_from(&vals))
    });
    ctx.obj_set_str(module, "events", f);

    let f = ctx.new_local_fn("now", |_, _| {
        Ok(Val::Num(jiff::Timestamp::now().as_millisecond() as f64))
    });
    ctx.obj_set_str(module, "now", f);
    let f = ctx.new_local_fn("time", |ctx, args| {
        let format = ctx.as_str(args.get(0)).unwrap_or_else(|| "%H:%M".to_owned());
        let when = match args.get(1).as_f64() {
            Some(ms) => jiff::Timestamp::from_millisecond(ms as i64)
                .map(|t| t.to_zoned(jiff::tz::TimeZone::system())),
            None => Ok(jiff::Zoned::now()),
        };
        let shown = when.and_then(|t| jiff::fmt::strtime::format(&format, &t));
        match shown {
            Ok(shown) => Ok(ctx.new_str(&shown)),
            Err(e) => Err(ctx.error(&format!("time(\"{format}\"): {e}"))),
        }
    });
    ctx.obj_set_str(module, "time", f);

    // `run` takes any command; the rest are one command each, with its argument on its own.
    let own = Rc::clone(host);
    let f = ctx.new_local_fn("run", move |ctx, args| {
        let command = ctx.as_str(args.get(0)).unwrap_or_default();
        own.want_command(ctx, Command::parse(&command))
    });
    ctx.obj_set_str(module, "run", f);
    type Make = fn(String) -> Result<Command, String>;
    let actions: [(&str, Make); 5] = [
        ("openThread", |id| Ok(Command::Thread(id))),
        ("openPage", |id| Ok(Command::Page(id))),
        ("openUrl", |url| crate::custom::command::web_url(&url).map(Command::Url)),
        ("insert", |text| Ok(Command::Insert(text))),
        ("copy", |text| Ok(Command::Copy(text))),
    ];
    for (name, make) in actions {
        let host = Rc::clone(host);
        let f = ctx.new_local_fn(name, move |ctx, args| {
            let argument = ctx.as_str(args.get(0)).unwrap_or_default();
            host.want_command(ctx, make(argument))
        });
        ctx.obj_set_str(module, name, f);
    }
    for (name, make) in ACTIONS {
        let host = Rc::clone(host);
        let f = ctx.async_fn(name, move |ctx, args, done| {
            let given = Given {
                first: ctx.as_str(args.get(0)).unwrap_or_default(),
                second: ctx.as_str(args.get(1)),
                on: args.get(1).as_bool(),
            };
            match host.may_ask().and_then(|()| make(given)) {
                Ok(_) if host.asked.get() >= MAX_ACTIONS => Err(ctx.error(&format!(
                    "a panel can ask for at most {MAX_ACTIONS} things for one press"
                ))),
                Ok(action) => {
                    host.asked.set(host.asked.get() + 1);
                    host.want(Want::Act(action, done));
                    Ok(())
                }
                Err(why) => Err(ctx.error(&why)),
            }
        });
        ctx.obj_set_str(module, name, f);
    }

    let own = Rc::clone(host);
    let f = ctx.new_local_fn("load", move |ctx, args| {
        let key = ctx.as_str(args.get(0)).unwrap_or_default();
        match own.kept.borrow().get(&key) {
            Some(value) => Ok(to_val(ctx, value)),
            None => Ok(args.get(1)),
        }
    });
    ctx.obj_set_str(module, "load", f);
    let own = Rc::clone(host);
    let f = ctx.new_local_fn("save", move |ctx, args| {
        let key = ctx.as_str(args.get(0)).unwrap_or_default();
        let value = from_data(&Data::from_val(ctx, args.get(1)));
        let mut next = own.kept.borrow().clone();
        if value.is_null() {
            next.remove(&key);
        } else {
            next.insert(key, value);
        }
        if serde_json::to_string(&next).map_or(0, |s| s.len()) > MAX_PANEL_DATA {
            return Err(ctx.error("a panel can keep at most 64 KB"));
        }
        if *own.kept.borrow() != next {
            *own.kept.borrow_mut() = next;
            own.kept_changed.set(true);
        }
        Ok(Val::Undefined)
    });
    ctx.obj_set_str(module, "save", f);

    bind_fetch(vm, host, module)?;
    vm.register_module("@r3/host", module);
    Ok(())
}

fn color_of(args: &NodeArgs, name: &str, k: &Kit, or: Color) -> Color {
    match args.string(name) {
        Some(c) => Paint::try_from(c.to_owned()).map_or(or, |p| p.resolve(k)),
        None => or,
    }
}

/// The nodes r3 adds to `ui`, drawn as r3 draws its own.
fn nodes(host: &Rc<Host>) -> Vec<HostNode> {
    let known = |names: &'static [&'static str]| move |name: &str| names.contains(&name);

    let own = Rc::clone(host);
    let icon_node = HostNode::new("icon", move |args| {
        let k = own.kit.borrow();
        let name = args.content().or(args.string("name")).unwrap_or_default().to_owned();
        let found = icon_named(&name).ok_or_else(|| {
            format!("no icon is called \"{name}\" (there are {})", crate::custom::ICON_NAMES.join(", "))
        })?;
        let size = args.number("size").unwrap_or(14.0).clamp(6.0, 96.0) as f32;
        Ok(icon(found, size).color(color_of(args, "color", &k, k.c.icon_muted)).shrink_by(0.0))
    })
    .props(known(&["name", "size", "color", "key"]));

    let own = Rc::clone(host);
    let button = HostNode::new("button", move |args| {
        let k = own.kit.borrow();
        let label = args.content().or(args.string("label")).unwrap_or_default().to_owned();
        let variant = match args.string("variant").unwrap_or("neutral") {
            "primary" => ButtonVariant::Contrast,
            "ghost" => ButtonVariant::Ghost,
            "outline" => ButtonVariant::Outline,
            "neutral" => ButtonVariant::Neutral,
            other => {
                return Err(format!(
                    "ui.button: no variant is called \"{other}\" (there are primary, neutral, \
                     outline, ghost)"
                ));
            }
        };
        let disabled = args.flag("disabled");
        let mut b = small_button("", label, variant).disabled(disabled);
        if let Some(name) = args.string("icon") {
            b = b.icon(icon_named(name).ok_or_else(|| format!("no icon is called \"{name}\""))?);
        }
        // Without a press of its own, the kit builds a button that can't be reached.
        let pressed = args.press_later("onPress").filter(|_| !disabled);
        let host = Rc::clone(&own);
        let b = b.on_press(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(press) = &pressed {
                // However it was pressed, also through assistive technology.
                host.by_hand.set(Some(true));
                press.run(s, tx, Vec::new());
            }
        });
        Ok(b.build(&k))
    })
    .props(known(&["label", "variant", "icon", "disabled", "onPress", "key"]));

    let own = Rc::clone(host);
    let sparkline = HostNode::new("sparkline", move |args| {
        let k = own.kit.borrow();
        let Some(Data::List(values)) = args.data("values") else {
            return Err("ui.sparkline needs values, a list of numbers".to_owned());
        };
        let values: Vec<f32> =
            values.iter().filter_map(Data::as_f64).map(|v| v as f32).take(2000).collect();
        let w = args.number("w").unwrap_or(80.0).clamp(4.0, 2000.0) as f32;
        let h = args.number("h").unwrap_or(18.0).clamp(4.0, 1000.0) as f32;
        let color = color_of(args, "color", &k, k.c.bg_accent);
        let least = args.number("min").map(|n| n as f32);
        let most = args.number("max").map(|n| n as f32);
        Ok(line_chart(&values, [w, h], least, most, color))
    })
    .props(known(&["values", "w", "h", "color", "min", "max", "key"]));

    let own = Rc::clone(host);
    let input = HostNode::new("input", move |args| {
        let Some(key) = args.string("key").map(str::to_owned) else {
            return Err("ui.input needs a key".to_owned());
        };
        own.inputs.borrow_mut().insert(
            key.clone(),
            Input {
                value: args.string("value").unwrap_or_default().to_owned(),
                placeholder: args.string("placeholder").unwrap_or_default().to_owned(),
                multiline: args.flag("multiline"),
                on_change: args.press_later("onChange"),
                on_submit: args.press_later("onSubmit"),
            },
        );
        // The script's key goes on the outside; the field is found again by the one inside.
        let slot = col().key(input_key(&key)).w_full().h_full().min_w(0.0);
        let mut field = col().min_w(0.0).child(slot);
        field = match args.get("w") {
            Some(Prop::Number(w)) => field.w(*w as f32),
            _ => field.w_full(),
        };
        if let Some(h) = args.number("h") {
            field = field.h(h as f32);
        }
        if let Some(grow) = args.number("grow") {
            field = field.grow(grow as f32);
        }
        Ok(field)
    })
    .props(known(&[
        "key", "value", "placeholder", "multiline", "onChange", "onSubmit", "w", "h", "grow",
    ]));

    vec![icon_node, button, sparkline, input]
}

fn input_key(key: &str) -> String {
    format!("panel-input/{key}")
}

fn line_chart(
    values: &[f32],
    [w, h]: [f32; 2],
    least: Option<f32>,
    most: Option<f32>,
    color: Color,
) -> El {
    let frame = el().w(w).h(h).shrink_by(0.0);
    let real = || values.iter().copied().filter(|v| v.is_finite());
    let (Some(low), Some(high)) =
        (least.or_else(|| real().reduce(f32::min)), most.or_else(|| real().reduce(f32::max)))
    else {
        return frame;
    };
    let span = if high - low > 1e-6 { high - low } else { 1.0 };
    let step = (w - 2.0) / (values.len().max(2) - 1) as f32;
    let points: Vec<[f32; 2]> = values
        .iter()
        .enumerate()
        .filter(|(_, v)| v.is_finite())
        .map(|(i, v)| {
            let up = ((v - low) / span).clamp(0.0, 1.0);
            [1.0 + step * i as f32, h - 1.5 - up * (h - 3.0)]
        })
        .collect();
    frame.shape(rune::Shape::new().stroke(points, 1.5, color))
}

impl Live {
    /// What the panel keeps under `name`.
    #[cfg(test)]
    pub fn keeps(&self, name: &str) -> Option<Value> {
        self.host.kept.borrow().get(name).cloned()
    }

    fn start(
        id: &str,
        source: &str,
        data: &Rc<RefCell<Value>>,
        kept: Map<String, Value>,
        k: &Kit,
        waker: Option<&rune::Waker>,
    ) -> Live {
        let host = Rc::new(Host {
            data: Rc::clone(data),
            kit: RefCell::new(k.clone()),
            pressed: Cell::new(None),
            by_hand: Cell::new(None),
            asked: Cell::new(0),
            opened: Cell::new(0),
            drawing: Cell::new(false),
            wants: RefCell::default(),
            waiting: Arc::default(),
            waker: RefCell::new(waker.cloned()),
            kept: RefCell::new(kept),
            kept_changed: Cell::new(false),
            inputs: RefCell::default(),
            trouble: RefCell::default(),
        });
        let mut options = ScriptOptions::new()
            .time_limit(TIME_LIMIT)
            .memory_limit(MEMORY_LIMIT)
            .strict_props(true)
            .text(k.ty.ui, [400.0, 500.0, 600.0, 700.0]);
        let own = Rc::clone(&host);
        options = options.palette(Rc::new(move |name, _| paint(&own.kit.borrow(), name)));
        let own = Rc::clone(&host);
        options = options.setup(move |vm| bind(vm, &own));
        let own = Rc::clone(&host);
        options = options.on_log(move |level, line| {
            if level == LogLevel::Error {
                *own.trouble.borrow_mut() = Some(brief(line));
            }
        });
        let own = Rc::clone(&host);
        let name = id.to_owned();
        options = options.around(move |state, mut tx, run| {
            let known = own.by_hand.take();
            if known.unwrap_or_else(|| tx.as_deref().is_some_and(was_pressed)) {
                own.pressed.set(Some(Instant::now()));
                own.asked.set(0);
                own.opened.set(0);
            }
            own.trouble.borrow_mut().take();
            run(tx.as_deref_mut());
            let wants = own.wants.take();
            if let Some(s) = state.downcast_mut::<AppState>() {
                s.take_panel_wants(&name, wants, tx);
            }
        });
        for node in nodes(&host) {
            options = options.node(node);
        }
        let script = Script::with_options(id, Sources::new().with("init.js", source), options);
        if let Some(waker) = waker {
            script.set_waker(waker.clone());
        }
        Live {
            id: id.to_owned(),
            source: source.to_owned(),
            code: fingerprint(source),
            drawn: Cell::new(0),
            script,
            host,
            last: RefCell::default(),
            broken: RefCell::default(),
        }
    }

    /// Runs the panel's `render`.
    fn render(&self, dark: bool) -> Result<El, String> {
        if let Some(e) = self.script.error() {
            return Err(brief(&e.message));
        }
        let module = self.script.module().ok_or("the panel exports nothing")?;
        let render = self
            .script
            .with_ctx(|ctx| module.get_fn(ctx, "render"))
            .flatten()
            .ok_or("the panel must end with module.exports = { render() { … } }")?;
        self.host.inputs.borrow_mut().clear();
        self.host.drawing.set(true);
        let built = self.script.try_render_fn::<AppState>(dark, &render, &[]);
        self.host.drawing.set(false);
        match built {
            Ok(built) => Ok(built.unwrap_or_else(el)),
            Err(e) => Err(brief(&e.message)),
        }
    }

    /// Tells the code it runs from any other.
    pub fn code(&self) -> &str {
        &self.code
    }

    fn view(&self, s: &AppState, k: &Kit, rev: u64, data: u64) -> El {
        self.drawn.set(s.custom.panels.drawings.get());
        *self.host.kit.borrow_mut() = k.clone();
        let version = (self.script.version(), rev, data, k.dark);
        let mut built = rune::memo(format!("panel-view/{}", self.id), version, || {
            match self.render(k.dark) {
                Ok(built) => {
                    self.broken.take();
                    // It gives way when there is a sign to show with it.
                    let built = col().w_full().h_full().min_w(0.0).min_h(0.0).shrink().child(built);
                    *self.last.borrow_mut() = Some(built.clone());
                    built
                }
                Err(why) => {
                    *self.broken.borrow_mut() = Some(why);
                    self.last.borrow().clone().unwrap_or_else(el)
                }
            }
        });
        self.fill_inputs(s, &mut built, k);
        built
    }

    /// Puts real fields where the script asked for them. What is typed lives in r3, so a field
    /// keeps its caret when the script draws again.
    fn fill_inputs(&self, s: &AppState, built: &mut El, k: &Kit) {
        for (key, input) in self.host.inputs.borrow().iter() {
            let node_key = input_key(key);
            let Some(field) = find(built, &node_key, true).and_then(|path| node_at(built, &path))
            else {
                continue;
            };
            let id = format!("{}/{key}", self.id);
            let fresh;
            let edit = match s.custom.inputs.get(&id) {
                Some(edit) => edit,
                None => {
                    fresh = TextEdit::new(input.value.as_str());
                    &fresh
                }
            };
            let built_field = field_for(&self.host, input, edit, id, k);
            field.children = vec![built_field];
        }
    }

    /// Why the panel doesn't work, if it doesn't.
    pub fn trouble(&self) -> Option<String> {
        self.broken.borrow().clone().or_else(|| self.host.trouble.borrow().clone())
    }
}

/// The field for `input`, typing into the edit called `id`.
fn field_for(host: &Rc<Host>, input: &Input, edit: &TextEdit, id: String, k: &Kit) -> El {
    let start = input.value.clone();
    let own = id.clone();
    let typed = move |s: &mut AppState| {
        s.custom
            .inputs
            .get(&own)
            .map_or_else(String::new, |edit| edit.text.to_string())
    };
    let changed = input.on_change.clone();
    let submitted = input.on_submit.clone();
    let typed_too = typed.clone();
    let host = Rc::clone(host);
    let tell = move |press: &Option<Press>, by_hand, s: &mut AppState, tx: &mut Tx, value: String| {
        if let Some(press) = press {
            host.by_hand.set(Some(by_hand));
            press.run(s, tx, vec![("value", Data::from(value.as_str()))]);
        }
    };
    let tell_too = tell.clone();
    let on_change = move |s: &mut AppState, tx: &mut Tx| {
        // Typing isn't asking for anything yet.
        let value = typed(s);
        tell(&changed, false, s, tx, value);
    };
    let on_submit = move |s: &mut AppState, tx: &mut Tx| {
        let value = typed_too(s);
        tell_too(&submitted, true, s, tx, value);
    };
    let edits = held(move |s| {
        s.custom.inputs.entry(id.clone()).or_insert_with(|| TextEdit::new(start.as_str()))
    });
    if input.multiline {
        TextArea::new(edit)
            .width(None)
            .placeholder(input.placeholder.clone())
            .return_inserts_newline(true)
            .on_edit(edits)
            .on_change(on_change)
            .on_submit(on_submit)
            .build(k)
            .w_full()
            .h_full()
    } else {
        TextInput::new(edit)
            .width(None)
            .placeholder(input.placeholder.clone())
            .on_edit(edits)
            .on_change(on_change)
            .on_submit(on_submit)
            .build(k)
            .w_full()
    }
}

/// Has the compiler see that the text lives as long as the state it is in.
fn held<F: for<'a> Fn(&'a mut AppState) -> &'a mut TextEdit>(f: F) -> F {
    f
}

/// The names a script can use for colors: r3's roles, and the ones the sandbox itself looks for.
fn paint(k: &Kit, name: &str) -> Option<Color> {
    let own = match name {
        "bg" => "canvas",
        "card-border" | "separator" => "borderWeak",
        "text-secondary" => "textMuted",
        "press" => "pressed",
        "selected" => "raised",
        "control-off" | "control-track" => "raised",
        "indicator" => "accent",
        name => name,
    };
    role(k, own).or_else(|| Paint::try_from(own.to_owned()).ok().map(|p| p.resolve(k)))
}

/// The opening lines of an error — headline, location, and any code frame showing the offending
/// line and caret — bounded so cards and prompts stay readable.
fn brief(message: &str) -> String {
    let lines: Vec<&str> = message
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .take(6)
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (idx, line) in lines.into_iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        // Trim leading spaces on the headline only so code-frame carets stay aligned.
        let piece = if idx == 0 { line.trim_start() } else { line };
        out.push_str(piece);
    }
    out.chars().take(600).collect()
}

impl Panels {
    /// Runs the panels of `doc`, keeping the ones whose source is the same.
    pub fn follow(&mut self, doc: &UiDoc, store: Option<&Store>) {
        let k = crate::ui::theme::t3_kit(true);
        let mut next = BTreeMap::new();
        for id in doc.spec.panels.keys() {
            // What it keeps is in a file named after it. Documents are checked for this when they
            // are read; here it is what stands between a name and a path.
            if !is_valid_id(id) {
                continue;
            }
            let Some(source) = doc.sources.get(id) else { continue };
            let live = match self.live.remove(id) {
                Some(live) if live.source == *source => live,
                old => {
                    let kept = old.map_or_else(
                        || store.map(|s| s.read_panel_data(id)).unwrap_or_default(),
                        |old| old.host.kept.borrow().clone(),
                    );
                    let waker = self.waker.as_ref();
                    Rc::new(Live::start(id, source, &self.data, kept, &k, waker))
                }
            };
            next.insert(id.clone(), live);
        }
        self.live = next;
    }

    /// Tries every panel of `doc` that isn't already running, and says which don't work.
    pub fn check(&self, doc: &UiDoc) -> Result<(), Vec<String>> {
        let k = crate::ui::theme::t3_kit(true);
        let mut errors = Vec::new();
        for (id, source) in &doc.sources {
            if !is_valid_id(id) {
                errors.push(format!("panel \"{id}\": a panel's name is letters, digits, - and _"));
                continue;
            }
            if self.live.get(id).is_some_and(|live| live.source == *source) {
                continue;
            }
            let kept = self
                .live
                .get(id)
                .map(|live| live.host.kept.borrow().clone())
                .unwrap_or_default();
            let live = Live::start(id, source, &self.data, kept, &k, None);
            if let Err(why) = live.render(true) {
                errors.push(format!("panel \"{id}\" doesn't run: {why}"));
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    pub fn set_waker(&mut self, waker: rune::Waker) {
        for live in self.live.values() {
            live.script.set_waker(waker.clone());
            *live.host.waker.borrow_mut() = Some(waker.clone());
        }
        self.waker = Some(waker);
    }

    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }

    /// Has the panel `id` run from its beginning, with what it keeps.
    pub fn restart(&mut self, id: &str) {
        if let Some(old) = self.live.remove(id) {
            let k = old.host.kit.borrow().clone();
            let kept = old.host.kept.borrow().clone();
            let live = Live::start(id, &old.source, &self.data, kept, &k, self.waker.as_ref());
            self.live.insert(id.to_owned(), Rc::new(live));
        }
    }

    /// Takes note that the user answered the panel `id`. After a yes it has time to ask for what
    /// comes next; after a no, it can't ask again until it is pressed.
    pub fn note_answer(&self, id: &str, yes: bool) {
        if let Some(live) = self.live.get(id) {
            live.host.pressed.set(yes.then(Instant::now));
            live.host.trouble.borrow_mut().take();
        }
    }

    pub fn get(&self, id: &str) -> Option<&Rc<Live>> {
        self.live.get(id)
    }

    pub fn is_stale(&self, version: u64) -> bool {
        self.version != version
    }

    /// Gives the panels what r3 shows now.
    pub fn set_data(&mut self, version: u64, data: Value) {
        self.version = version;
        *self.data.borrow_mut() = data;
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Rc<Live>)> {
        self.live.iter()
    }

    /// Runs the timers of the scripts and saves what they keep. What they asked for goes in
    /// `wants`, by panel.
    pub fn poll(
        &self,
        now: f64,
        tx: &mut Tx,
        store: Option<&Store>,
        wants: &mut Vec<(String, Vec<Want>)>,
    ) -> bool {
        let mut dirty = false;
        for live in self.live.values() {
            dirty |= live.script.poll(now, tx);
            let asked = live.host.wants.take();
            if !asked.is_empty() {
                wants.push((live.id.clone(), asked));
            }
            if live.host.kept_changed.replace(false)
                && let Some(store) = store
            {
                store.write_panel_data(&live.id, &live.host.kept.borrow());
            }
        }
        dirty
    }

    /// Notes that the window is about to be drawn.
    pub fn begin_drawing(&self) {
        self.drawings.set(self.drawings.get() + 1);
    }

    fn field_panel<'a>(&self, id: &'a str) -> Option<(&Rc<Live>, &'a str)> {
        let (panel, key) = id.split_once('/')?;
        Some((self.live.get(panel)?, key))
    }

    /// Whether the field called `id` was in the window when it was last drawn.
    pub fn shows_field(&self, id: &str) -> bool {
        self.field_panel(id).is_some_and(|(live, key)| {
            live.drawn.get() == self.drawings.get() && live.host.inputs.borrow().contains_key(key)
        })
    }

    /// Whether the script of the field called `id` still has it, on screen or not.
    fn has_field(&self, id: &str) -> bool {
        self.field_panel(id).is_some_and(|(live, key)| {
            live.broken.borrow().is_some() || live.host.inputs.borrow().contains_key(key)
        })
    }

    /// Empties or fills the fields whose script gave them a new value, and lets go of the ones that
    /// are gone.
    pub fn sync_inputs(&mut self, edits: &mut HashMap<String, TextEdit>) -> bool {
        let mut dirty = false;
        edits.retain(|id, _| self.has_field(id));
        let mut seen = std::mem::take(&mut self.seen);
        seen.retain(|id, _| self.has_field(id));
        self.seen = seen;
        for (id, edit) in edits.iter_mut() {
            // Nothing else takes the keyboard from a field that went off screen.
            if edit.focused && !self.shows_field(id) {
                edit.focused = false;
                dirty = true;
            }
        }
        let mut id_buf = String::new();
        for live in self.live.values() {
            for (key, input) in live.host.inputs.borrow().iter() {
                id_buf.clear();
                id_buf.push_str(&live.id);
                id_buf.push('/');
                id_buf.push_str(key);
                if self.seen.get(&id_buf).map(String::as_str) == Some(input.value.as_str()) {
                    continue;
                }
                let was = self.seen.insert(id_buf.clone(), input.value.clone());
                if was.is_some()
                    && let Some(edit) = edits.get_mut(&id_buf)
                    && *edit.text != *input.value
                {
                    let focused = edit.focused;
                    *edit = TextEdit::new(input.value.as_str());
                    edit.focused = focused;
                    dirty = true;
                }
            }
        }
        dirty
    }
}

/// A panel in the room its place gives it.
pub fn frame(s: &AppState, id: &str, panel: &Panel, k: &Kit) -> El {
    let key = format!("panel/{id}");
    let Some(live) = s.custom.panels.get(id) else { return el().key(key) };
    let view = live.view(s, k, s.custom.look.rev, s.custom.panels.version);
    let sign = match (s.panel_waits_for(id), live.trouble()) {
        (Some(site), _) => Some(super::access::allow_mark(id, site, k)),
        (None, trouble) => trouble.map(|why| trouble_mark(id, &why, k)),
    };
    let one_line = matches!(panel.place, Place::Slot(Slot::StatusBar | Slot::Toolbar));
    let content = match sign {
        None => vec![view],
        Some(sign) if one_line => {
            vec![row().min_w(0.0).gap(8.0).center_y().child(view).child(sign.shrink_by(0.0))]
        }
        Some(sign) => vec![view, sign.shrink_by(0.0)],
    };
    let mut framed = col()
        .key(key)
        .label(panel.title(id).to_owned())
        .min_w(0.0)
        .min_h(0.0)
        .clip_soft(0.0)
        .children(content);
    if let Some(w) = panel.width {
        framed = framed.w(w).shrink_by(0.0);
    }
    if let Some(h) = panel.height {
        framed = framed.h(h).shrink_by(0.0);
    }
    framed
}

/// A compact tinted status button shown on a panel (e.g. a problem or a site-access prompt).
pub(super) fn status_pill(
    key: String,
    glyph: &'static rune::Icon,
    words: String,
    tint: Color,
    fg: Color,
    k: &Kit,
) -> El {
    row()
        .key(key)
        .role("button")
        .max_w_full()
        .h(20.0)
        .px(6.0)
        .gap(5.0)
        .radius(5.0)
        .center_y()
        .fill(tint.alpha(0.14))
        .cursor(rune::Cursor::Pointer)
        .child(icon(glyph, 11.0).color(fg))
        .child(text(words).font(k.ty.small).color(fg).min_w(0.0).shrink().truncate())
}

/// A small sign that a panel has a problem, which opens where it can be fixed.
fn trouble_mark(id: &str, why: &str, k: &Kit) -> El {
    let fg = k.c.warning.fg;
    status_pill(format!("custom-trouble/{id}"), &ICON_ALERT, format!("{id} has a problem"), fg, fg, k)
        .label(format!("{id} has a problem: {why}"))
        .help(why.to_owned())
        .on_press(|s: &mut AppState| s.open_customize_settings())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_has_nothing_in_it_that_isnt_shown() {
        let said = |text: &str| message(Some(text), "sendMessage(threadId, text)");
        assert_eq!(said("  Ship it\n\tnow, é 日本 \n").as_deref(), Ok("Ship it\n\tnow, é 日本"));
        assert_eq!(said("one\r\ntwo\rthree").as_deref(), Ok("one\ntwo\nthree"));
        assert!(said(" \r\n ").unwrap_err().contains("needs a text"));
        assert!(message(None, "x").unwrap_err().contains("needs a text"));
        for (hidden, code) in [
            ("\u{202E}", "U+202E"),
            ("\u{200B}", "U+200B"),
            ("\u{0}", "U+0000"),
            ("\u{1b}", "U+001B"),
            ("\u{AD}", "U+00AD"),
            ("\u{E0041}", "U+E0041"),
        ] {
            let why = said(&format!("Ship{hidden} it")).unwrap_err();
            assert!(why.contains(code), "{why}");
        }
        assert!(said(&format!("Hi {CONTEXT_OPEN}")).is_err());
    }

    #[test]
    fn a_panel_whose_name_is_a_path_never_runs() {
        let mut doc = UiDoc::default();
        for id in ["clock", "../clock", "a/b", ""] {
            let panel: Panel = serde_json::from_value(json!({ "place": "statusbar" })).unwrap();
            doc.spec.panels.insert(id.to_owned(), panel);
            let source = "module.exports = { render() { return null; } };";
            doc.sources.insert(id.to_owned(), source.to_owned());
        }
        let mut panels = Panels::default();
        panels.follow(&doc, None);
        assert_eq!(panels.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["clock"]);
    }

    #[test]
    fn syntax_error_preserves_offending_line_and_caret() {
        let mut doc = UiDoc::default();
        doc.sources.insert(
            "crypto".to_owned(),
            "const r3 = require(\"@r3/host\");\nconst cfg = {\n};\nawait r3.fetch(\"https://example.com\");\nmodule.exports = { render() { return null; } };\n"
                .to_owned(),
        );
        let panels = Panels::default();
        let errors = panels.check(&doc).expect_err("top-level await must fail to compile");
        assert_eq!(errors.len(), 1);
        let msg = &errors[0];
        assert!(msg.contains("init.js:4:7"), "missing location: {msg}");
        assert!(
            msg.contains("> 4 | await r3.fetch(\"https://example.com\");"),
            "offending line must not be truncated after context line: {msg}"
        );
        assert!(msg.contains('^'), "caret line must be preserved: {msg}");
    }
}
