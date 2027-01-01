# r3

An unofficial native GPU-rendered Rust desktop client for T3 Code servers, built with [Rune](https://github.com/anomalyco/rune) (`rune` + `rune-kit`). Connects directly to a `t3` server over its HTTP + Effect RPC JSON WebSocket v2 protocol and can optionally supervise an isolated local `t3 serve` instance.

> **Disclaimer:** `r3` is an independent, unofficial client and is not affiliated with or endorsed by T3 Tools Inc.

## Prerequisites & Platform Support

- **Tested platform:** macOS (Apple Silicon / Intel). Native `WKWebView` inline HTML artifacts, voice dictation (`Speech.framework`), and native menu bars are macOS-only; Linux and Windows builds via `rune` (`wgpu`) are currently experimental and not yet covered by CI.
- **Toolchain:** Recent stable Rust toolchain supporting Edition 2024 (see pinned dependencies in `Cargo.lock`).
- **macOS:** Xcode Command Line Tools (`clang` and `ar`, used by `build.rs` for `macos/speech_bridge.m`).
- **Terminal emulation (`ghostty-vt`):** Uses prebuilt libraries where available; building `ghostty-vt-sys` from source on unsupported targets requires Zig 0.17.
- **Server:** A running `t3` server (`t3 serve` / `t3 pair`) or T3 Connect account.

## Architecture

- **Zero Electron / Chromium / Node renderer**: Native GPU rendering via `rune` (`wgpu` + Metal on macOS, with experimental Vulkan/DX12 support).
- **Native T3 Connect Cloud Relay & ES256 DPoP** (`src/t3_connect.rs`, `src/client/`):
  - Native T3 Connect sign-in via Clerk Native Frontend API (`email_code` OTP, `password`, and TOTP/backup 2FA; accounts created via GitHub/Google sign in using the same email address) with zero embedded WebView.
  - Persistent P-256 / ES256 DPoP keypair (`ring`, canonical low-S) stored in the OS credential store (with atomic `0600` `state.json` fallback when unsupported), RFC 7638 JWK thumbprint & 8-character device verification code (`XXXX-XXXX`), DPoP-bound HTTP and `wss://` WebSocket upgrade, automatic 1-hour session re-minting through the relay, and opt-in host activity publishing (**Settings → Connections → Publish T3 Connect activity**, off by default).
  - Defaults to `https://relay.t3.codes` + `https://clerk.t3.codes` (`t3-relay`), overridable via `T3CODE_RELAY_URL`, `T3CODE_CLERK_PUBLISHABLE_KEY`, and `T3CODE_CLERK_JWT_TEMPLATE`.
- **T3 Server v2 Protocol** (`src/protocol/`, `src/client/`):
  - Discovery (`GET /.well-known/t3/environment`), Bearer token & Pairing Code OAuth exchange (`POST /oauth/token`), session capability inspection (`GET /api/auth/session`), short-lived WebSocket tickets (`POST /api/auth/websocket-ticket/rpc`), and automatic WebSocket reconnect with exponential backoff (1s → 15s).
  - Full Effect RPC JSON WebSocket v2 framing with `Ack` flow control (`orchestration.*`, `server.getConfig`, `server.getUsageSummary`, `projects.*`, `vcs.*`, `git.runStackedAction`, `terminal.*`, `preview.*`, `secrets.answerRequest`, `agentFeedback.answerRequest`, `guestShare.create`, `subscribeAuthAccess`, `peerLinks.list`, `pullRequests.*`, `issues.list`, `workflows.*`, `scheduledTasks.*`).
- **Managed Local Server** (`src/local_server.rs`):
  - One-click **Start Local** (or `--local` CLI flag) spawns an isolated `t3 serve --base-dir ~/.local/share/r3/server-home --host 127.0.0.1 --port <free> --no-browser` with `0700` permissions and issues a bearer session token automatically. Never writes to `~/.t3/userdata` (local server discovery reads runtime metadata read-only to offer attaching to already-running servers).
- **Local Persistence & Caching** (`src/storage.rs`, `src/saved_drafts.rs`):
  - Saves non-secret UI preferences and server metadata in `~/.config/r3/state.json` while storing bearer tokens, SSH host tokens, Clerk cloud sessions, cached DPoP host tokens, and the ES256 DPoP private key in the OS credential store (`rune::credentials::Credentials::system()`, with automatic migration from legacy plaintext `state.json` and fallback to `0600` file storage when unsupported or `R3_CREDENTIAL_STORE=file` is set). Warm project/thread metadata (`warm-cache.json`, with preview text stripped), cached conversation pages (`thread-pages.json`, up to 24 recent threads), origin-scoped unsent drafts (`drafts/drafts.json` + `drafts/files/`), and 90-day activity metadata (`recap-activity.json`) use atomic `0600` writes inside a `0700` directory on Unix.

## Security Guarantees

See [SECURITY.md](./SECURITY.md) for the full security model, local storage details, and vulnerability reporting instructions.

- **Environment Identity Pinning**: Probes unauthenticated `GET /.well-known/t3/environment` first and refuses to transmit bearer tokens or pairing codes if `environmentId` differs from the pinned saved environment.
- **HTTPS Default & Downgrade Protection**: Scheme-less non-loopback URLs default to `https://`, tokens paired over `https://` are never sent over `http://`, T3 Connect rejects `ws://` downgrades and mismatched WebSocket origins, and explicit remote `http://` URLs show a cleartext warning.
- **Zero-Redirect Transport & Bounded WS Frames**: HTTP (`redirects(0)`) and WebSocket (`max_redirects = 0`, 32 MiB max message / 16 MiB max frame) never forward `Authorization` headers or `wsTicket` queries across redirects.
- **OS Credential Vault & Secret Redaction**: Secrets are stored in the OS credential store (falling back to atomic `0600` `state.json` inside a `0700` directory on Unix if unsupported), masked `.secure()` credential and `SecretRequest` inputs are wiped after submission or dismissal, guest-share/pairing copies use auto-clearing concealed clipboard writes (`copy_secret`), `redact_sensitive_text` scrubs error banners and notifications, and HTTP `401` revokes saved direct and SSH tokens.
- **Server-Backed Scope Gating**: Loads effective session scopes from `GET /api/auth/session` (failing closed if the scope probe fails on an authenticated session) and gates orchestration, terminal, git, automation, and access-management UI controls accordingly.
- **Voice Dictation Privacy (macOS)**: Native dictation uses Apple's `SFSpeechRecognizer` with **on-device recognition required by default** (**Settings → General → On-device voice dictation only**); turn it off only if you want macOS to use Apple's server-based speech recognition.

## Features

- **Icon Rail**: Threads, pull requests, automations, usage, connection, and settings, with counts of what needs you. The thread list shows only on Threads, so other pages get the full width.
- **Project & Thread Sidebar**: Active / Settled / Archived filtering, search, inline double-click thread rename, status indicators, snooze, project collapse, `+` new thread and `+ Project`.
- **All your servers in one list**: The sidebar also lists the threads of your other saved servers, with the server's name on each, and tells you when one of them needs you or finishes. Click a thread to open it; r3 switches to its server. Settle or reopen it from its row without switching. The menu beside the search box, or `⌘K`, picks which servers are listed. A T3 Connect server joins once you have opened it from this computer. Servers reached over SSH are listed only while they are open, and search finds the threads of other servers by name, project and branch, not by their messages.
- **Full Agent Timeline**: Markdown streaming responses, expandable reasoning disclosures, ANSI-colored command output (`AnsiLogView`), inline file diff cards, interactive approvals, questions, secret/link/handoff/feedback requests, todo lists, proposed plans, subagent jump links, inline HTML artifacts (`WKWebView`), and checkpoint rollbacks.
- **Interactive Composer**: Live markdown editing, auto-growing multi-line prompt input, live **Provider & Model** picker, runtime mode cycler, Build / Plan toggle, quote/side-chat/fan-out support, voice dictation, and image annotation.
- **Two-Pane Pull Requests & Issues (`⌘2`)**: Pull requests grouped by what each one needs next, beside the selected one: what blocks it, the next action (fix or review with an agent, approve, merge), files with inline review comments (reply, resolve, or start your own on any line), conversation, checks, and commits. `J`/`K` step through PRs, `↩` fills in the prompt, and `⌘↩` starts an agent in the background.
- **Reviews**: Press `+` beside a line of a pull request to comment on it. Comments wait until you send the review as a comment, an approval or a request for changes, and r3 checks that their lines are still the same first. Pull requests can be closed and reopened too.
- **Review what the agent changed**: Look at all of a thread's changes, only what isn't committed, one commit or one turn. Press `+` beside a line to tell the agent about it; your comments go along with your next message.
- **Safe commits**: Choose which files to commit. Before anything is pushed to the default branch, r3 asks and offers a new branch, and it never commits to another branch than the one you were looking at.
- **Terminals (`⌘J`)**: Open several per thread, in tabs that show which ones are running something. ⌘-click a web address or a file in the output to open it, at its line. The play button in the toolbar runs one of the project's scripts, such as its dev server, in a terminal that isn't busy.
- **Browser**: Open web pages beside the chat, in tabs, and use them with the mouse and the keyboard. The pages run in a browser on the server, so a dev server there needs no port forwarded. An agent uses the same tabs: watch what it does, take control when you want to step in, and press "Release" to give the page back.
- **Change r3 by asking**: Type `/ui` and what you want in any thread, and the running window changes. See [Change r3 by asking an agent](#change-r3-by-asking-an-agent).
- **Diff (`⌘5`), Files & Editor (`⌘6`), Automations (`⌘3`), Usage (`⌘4`), and Command Palette (`⌘K`)**.

## Change r3 by asking an agent

Start a message with `/ui`, in any thread and with any provider (side chats don't know it yet):

> /ui Make the sidebar narrower, my messages green, and add a clock to the toolbar

The agent answers with the change and r3 applies it to the open window, with no build or restart. Start each message that is about r3 with `/ui`; everything else you write in that thread goes out as you typed it. **Settings → Customize** (or "Change how r3 looks or works…" in `⌘K`) asks in a new thread instead.

- **What can change**: colors, fonts, text size, zoom and corner radius; the width of the chat and the side panes; where the icon rail is; the look, words, icon, order and visibility of nearly any element; and keyboard shortcuts.
- **New panels**: the agent can write small interfaces of its own for the toolbar, sidebar, composer, a status bar, either edge of the window, or a full page with a tile in the rail. They read your threads, projects, pull requests and limits. They run in a sandbox without access to your files.
- **Panels that do things**: a panel can message agents, start, stop, settle, snooze, archive and delete threads, merge and approve pull requests, and fetch from websites. They can open web pages in your browser too. r3 asks you first, and shows what exactly it is about.
- **Pointing**: choose **Point at something** above the composer and click an element to name it in your message.
- **Going back**: each change is a card in the thread with **Undo**, and Settings → Customize lists what is in use and its history. `⌥⇧⌘U` turns every customization off and on again from anywhere.
- **What can't change**: approvals, questions, secrets, confirmations, Settings, and the cards about the changes themselves. Anything that needs new data or abilities in r3 still needs a change to its source.

A change applies by itself only when it answers a message you started with `/ui`, and only when the whole of it is valid. One in any other reply waits behind an **Apply** button. When something is wrong with a change, its card says what and offers to have the agent fix it.

r3 sends the agent a guide, the names of its interface elements, and your current customization spec and panel source files after your words, never the contents of your chats or secrets. r3 hides this appendix in its own thread view, though other T3 clients show it as part of your message.

When a panel wants to do something, you can allow it once or always (for that panel, and that kind of thing or that website). **Always allow** lasts until the panel's code changes, whoever changes it; then r3 asks again. To not be asked at all, choose **Full access** in Settings → Customize → Permissions. **Ask first** brings the questions back, and **Ask again** takes back one answer. Even with full access, panels touch threads and pull requests only after you press, follow or submit something in them, and never answer what an agent asks you. There is no safe place for a panel to keep passwords or keys yet.

Customizations are files in `~/.config/r3/ui` (`ui.json`, and `panels/*.js`), which r3 follows while it runs. When a change has to go over something you edited by hand, r3 keeps your version beside it as `<name>.kept-1` and says so. `r3 ui` works on the same files from a shell: `r3 ui guide` prints what they can say, and `check`, `apply`, `undo`, `off`, `on` and `reset` do what their names say.

### Themes

r3 comes with one theme, which follows your Mac between light and dark. Every other theme is one you make by asking an agent, for example `/ui Make a theme called Warm paper: cream background, serif headings`. **Settings → Customize** shows them all as cards: click one to switch, or **New theme** to ask for another. Asking for a change of color without naming a theme changes the one in use; r3's own is never changed, so there it makes a new theme.

A theme can have a light side, a dark side or both. For r3's own theme and themes with both, **Follow Mac**, **Light** and **Dark** choose the side. A theme with one side always looks the same. `⌥⇧⌘A` switches between light and dark from anywhere; with a one-sided theme it goes to r3's own and back.

Switching themes leaves the layout, panels, shortcuts, text size and zoom as they are.

## Notifications

While r3 is in the background, macOS tells you when a thread finishes, asks for something or fails. Press the notification to open the thread. It goes away by itself once you have read or answered it, on any device. A notification shows the thread's title, its project and what kind of thing is asked, never the text of a request or an error.

**Settings → General → Notify me** chooses between never, only when a thread needs you, and also when it finishes. **Play a sound** is off at first. The first notification makes macOS ask whether r3 may send them.

macOS only takes notifications from an app bundle, so `cargo run` shows none. Build `r3.app` with Rune's command line tool:

```bash
cargo install --git https://github.com/anomalyco/rune --rev b5f789a4da7f9b85df83feb251174729cf6cccb7 rune-cli
rune bundle
```

## Usage activity

Open **Usage → Activity** (⌘4, then A) to compare estimated human time with agent run time. The same **Past 24h**, **7 days**, **30 days** and **90 days** controls apply to Activity, Cost and Tokens. Switch between area and bar charts or hover to inspect a single hour or day. The table breaks down prompts, mobile activity, words and hours for each period.

## Daily updates and weekly recaps

Open **Daily update** or **Weekly recap** from Usage (`⌘4`) or the command palette (`⌘K`). After r3 observes at least four hours asleep or locked across 5 a.m. local time, it offers a dismissible update once that day. The first such return each week also offers the weekly recap. Turn off **Updates after waking** in Settings → General to keep both views manual.

- **Daily update** opens on what needs you: requests, failed threads and pull requests, then unread results, today's scheduled tasks and running threads. Yesterday's threads sit beside it. A day runs from 5 a.m. to 5 a.m. so late-night work stays together.
- **Weekly recap** covers the last complete Monday through Sunday. It charts human and agent time by day (point at a day for its hours), then shows totals and token use by model. It counts human prompts, words sent (including pasted text), active days, the longest streak of days with a prompt, and distinct worktrees used. Mobile counts require source tags. Sessions, tokens and cost estimates come from the server's provider usage summary and may include work outside r3.

**Human time** estimates time spent prompting by adding gaps of up to 15 minutes between consecutive human prompts across threads. Isolated prompts contribute no time. The daily average divides the total by the number of days in the selected range. **Agent time** sums elapsed run intervals within the selected range, including waits and counting concurrent runs separately. **Agent / human** shows agent hours per estimated human hour when both are available. It doesn't measure time saved.

Activity counts depend on the thread history r3 has loaded, so older ranges can be incomplete. The local activity cache covers the same 90 calendar days as the longest Usage range. It keeps IDs, timestamps, word counts and mobile flags per environment. It stores no message text or keystrokes.

Choose **Weekly recap → Share…** to preview a 1600 × 900 ticket. Each dot punched in it stands for a round amount of time or tokens on that day. Switch between **Hours** and **Tokens** when both are available. **Copy image** lets you paste it into a post on X (Twitter), and **Save PNG…** saves a local copy. Only dates, totals and daily amounts appear on the ticket. Project names, thread content, model names and costs stay private. Sharing in r3 never publishes a post.

## Usage

```bash
# Launch normally. First launch offers T3 Connect, a local server, or a direct connection.
# Later launches can reconnect to your last saved server automatically.
cargo run

# Launch and auto-start an isolated local `t3 serve`
cargo run -- --local

# Connect directly to a running local, Tailscale, or T3 Connect server
# (Prefer pasting tokens/pairing links inside the Connect dialog or using T3CODE_TOKEN
#  so credentials don't land in shell history or process listings.)
T3CODE_TOKEN="<session-bearer-token>" cargo run -- --url http://127.0.0.1:3773

# Or launch with a server URL and pair interactively
cargo run -- --url "https://your-env.t3.codes"

# Build optimized release binary
cargo build --release --locked
```

## License & Notices

MIT License — see [LICENSE](./LICENSE) and [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md).

## Testing & Headless Visual Captures

```bash
# Strict lint + unit, security boundary, loopback HTTP+WS RPC integration, and headless UI tests
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --release -- -D warnings
RUNE_VERIFY_MEMO=1 cargo test --locked

# Capture deterministic headless PNG screenshots (1360x860 @2x)
cargo run -- --snap /tmp/r3-dark.png --size 1360x860 --scale 2 --scene dark

# Preview Activity and recaps using demo data
cargo run -- --snap /tmp/r3-activity.png --size 1260x890 --scale 1 --scene usage-activity
cargo run -- --snap /tmp/r3-daily.png --size 940x620 --scale 1 --scene daily-recap
cargo run -- --snap /tmp/r3-weekly.png --size 940x620 --scale 1 --scene weekly-recap

# Preview customizations, their cards, and yours from ~/.config/r3/ui
cargo run -- --snap /tmp/r3-customized.png --size 1360x860 --scale 1 --scene customized
cargo run -- --snap /tmp/r3-cards.png --size 1360x860 --scale 1 --scene customized-cards
cargo run -- --snap /tmp/r3-mine.png --size 1360x860 --scale 1 --scene customized-files

# Check the project and branch selectors at the minimum window size
cargo run -- --snap /tmp/r3-draft.png --size 940x620 --scale 1 --scene draft-narrow
```

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `⌘K` | Search commands, threads, pull requests, and issues. Start with `>` for commands only. (Clears the terminal while one has the keyboard.) |
| `⌘P` | Open a file by its name. `main.rs:12` goes to line 12. |
| `Tab` / `⇧Tab` | Change filters in the command palette |
| `⌘N` / `⇧⌘N` | Open `+ New work` over any tab (`↩` starts in background, `⌘↩` starts & opens; `⌘N` opens a new terminal while one has the keyboard) |
| `⇧⌘O` | Choose a project for a new thread. Search by name or folder path. |
| `⌥⌘N` | Start a draft in the server’s scratch folder, when available |
| `⇧⌘F` | Search threads and messages. Use `↑` / `↓` to select a result and `↩` to open it. |
| `⌘F` | Search Settings, pull requests and issues, or focused or maximized Files or Diff. Otherwise find in the current thread. |
| `⌘G` / `⇧⌘G` | Next / previous match in thread, file, or diff Find (`⇧⌘G` opens the branch picker when Find isn’t open) |
| `⇧⌘M` / `⇧⌘E` | Choose a model and reasoning effort (`⇧⌘↑` / `⇧⌘↓` switch providers, `⌘1`–`⌘9` jump to a model while open) |
| `⌃⇧,` / `⌃⇧.` | Step reasoning effort down / up |
| `#` | Mention a pull request in the composer |
| `⇧⌘A` | Switch between Build and Plan |
| `⌘↩` | Queue a message after the current run |
| `⇧⌘↩` / `⌃↩` | Steer or start the first queued message |
| `⌥↑` | Edit the last queued message from the start of the composer |
| `⌘S` | Stash the current draft (or save open file edits while editing in Files) |
| `⇧⌘D` | Start or stop voice dictation |
| `⇧⌘X` | Switch a draft between Local and Worktree |
| `⇧⌘H` | Switch environment |
| `⇧⌘C` / `⇧⌘K` | Copy the active PR, issue, browser URL, file path, or thread ID / copy the active PR `#number` |
| `⌘1` / `⌘2` / `⌘3` | Threads / Pull Requests and Issues / Automations |
| `⌘4` (`⌘U`) / `⌘5` (`⌘D`) / `⌘6` | Usage / Diff / Files |
| `⇧⌘1` / `⇧⌘2` / `⌥⌘3` / `⌥⌘4` | Usage range of 24 hours / 7 days / 30 days / 90 days |
| `C` / `T` / `A` / `L` | Usage cost / tokens / activity / limits |
| `⌘J` / `⇧⌘J` | Toggle Terminal Drawer / Toggle Browser Panel |
| `⌘N` / `⌘W` / `⌘K` | New / close / clear terminal, while one has the keyboard |
| `⇧⌘[` / `⇧⌘]` (`⌃⇧Tab` / `⌃Tab`) | Previous / next terminal while one has the keyboard, otherwise previous / next thread |
| `⌘`-click | Open the web address or file under the pointer in a terminal |
| `⌘L` / `⌘R` / `⇧⌘R` | Go to the address / reload / reload without the cache, while the browser has the keyboard |
| `⌘[` / `⌘]` | Back / forward in the browser (or between visited threads, pages, and Hub sheets) |
| `⌘T` / `⌘W` / `⇧⌘[` / `⇧⌘]` | New / close / previous / next browser tab, while the browser has the keyboard (`⌘T` opens the right-panel `+` menu when unfocused) |
| `⇧Esc` | From a web page back to the composer |
| `⌘B` | Toggle the thread list or bold selected text in the composer (`⌘I` italic, `⌘E` inline code) |
| `⌥⌘B` / `⌥⌘E` | Toggle / maximize the right panel |
| `⇧⌘B` | Toggle thread details card |
| `⇧⌘T` | Reopen the last closed right-panel tab |
| `D` / `F` / `P` / `L` / `S` / `T` / `B` / `G` | Open a side panel while the panel list is showing |
| `J` / `K` | Next / previous pull request |
| `↩` | Write the agent's prompt for the open pull request, for you to send |
| `⌘↩` | Start an agent on the open pull request in the background (when reviewing someone else’s PR, the prompt asks the agent to post review comments and submit a review on GitHub) |
| `⇧⌘P` / `⇧⌘S` / `⇧⌘U` | Pin / settle / mark the active thread unread or read |
| `⌥⌘↑` / `⌥⌘↓` | Move the selected thread up or down in the sidebar |
| `⇧⌘I` | Open Approvals Inbox (everything waiting on you across threads) |
| `⇧⌘,` / `⌘,` | Connect / Switch Environment / Settings |
| `⌥⌘A` / `⌥⇧⌘A` | Open Themes & Customizations / switch between light and dark |
| `⌥⇧⌘U` | Turn your customizations off and on again |
| `Esc` | Stop voice dictation, clear Settings search, or close the active dialog or overlay |
| `Esc ×2` | Stop the current run with an empty composer |
| `⌘Z` / `⌘↩` | Undo the last stroke / save the annotation in the image editor |
