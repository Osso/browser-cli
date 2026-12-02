# Shared Browser CLI

`--browser shared` sends the supported page commands to the current user's shared-browser daemon. See [shared-browser transport](../wiki/systems/shared-browser.md) for implementation details.

## What it must do

- [x] Require an explicit numeric `--tab <id>` and reject `--session`; never discover a tab or use Chromium as a fallback.
- [x] Connect only to `$XDG_RUNTIME_DIR/browser/shared-tab.sock`; require an absolute `XDG_RUNTIME_DIR`.
- [x] Exchange one newline-delimited JSON request and response using `{tab,command,argument}` and `{ok,result}` or `{ok,error}`.
- [x] Bound socket I/O by time, 16 KiB requests, and 1 MiB replies; mask daemon error details.
- [x] Support `open https://…` and `open http://localhost…` (parsed exact host, without URL credentials), `get url`, `get title`, `get text [selector]`, `click <selector>`, `press <key>`, and `snapshot --interactive --compact`.
- [x] Support only `fill 'input[type=email]' <email>`; send the bounded identifier as `email` and never print it or expose daemon error details.
- [x] Return an explicit error for commands or snapshot options outside this supported set.
- [x] Leave tab authorization and protection decisions to the daemon.
- [x] Use no Secrets Broker or credential handling in this backend.
- [x] Send an empty snapshot argument; verify protocol requests and masked daemon errors over a real temporary Unix socket.

## How it works

- [Shared-browser transport](../wiki/systems/shared-browser.md)

## Implementation inventory

- `src/main.rs` — explicit backend and tab requirements.
- `src/shared.rs` — socket protocol, bounded I/O, command mapping, and transport tests.
- `tests/cli.rs` — backend selection and unsupported-command tests.

## Tests asserting this spec

- `src/shared.rs` — temporary Unix socket checks protocol fields, response handling, daemon errors, and runtime directory validation.
- `tests/cli.rs` — process tests check required explicit tab, session rejection, and no fallback for unsupported commands.

## Known gaps (current cycle)

- None.

## Out of scope

- Daemon implementation, tab lookup or authorization, additional browser commands, credential handling, Chromium discovery, and fallback behavior.
