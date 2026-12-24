#![forbid(unsafe_code)]

//! Replies as an agent writes them, for tests and for pictures of r3.

pub const PAPER: &str = r##"Here is a warm paper look. The tool window buttons move out of the way, and the icon rail gets quieter.

```r3-ui
{
  "name": "Warm paper",
  "theme": { "name": "Warm paper", "canvas": "#f6efe2", "text": "#3b2f25", "accent": "#b4532a", "radius": 14 },
  "layout": { "chatWidth": 820 },
  "rules": {
    "quiet-rail": { "match": "nav-rail", "set": { "opacity": 0.8 } },
    "no-diff": { "match": "toolbar-diff", "set": { "hide": true } },
    "no-files": { "match": "toolbar-files", "set": { "hide": true } },
    "title": { "match": "toolbar-thread-title", "set": { "size": 15, "weight": 650 } }
  }
}
```

Tell me if the accent should be cooler."##;

/// Several themes at once: with both sides, with one, and with a name that is too long for a card.
pub const THEMES: &str = r##"Four themes; Harbor is in use.

```r3-ui
{
  "name": "Four themes",
  "themes": {
    "Harbor": {
      "accent": "#2f7fb5", "radius": 8,
      "light": { "canvas": "#eef3f6", "text": "#1d2b36" },
      "dark": { "canvas": "#101b24", "text": "#d5e2ea" }
    },
    "Warm paper": { "canvas": "#f6efe2", "text": "#3b2f25", "accent": "#b4532a", "radius": 14 },
    "Moss": { "canvas": "#141c16", "text": "#dbe6d6", "accent": "#8fb573" },
    "Late evening in the library": { "canvas": "#1d1714", "text": "#eadfd3", "accent": "#d9914a", "radius": 3 }
  },
  "theme": "Harbor"
}
```"##;

pub const STATUS_BAR: &str = r##"A status bar with the time, what is working and what needs you:

```r3-ui
{ "name": "Status bar", "panels": { "status": { "place": "statusbar", "title": "Status" } } }
```

```r3-panel status
const ui = require("@rune/ui");
const r3 = require("@r3/host");
setInterval(() => {}, 1000);
const chip = (icon, color, words) =>
  ui.row({ gap: 5, align: "center" }, [
    ui.icon(icon, { size: 12, color }),
    ui.text(words, { size: 12, color: "textMuted" }),
  ]);
module.exports = {
  render() {
    const threads = r3.threads();
    const busy = threads.filter((t) => t.busy);
    const waiting = threads.filter((t) => t.waiting);
    return ui.row({ gap: 16, align: "center", h: "full" }, [
      chip("clock", "iconMuted", r3.time("%H:%M")),
      chip("spark", busy.length ? "accent" : "iconMuted", `${busy.length} working`),
      ...waiting.slice(0, 3).map((t) =>
        ui.row({ key: t.id, gap: 5, px: 6, py: 2, radius: 5, align: "center", hover: "hover", cursor: "pointer",
                 label: `Open ${t.title}`, onPress() { r3.openThread(t.id); } }, [
          ui.icon("alert", { size: 12, color: "warning" }),
          ui.text(t.title, { size: 12, truncate: true, maxW: 220 }),
        ])),
    ]);
  },
};
```"##;

pub const STANDUP: &str = r##"Standup is a page of its own now; its icon is in the rail.

```r3-ui
{
  "name": "Standup page",
  "panels": { "standup": { "place": "page", "title": "Standup", "icon": "list" } },
  "shortcuts": { "cmd+shift+y": "page:standup" }
}
```

