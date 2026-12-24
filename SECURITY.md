# Security Policy

`r3` is an unofficial native desktop client for T3 Code servers. Please report suspected security vulnerabilities responsibly so they can be addressed before public disclosure.

## Reporting a Vulnerability

- **Preferred:** Use GitHub's **Private Vulnerability Reporting** ("Report a vulnerability" under the repository's **Security** tab).
- Please include reproduction steps, affected version/commit, and impact assessment.
- Avoid filing public GitHub issues for unpatched security bugs.

## Security Model & Local Data Handling

### Transport & Authentication
- **Environment identity pinning:** `r3` probes unauthenticated `GET /.well-known/t3/environment` before transmitting bearer tokens or pairing codes and refuses to authenticate if `environmentId` differs from the pinned saved environment. Local server auto-discovery only reuses saved bearer tokens from loopback origins.
- **HTTPS default & downgrade protection:** Scheme-less non-loopback server URLs default to `https://`. Tokens paired over `https://` are never transmitted over plain `http://`, explicit remote `http://` URLs (including inside pairing links) display a cleartext warning, and T3 Connect requires `wss://` matching the verified HTTPS host origin.
- **Explicit pairing confirmation:** Pairing deep links pre-fill and open the Connect dialog for user review instead of connecting automatically, and nested `pairingUrl` recursion is bounded.
- **Other saved servers:** While one server is open, `r3` also stays connected to your other saved servers (including any saved remote `http://` servers), and to T3 Connect servers opened from this device, to list their threads. The same identity, HTTPS and redirect checks come first. These connections only follow the list of threads and settle or reopen them. A server that answers with another identity, or asks for approval, is left alone until you open it. Hide a server's threads (from the menu beside the sidebar's search box, or `⌘K`), or remove it, to end its connection.
- **Zero-redirect HTTP & bounded JSON/WS transport:** Redirects are disabled so `Authorization`, `DPoP`, and `wsTicket` credentials never leak cross-origin, and JSON/WebSocket responses are size-bounded before parsing.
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
- **Inline HTML artifacts (`WKWebView`):** Mounted with a non-persistent `WKWebsiteDataStore` (no shared cookies/storage), an injected restrictive Content-Security-Policy blocking outbound fetches, external scripts/media, frames, and form posts, and a `WKNavigationDelegate` that cancels top-level navigations and opens safe `http(s)` links externally only after a genuine main-frame native user interaction. Temporary HTML files are written exclusively (`0600`) inside a private `0700` directory with random filenames and cleaned up on exit.
- **macOS notifications:** Background alerts show only the thread title (which defaults to the first ~60 characters of the initial prompt), project name, server label, and alert kind—never request prompts, tool outputs, or raw error text.
- **SSH tunnels:** Passwords/passphrases are delivered via a one-shot `0600` temporary secret file unlinked on read and wiped on drop (never via environment variables), with per-instance randomized control socket directories.
- **Voice dictation (macOS):** Uses Apple's `Speech.framework` (`SFSpeechRecognizer`) with `requiresOnDeviceRecognition = YES` by default (**Settings → General → On-device voice dictation only**). Server-based Apple speech recognition is only used if you explicitly disable that setting.
