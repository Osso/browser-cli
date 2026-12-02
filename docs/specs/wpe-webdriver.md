# WPE WebDriver

`--browser wpe` adds local WPE WebDriver automation in `src/wpe.rs`. See [WPE WebDriver operation](../wiki/systems/wpe-webdriver.md) for implementation details.

## What it must do

- [x] Require `--port`; connect only to `127.0.0.1:<port>` using W3C WebDriver.
- [x] Require an absolute existing `BROWSER_CLI_WPE_BINARY` and request WPE with `--automation`.
- [x] Require a named `--session` or `BROWSER_CLI_SESSION`; keep each name bound to its own WebDriver session and serialize commands for that name.
- [x] Require `--tab <handle>` when a named session has multiple window handles; reject handles outside that session.
- [x] Support navigation, URL/title/text, CSS click/fill/type, active-element key press, selector/millisecond wait, interactive DOM label snapshot, and session close.
- [x] Label snapshot output as an interactive DOM label list, not a full accessibility tree; `--compact` uses compact JSON formatting.
- [x] Return explicit unsupported-command errors without CDP fallback.
- [x] Exercise W3C session capabilities, navigation, native element actions, and explicit window selection with a simulated loopback driver.
- [x] Verify separate named-session files, driver-port binding, and blocking lock acquisition for competing commands.
- [x] Verify the CLI requires an explicit WPE port and rejects unsupported commands without CDP fallback.

## How it works

- [WPE WebDriver operation](../wiki/systems/wpe-webdriver.md)

## Implementation inventory

- `src/main.rs` — backend and explicit WPE port selection.
- `src/wpe.rs` — W3C transport, named-session isolation, supported commands, and simulated-driver tests.

## Tests asserting this spec

- `src/wpe.rs` — loopback HTTP fixtures check session capabilities, navigation, URL/title/text getters, fill/type/click/press endpoints, and window selection; local tests check session-file separation, driver-port binding, command locking, wrong-handle rejection, and compact snapshot serialization.
- `tests/cli.rs` — command-process tests check explicit WPE port selection and unsupported-command failure before driver connection.

## Known gaps (current cycle)

- None.

## Out of scope

- Chromium automation changes, CDP features, accessibility-tree snapshots, broker integration, screenshots, JavaScript evaluation, tab management, URL/load-state waits, and remote/non-loopback drivers.