```r3-panel standup
const ui = require("@rune/ui");
const r3 = require("@r3/host");
let note = r3.load("note", "");
const card = (title, icon, rows, empty) =>
  ui.col({ grow: 1, minW: 0, gap: 4, pad: 16, radius: 12, fill: "card", border: "borderWeak" }, [
    ui.row({ gap: 8, align: "center", py: 4 }, [
      ui.icon(icon, { size: 15, color: "accent" }),
      ui.text(title, { size: 14, weight: 600 }),
      ui.spacer(),
      ui.text(String(rows.length), { size: 12, color: "textFaint", tabular: true }),
    ]),
    ...(rows.length ? rows : [ui.text(empty, { size: 13, color: "textFaint" })]),
  ]);
const line = (key, words, detail, open) =>
  ui.row({ key, gap: 10, px: 8, py: 7, radius: 8, align: "center", hover: "hover", cursor: "pointer", label: words, onPress: open }, [
    ui.text(words, { size: 13, truncate: true, grow: 1, minW: 0 }),
    ui.text(detail, { size: 12, color: "textFaint" }),
  ]);
module.exports = {
  render() {
    const threads = r3.threads();
    const mine = r3.pullRequests().filter((p) => p.state === "open");
    return ui.col({ w: "full", h: "full", pad: 28, gap: 18, scrollY: true }, [
      ui.text("Standup", { size: 24, weight: 700 }),
      ui.row({ w: "full", gap: 16, align: "start" }, [
        card("Needs me", "alert", threads.filter((t) => t.waiting).slice(0, 8).map((t) => line(t.id, t.title, t.project || "", () => r3.openThread(t.id))), "Nothing is waiting for you."),
        card("In progress", "spark", threads.filter((t) => t.busy).slice(0, 8).map((t) => line(t.id, t.title, t.model || "", () => r3.openThread(t.id))), "No agent is working."),
        card("Open pull requests", "pull-request", mine.slice(0, 8).map((p) => line(`${p.repository}#${p.number}`, p.title, `#${p.number}`, () => r3.openUrl(p.url))), "None are open."),
      ]),
      ui.input({ key: "note", value: note, placeholder: "What to say today…", multiline: true, h: 96,
                 onChange(e) { note = e.value; r3.save("note", note); } }),
    ]);
  },
};
```"##;

pub const MISTAKE: &str = r##"That hides the approval card and dims the rest.

```r3-ui
{
  "name": "Focus mode",
  "rules": {
    "quiet": { "match": "request/*", "set": { "hide": true } },
    "dim": { "match": "nav-rail", "set": { "opacitty": 0.4 } }
  }
}
```"##;

pub const OFFER: &str = r##"Two ways it could go:

```r3-ui
{ "name": "Midnight", "propose": true, "theme": { "name": "Midnight", "canvas": "#0b1020", "text": "#d6def2", "accent": "#7aa2ff" } }
```

```r3-ui
{ "name": "Moss", "propose": true, "theme": { "name": "Moss", "canvas": "#101510", "text": "#dbe5d6", "accent": "#8fbf6a" } }
```"##;


pub const SHIPPING: &str = r##"A Shipping column beside the chat. r3 asks you before it merges, sends or fetches anything.

```r3-ui
{ "name": "Shipping", "panels": { "shipping": { "place": "dock-right", "title": "Shipping", "width": 270 } } }
```

```r3-panel shipping
const ui = require("@rune/ui");
const r3 = require("@r3/host");
let sky = "";
fetch("https://api.weather.gov/gridpoints/MTR/85,105/forecast")
  .then((r) => r.json())
  .then((d) => { sky = d.properties.periods[0].shortForecast; }, () => {});
const section = (title, rows, empty) =>
  ui.col({ gap: 8, w: "full" }, [
    ui.text(title, { size: 12, weight: 600, color: "textMuted" }),
    ...(rows.length ? rows : [ui.text(empty, { size: 12, color: "textFaint" })]),
  ]);
const line = (key, words, label, act) =>
  ui.row({ key, gap: 8, align: "center", w: "full" }, [
    ui.text(words, { size: 13, truncate: true, grow: 1, minW: 0 }),
    ui.button(label, { key: `${key}-go`, onPress: act }),
  ]);
module.exports = {
  render() {
    const prs = r3.pullRequests().filter((p) => p.state === "open" && !p.draft).slice(0, 4);
    const threads = r3.threads();
    const old = threads.filter((t) => !t.busy && !t.waiting && !t.settled);
    return ui.col({ w: "full", h: "full", pad: 16, gap: 22 }, [
      section("Ready to merge", prs.map((p) => line(`pr-${p.number}`, `#${p.number} ${p.title}`, "Merge", () => r3.mergePullRequest(p.url))), "Nothing is open."),
      section("Waiting for me", threads.filter((t) => t.waiting).slice(0, 3).map((t) =>
        line(`nudge-${t.id}`, t.title, "Nudge", () => r3.sendMessage(t.id, "Go with your best guess and tell me what you assumed."))), "No one."),
      ui.button(`Settle ${old.length} idle`, { key: "tidy", onPress() { for (const t of old) r3.settleThread(t.id); } }),
      ui.button("Delete them", { key: "drop", variant: "ghost", onPress() { for (const t of old) r3.deleteThread(t.id); } }),
      ui.text(sky, { size: 12, color: "textFaint" }),
    ]);
  },
};
```"##;
