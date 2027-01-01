# WPE WebDriver

`--browser wpe` adds local WPE WebDriver automation in `src/wpe.rs`. See [WPE WebDriver operation](../wiki/systems/wpe-webdriver.md) for implementation details.

## What it must do

- [x] Require `--port`; connect only to `127.0.0.1:<port>` using W3C WebDriver.
- [x] Require an absolute existing `BROWSER_CLI_WPE_BINARY` and request WPE with `--automation`.
- [x] Require a named `--session` or `BROWSER_CLI_SESSION`; keep each name bound to its own WebDriver session and serialize commands for that name.
- [x] When the driver reports `invalid session id`, `open` replaces the stored session. Other commands remove the record and tell the user to run `open`.
- [x] Require `--tab <handle>` when a named session has multiple window handles; reject handles outside that session.
- [x] `broker-unlock` and `broker-fill` require an existing named session. Select its window and top frame under the session lock. Use the [Secrets Broker](secrets-broker.md) scope rules. Send only scope and stored session ID for fill. Do not accept credentials, select another session, or submit.
- [x] `globalcomix-web-next` sets only the non-secret `web_next=1` cookie at `/` from `https://globalcomix.com/favicon.ico`. Accept no cookie data from the caller.
- [x] `screenshot` saves the current viewport in PNG or JPEG. Reject full-page, element and annotated capture.
- [x] Support navigation, URL/title/text, CSS click/fill/type, active-element key press, selector/millisecond wait, `wait --visible` until at least one match is displayed, interactive DOM label snapshot, and session close.
- [x] Before native CSS click/fill/type, require exactly one match in the selected window. Multiple matches, invalid CSS, and unsupported probe responses fail without dispatch.
- [x] Within a 1.5-second readiness budget, require a displayed, enabled target with two consecutive matching bounds samples for the same element and a center that receives pointer events. A wholly offscreen target can be scrolled into view before sampling again.
- [x] Fill/type require a writable text input, textarea, or content-editable element. Reject read-only and unsupported targets before native clear or send keys. Click, clear, and send keys are not replayed after dispatch.
- [x] Label snapshot output as an interactive DOM label list, not a full accessibility tree; `--compact` uses compact JSON formatting.
- [x] Return explicit unsupported-command errors without CDP fallback.
- [x] Exercise W3C session capabilities, navigation, native element actions, and explicit window selection with a simulated loopback driver.
- [x] Verify separate named-session files, driver-port binding, and blocking lock acquisition for competing commands.
- [x] Verify the CLI requires an explicit WPE port and rejects unsupported commands without CDP fallback.

## How it works

- [WPE WebDriver operation](../wiki/systems/wpe-webdriver.md)

## Implementation inventory

- `src/main.rs` — backend and explicit WPE port selection.
- `src/wpe.rs` — W3C transport, named-session isolation, and supported commands.

## Tests asserting this spec

- `src/wpe/tests.rs` — synthetic WebDriver and broker fixtures check the top-frame command, scope and session ID, and rejection of an HTTP origin before fill.

- `src/wpe/tests.rs` — loopback HTTP fixtures check session capabilities, navigation, URL/title/text getters, fill/type/click/press endpoints, and window selection; local tests check session-file separation, driver-port binding, command locking, wrong-handle rejection, and compact snapshot serialization.
- `src/wpe/tests.rs` — added loopback fixtures for unique selection, invalid CSS, blocked and delayed readiness, read-only and unsupported text targets, native action success, and no replay after native failure. These fixtures simulate script replies. A separate private WPEWebDriver check on 2026-12-14 used the installed desktop browser, filled `Sample`, clicked Save and read `Sample` from the page output.
- `tests/wpe_actions.py` — run with the same `--scripts`, `--app` and `--binary` arguments as [the private seat probe](../../README.md#private-test-seats). It starts a private WPEWebDriver, checks the visible Save result and verifies rejected actions leave the page unchanged.
- `tests/cli.rs` — command-process tests check explicit WPE port selection and unsupported-command failure before driver connection.

## Known gaps (current cycle)

- [x] VERIFIED on 2026-12-14 with private WPEWebDriver and `BLOCKED_PAGE` in `tests/daemon_page.py`: ambiguous and read-only fills plus disabled and covered clicks all exited nonzero. The page reported `Values: fixed,first,second; Clicks: none`.

## Out of scope

- Chromium automation changes, CDP features, accessibility-tree snapshots, full-page, element and annotated screenshots, user-supplied JavaScript evaluation, tab management, URL/load-state waits, and remote/non-loopback drivers.
