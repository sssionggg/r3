# r3

`r3` is an unofficial, native GPU-rendered Rust desktop client for T3 Code servers built with [Rune](https://github.com/anomalyco/rune) (`rune` + `rune-kit`).

## Where code lives

- `src/main.rs` — App entry point, CLI flags, poll loop, and debug visual capture scenes.
- `src/app/` — Application state (`AppState`), decomposed by domain (`mod`, `types`, `active_workspace`, `connect`, `palette`, `quit_hold`, `sidebar_state`, `sidebar_index`, `other_servers` (the threads of the saved servers that aren't open, which `src/ui/sidebar/elsewhere.rs` lists), `threads`, `customize`, `panel_access`, `events`, `file_tree`, `composer_state`, `confirm_delete`, `confirm_rollback`, `rename`, `panels`, `thread_changes` (settling, snoozing, archiving, also offline), `read_state`, `draft_keeping`, `item_details` (command output and diffs, loaded on demand), `run_stop`, `pr_follow`, `commit` (which files, on which branch), `pr_review` (line comments, the review they go out with, closing), `diff_scopes` (which changes the diff shows), `line_notes` (comments on them for the agent), `open_file` (⌘P), `base_picker` (which branch new work starts from), `composer_menu` (what `/`, `$`, and `@` list while writing), `pr_projects` (which project a pull request or issue belongs to), `thread_alerts` (macOS notifications), `terminals` (a thread's terminals, the links in them, project scripts), `browser` (the server's browser: tabs, using a page, what it asks), `tests`).
- `src/client/` — Background network worker (`ServerBridge`), HTTP/WebSocket Effect RPC v2 transport, dispatch, and T3 Connect DPoP renewal (`mod`, `types`, `http`, `dispatch`, `worker`, `browser_stream` (pictures of a page in, clicks and keys out, on a socket of its own), `browser_files` (uploads and downloads), `tests`).
- `src/protocol/` — Wire contracts, timeline normalization, workspace/PR/usage types, and formatting (`mod`, `timeline`, `workspace`, `format`, `item_detail`, `run_stop`, `thread_change`, `repo_feed`, `git_action`, `review`, `provider_health`, `diff_scope`, `line_notes` (`<review_comment>` blocks in a message's text everywhere in r3; the worker turns them into context records on the way out), `terminal` (the list of terminals, project scripts), `browser`, `tests`).
- `src/ui/` — Rune UI views (`mod`, `rail`, `sidebar/`, `timeline/`, `composer/`, `dialogs/`, `right_panel`, `pr_page`, `prs_issues_view`, `pr_detail_view`, `pr_review`, `diff_view`, `line_notes`, `comment_box`, `thread_setup` (project, workspace, and branch of new work), `files_view`, `automations_view`, `usage_view`, `terminal`, `browser`, `inspector`, `annotate`, `theme`).
- `src/custom/` — Customizing r3 by asking an agent: the document and its checks (`spec`), the themes the user made (`theme`), what the agent is told (`guide`), finding changes in replies (`fences`), what can't be changed (`protect`), what panels may do (`permission`) and fetch (`net`), files (`store`), and `r3 ui` (`cli`). `src/ui/custom/` applies it to the window, shows the themes in Settings (`themes`), runs panels, and asks before they act (`access`); `src/app/customize.rs` ties it to threads, and `src/app/panel_access.rs` does what panels ask for.
- `src/t3_connect.rs`, `src/local_server.rs`, `src/storage.rs`, `src/saved_drafts.rs` (unsent messages and their files on disk), `src/composer_md.rs`, `src/terminal_vt.rs`, `src/terminal_links.rs` (web addresses and files in a line of output), `src/speech.rs`, `src/webview.rs` — Transport, persistence, markdown editor, VT emulation, and macOS Objective-C FFI bridges.

## Verification

Always run before committing or pushing:

```bash
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --release -- -D warnings
RUNE_VERIFY_MEMO=panic cargo test --locked
cargo build --release --locked
```

- `RUNE_VERIFY_MEMO=panic` verifies every `memo(...)` version hash against fresh renders and fails the test on stale reuse (`RUNE_VERIFY_MEMO=1` only logs a warning to stderr); never skip it when changing UI or state fields.
- Keep `#![forbid(unsafe_code)]` on every non-FFI module (only `speech.rs` and `webview.rs` contain macOS Objective-C FFI).
- Never touch `~/.t3/userdata` (a live T3 Code server database may be running against it). Isolated local servers use `~/.local/share/r3/server-home`.

## Keeping the UI customizable

- In `src/ui/`, use `crate::ui::custom::memo` instead of `rune::memo`, and pass rows of virtual lists through `crate::ui::custom::list_row`. Otherwise the user's rules don't reach those parts.
- Give elements a `.key(...)`; it is the name an agent changes them by. Put ids and user data after a slash (`thread/<id>`), so they stay out of what the agent is sent. End the key of a divider in `-div`, and it goes away along with what is beside it.
- Add anything that asks the user to decide, or shows a secret, to `PROTECTED` in `src/custom/protect.rs`.
- What a panel can do beyond drawing goes through `src/app/panel_access.rs`, which asks the user unless they said not to, and calls the same functions as r3's own buttons. An answer is for the panel's code as it was (`panel_may`), so check it again before anything that waited. Never give panels a way to answer an agent's request or to read a secret.
- After renaming keys, or adding ones worth telling agents about, run `R3_WRITE_MAP=1 cargo test the_map_is_right` to rewrite `src/ui/custom/map.txt`.

## Upstream wire protocol reference

`r3` speaks T3 Code's HTTP + Effect RPC JSON WebSocket v2 protocol. When syncing new server RPCs, wire fields, or UX patterns, inspect a local checkout of `t3code` (e.g., `packages/contracts`, `apps/server`, `apps/web`) rather than guessing schemas.
