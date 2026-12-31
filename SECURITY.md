# Security Policy

`r3` is an unofficial native desktop client for T3 Code servers. Please report suspected security vulnerabilities responsibly so they can be addressed before public disclosure.

## Reporting a Vulnerability

- **Preferred:** Use GitHub's **Private Vulnerability Reporting** ("Report a vulnerability" under the repository's **Security** tab).
- Please include reproduction steps, affected version/commit, and impact assessment.
- Avoid filing public GitHub issues for unpatched security bugs.

## Security Model & Local Data Handling

### Transport & Authentication
- **Environment identity pinning:** `r3` probes unauthenticated `GET /.well-known/t3/environment` before transmitting bearer tokens or pairing codes and refuses to authenticate if `environmentId` differs from the pinned saved environment. Local server auto-discovery only reuses saved bearer tokens from loopback origins.
- **HTTPS default & downgrade protection** — Scheme-less non-loopback server URLs default to `https://`. Explicit remote `http://` URLs, including those inside pairing links, display a cleartext warning. T3 Connect and tokens paired over HTTPS require `https://` and matching `wss://` connections, including on learned direct routes. A server-reported `"tailnet"` label cannot authorize a downgrade. Peer links try HTTPS endpoints before plain HTTP.
- **Explicit pairing confirmation:** Pairing deep links pre-fill and open the Connect dialog for user review instead of connecting automatically, and nested `pairingUrl` recursion is bounded.
- **Other saved servers** — Enabled environments can stay connected in the background, including saved remote `http://` servers and T3 Connect servers opened from this device. The same identity, HTTPS and redirect checks apply. Hiding threads in the sidebar only changes visibility. Disabling, disconnecting or removing the environment ends its connection. The Hub supports inline approval decisions across environments. Before sending a decision on a background connection, `r3` verifies current permissions, checks that the request is still pending and matches its revision hash to the version you reviewed.
- **Redirects and size limits** — HTTP redirects are disabled to prevent forwarding `Authorization`, `DPoP` or `wsTicket` credentials to another origin. Every HTTP JSON endpoint enforces an explicit byte limit on the decompressed body before parsing. WebSocket messages also have size limits.
- **T3 Connect:** Connects via Clerk Native Frontend API and RFC 9449 ES256 DPoP proofs bound to a local P-256 keypair (rotated on sign-out). Cached warm-restart sessions verify `GET /.well-known/t3/environment` and account ownership before transmitting DPoP credentials. Host activity publishing to T3 Connect is opt-in (**Settings → Connections**, off by default).

### Local Storage on Disk
On Unix systems, `r3` stores local data inside a `0700` directory (`~/.config/r3/`) using atomic `0600` temp-file writes:
- **OS credential store** (`dev.siong.r3.credentials` via `rune::credentials::Credentials::system()`) — stores saved server bearer tokens, SSH host bearer tokens, Clerk cloud session tokens, cached DPoP host access tokens, and the ES256 DPoP private key, automatically migrating and scrubbing plaintext credentials from older `state.json` and legacy `t3-desktop-rune` files only after the vault write succeeds. If reading or decoding the OS credential store fails, `r3` enters a fail-closed read-only vault state, warns the user, and refuses to overwrite or delete existing saved credentials. If an OS credential store is unavailable (or `R3_CREDENTIAL_STORE=file` is set), credentials fall back to `0600` `state.json`.
- `state.json` — saved server URLs, UI preferences, and panel permission grants (secrets omitted when the OS credential store is active).
- `warm-cache.json` — cached project and thread metadata for fast startup (preview snippets are stripped on disk).
- `thread-pages.json` — cached full conversation content for up to 24 recent threads for fast startup and offline viewing.
- `drafts/` (`drafts.json` and `files/`) — unsent composer drafts and attached files, scoped by verified origin / SSH destination / T3 Connect account so a server claiming another server's `environmentId` never receives restored drafts or attachments.
- `recap-activity.json` — 90-day local activity timestamps, IDs, and word counts (no message bodies).
- `ui/` — user-approved UI customizations (`ui.json`, `panels/*.js`).

Use **Settings** or delete `~/.config/r3/` (and the `dev.siong.r3.credentials` keychain item) to clear local credentials and cached conversations.

