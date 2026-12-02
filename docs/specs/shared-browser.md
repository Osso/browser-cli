# Shared Browser CLI

`--browser shared` sends the supported page commands to the current user's shared-browser daemon. See [shared-browser transport](../wiki/systems/shared-browser.md) for implementation details.

## What it must do

- [x] `tabs list` works without `--tab`; page commands accept a numeric `--tab <id>` or a shared-only `--session` binding. Never discover a target implicitly or use Chromium as a fallback.
- [x] Connect only to `$XDG_RUNTIME_DIR/browser/shared-tab.sock`; require an absolute `XDG_RUNTIME_DIR`.
- [x] Exchange one newline-delimited JSON request and response using `{tab,command,argument}` with optional expected `instance`, and `{ok,result}` or `{ok,error}`. `tabs list` sends `tab=0`, `command=list`, and an empty argument; its result is a JSON array.
- [x] Bound socket I/O by time, 16 KiB requests, and 1 MiB replies; mask daemon error details.
- [x] Support `open https://…` and `open http://localhost…` (parsed exact host, without URL credentials), `get url`, `get title`, `get text [selector]`, `click <selector>`, `press <key>`, and `snapshot --interactive --compact`.
- [x] Support `fill <selector> <text>` and `type <selector> <text>`; encode `[selector,text]` as a JSON string in `argument` and never print either value.
- [x] Return an explicit error for commands or snapshot options outside this supported set.
- [x] List JSON uses string `id`, `title`, `url`, and `selected`; human output uses zero-based indexes and shows ID, title, and URL.
- [x] `tabs switch INDEX` requires `--session`, uses zero-based indexes, binds without GUI focus changes, and keeps shared-session bindings separate from Chromium bindings. Every session-target command sends its expected daemon `instance`.
- [x] Leave tab authorization and protection decisions to the daemon.
- [x] Do not print fill/type arguments or daemon result text for these commands.
- [x] Send an empty snapshot argument and mask daemon errors over a real temporary Unix socket.

## How it works

- [Shared-browser transport](../wiki/systems/shared-browser.md)

## Implementation inventory

- `src/main.rs` — explicit backend and tab requirements.
- `src/shared.rs` — socket protocol, shared tab listing/selection, session bindings, bounded I/O, command mapping, and transport tests.
- `tests/cli.rs` — backend selection, shared tab selection, and unsupported-command tests.

## Tests asserting this spec

- `src/shared.rs` — temporary Unix socket checks list protocol fields, JSON array handling, and runtime directory validation.
- `tests/cli.rs` — process tests check selector requirements, shared listing and switching, fill/type argument encoding and output privacy, and no fallback for unsupported commands.

## Known gaps (current cycle)

- [ ] File attachment and trust-level behavior are not verified for this CLI backend.

## Out of scope

- Daemon implementation, tab lookup or authorization, additional browser commands, credential handling, Chromium discovery, and fallback behavior.
