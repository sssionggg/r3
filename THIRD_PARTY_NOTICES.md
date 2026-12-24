# Third-Party Notices

`r3` is licensed under the MIT License (see [LICENSE](./LICENSE)). It incorporates or depends on the following third-party open-source software, assets, and protocol definitions.

## Upstream Protocol & Compatibility

- **T3 Code** (`pingdotgg/t3code`) — MIT License, Copyright (c) 2026 T3 Tools Inc.
  `r3` implements client-side compatibility with T3 Code's HTTP + Effect RPC JSON WebSocket v2 protocol and mirrors select contract/auth helpers (retained in [LICENSE](./LICENSE)). `r3` is an **unofficial, independent client** and is not affiliated with, endorsed by, or sponsored by T3 Tools Inc.

## Embedded UI Icons

- **Lucide Icons** (<https://lucide.dev>) — ISC License
  Select SVG icon paths in `src/ui/theme.rs` are derived from Lucide (`CircleDotDashed`, `ListFilter`, `ArrowDownUp`, `CircleStop`, `ArrowUpRight`, and related UI glyphs):

  ```text
  ISC License

  Copyright (c) for portions of Lucide are held by Cole Bemis 2013-2022 as part of Feather (MIT).
  All other copyright (c) for Lucide are held by Lucide Contributors 2022.

  Permission to use, copy, modify, and/or distribute this software for any purpose with or without
  fee is hereby granted, provided that the above copyright notice and this permission notice appear
  in all copies.

  THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH REGARD TO THIS
  SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE
  AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
  WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT,
  NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE
  OF THIS SOFTWARE.
  ```

## Key Open-Source Dependencies

- **Rune** (`anomalyco/rune`) — MIT License; bundled fonts via `rune-text-fonts` are licensed under the SIL Open Font License 1.1 (see upstream Rune's `THIRD_PARTY_NOTICES.md` when distributing binaries).
- **PsychoScript** (`anomalyco/psychoscript`) — MIT License.
- **ghostty-vt** / **Ghostty** (`ghostty-vt`, `ghostty-vt-sys`) — Apache-2.0 / MIT crate wrapping MIT-licensed Ghostty terminal emulation.
- **option-ext** (transitive dependency in `Cargo.lock`) — MPL-2.0 (<https://www.mozilla.org/en-US/MPL/2.0/>).
- **webpki-roots** / **webpki-root-certs** (transitive dependencies in `Cargo.lock`) — CDLA-Permissive-2.0.
- All remaining crates in `Cargo.lock` are licensed under permissive open-source licenses (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, Unlicense/0BSD/CC0).

## Trademarks & Provider Marks

Provider names and vector marks referenced in the UI (including **T3 Code**, **Claude / Anthropic**, **OpenAI / Codex**, and **Antigravity / Google**) belong to their respective trademark owners and are used solely to identify supported servers and model providers.