### Agent-Driven Customization (`/ui`) & Panels
- Security-critical surfaces (approvals, questions, secret inputs, confirmations, server trust dialogs, git commit/push/PR buttons, script-run controls, browser file/download/setup controls, PR approve/merge/review/reopen controls, and Settings) are listed in `PROTECTED` (`src/custom/protect.rs`) and cannot be hidden or styled over.
- Custom panels execute inside a sandboxed JS VM (`rune-psychoscript`) without direct filesystem access, and can only perform thread/PR actions, open links, or make HTTP `fetch` requests through separate user-approved permissions (`open:<site>` vs `<site>`) pinned to a hash of the panel's source code (`src/app/panel_access.rs`). Custom `url:` keyboard shortcuts also prompt for confirmation.
- Panel diagnostics (`console.error`) are never appended to ordinary messages; they are only shared (redacted, with untrusted-data framing) when the user explicitly asks with `/ui`.
- Panel permission prompts classify sites syntactically with **no pre-consent DNS queries**, approved public hostnames are blocked at connect time from resolving to loopback, link-local, RFC 1918, Tailscale/CGNAT, NAT64, IPv4-compatible, or site-local IPv6 addresses, and cross-origin `307`/`308` redirects carrying a request body are rejected (`src/custom/net.rs`).
- Panels can read workspace metadata visible in `r3` (project names/paths, thread titles, pull requests, usage limits), and `/ui` requests include the customization guide, element key map, and existing customization files so the agent can edit them.

### Browser Panel & Native Integrations
- **Unsafe code policy:** `#![deny(unsafe_code)]` is set at the crate root (`src/main.rs`), and `#![forbid(unsafe_code)]` is enforced on `build.rs` and every Rust module except the two macOS Objective-C FFI bridges (`src/speech.rs` and `src/webview.rs`).
- **Server-side browser panel:** Pages render in the connected server's browser, so page input, HTTP authentication prompts, and file transfers pass through that server; non-URL address bar entries search DuckDuckGo. Before minting a media-stream ticket, `r3` verifies the server's `environmentId`. File-upload and save dialogs are bound to the originating server, tab, and request; downloads are size-capped (512 MiB), sanitize server-supplied filenames, write to randomized exclusive `0600` temporary files, and apply macOS `com.apple.quarantine` (`LSFileQuarantineEnabled`). Remote clipboard copies require browser focus and a recent local copy/cut gesture.
- **Inline HTML artifacts (`WKWebView`)** — Each artifact uses a non-persistent `WKWebsiteDataStore` with no shared cookies or storage. An immutable Content Security Policy (CSP) prefix precedes all artifact markup and blocks outbound fetches, external scripts and media, frames and form posts. WebRTC is blocked in `WKWebView` via WebKit preferences and an all-frames document-start script, and WebKit content rules block remote loads as a second layer once compiled. A `WKNavigationDelegate` cancels top-level navigations and opens validated HTTP(S) links externally only after a native user interaction in the main frame. Temporary HTML files use random names and exclusive creation (`0600`) in a private `0700` directory and are cleaned up on exit. Using "Open in browser" opens the CSP- and WebRTC-guarded HTML file in your system browser outside `r3`'s native navigation delegate and WebKit content rules.
- **macOS notifications:** Background alerts show only the thread title (which defaults to the first ~60 characters of the initial prompt), project name, server label, and alert kind—never request prompts, tool outputs, or raw error text.
- **Provider sign-in** — Each sign-in click can open one validated HTTPS link for that provider instance. HTTP links require manual review in Settings.
- **SSH tunnels** — A private control socket allows only the requested loopback forwards to be installed after OpenSSH clears configured forwards. Agent and X11 forwarding, local commands and tunnel devices are disabled. Before prompting, `r3` resolves the target's effective OpenSSH host/user (`ssh -G`), and the askpass helper rejects host-key confirmations, mismatched destinations, and bare prompts whenever `ProxyJump`/`ProxyCommand` is configured before reading a one-shot `0600` password or passphrase file. The secret stays out of the process environment. The file is unlinked on use or wiped and removed if unused.
- **Voice dictation (macOS):** Uses Apple's `Speech.framework` (`SFSpeechRecognizer`) with `requiresOnDeviceRecognition = YES` by default (**Settings → General → On-device voice dictation only**). Server-based Apple speech recognition is only used if you explicitly disable that setting.
