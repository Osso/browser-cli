# browser-cli

Rust CLI for browser automation. Backends: the Browser daemons (`--browser browser`, the compiled default, and `--browser agent`), Chromium CDP (`--browser chromium`) and WPE WebDriver (`--browser wpe`). Backend selection, signing and attach rules are in `README.md` and `docs/specs/agent-automation.md`.

## Structure

```
src/
  main.rs         - CLI arguments, backend selection and command dispatch
  shared.rs       - Browser/Agent daemon socket client (one signed request per command)
  shared/signing.rs - per-request token from `pi server capability sign --verifier browser`
  capabilities.rs - capabilities output per backend
  broker.rs       - credential-free Secrets Broker socket client
  cdp.rs          - CDP target discovery and browser interaction
  commands.rs     - direct browser command handlers (commands/action.* for actions)
  snapshot.rs, controls.rs, find.rs - snapshots, control refs, semantic find
  wait.rs, runtime.rs, failures.rs, screenshot.rs - waits, console/exceptions, failed requests, screenshots
  tab_target.rs   - --tab/--session selection and session-to-tab store
  secret_file.rs, secret_file.js - save-secret: private output file, Chromium read
  wpe.rs          - local W3C WebDriver transport and named WPE sessions
```

## Browser daemons

- Every `browser`/`agent` request carries a single-use Pi capability token. The CLI never holds a key; never put a token in argv, env, logs or output. Pi signs only when the session's browser-use flag is on (remote sessions also need a per-origin grant).
- `attach` sends absolute paths; the daemon reads them in its own host file view. No picker, never submit the form.
- Daemon errors are relayed verbatim. Never fall back to Chromium or to another tab.

Broker integration is deliberately credential-free: browser-cli sends only a named scope and active CDP target ID to Secrets Broker.

## Chromium CDP

- Connects to Chrome via CDP HTTP endpoint (`/json`) to discover targets
- Auto-start launches no startup URL and refuses a `--user-data-dir` profile that a running Chromium browser process already uses; a second launch would only forward to the live browser, open a tab, and never enable the debug port
- Uses WebSocket for CDP commands (tokio-tungstenite)
- `CdpConnection` struct manages WebSocket and message IDs
- Commands use CSS selectors for element targeting
- `click` rejects zero-size targets and dispatches real CDP pointer events; do not replace it with DOM `.click()` for custom controls
- Screenshots output JPEG quality 15

## WPE WebDriver

- `--browser wpe` connects only to `127.0.0.1:<--port>`; `--port` and absolute `BROWSER_CLI_WPE_BINARY` are required.
- WPE uses independent persisted W3C sessions by name, passes `--automation` to the release browser, and requires `--tab` when a session has multiple window handles.
- WPE command support and tested coverage live in `docs/specs/wpe-webdriver.md`; unsupported commands never fall back to CDP.

## Tab selection

- Page commands resolve their tab only through `cdp::selected_target` / `connect_selected`. Never add an active-tab or first-tab fallback; missing selection must fail.
- New tabs are created with `Target.createTarget {background: true}` on the browser-level connection so other agents' focus is untouched.
- Only `open` (`cdp::open_url`) creates a session's tab, directly at the URL via `Target.createTarget`; `selected_target` never creates tabs and fails for a session without a live tab.
- Only `open` with `--session` auto-starts Chromium. It closes the launch's own start page (`START_PAGE_URLS`) only after the session tab exists, so the window never loses its last tab. Tests must not call it on a port without a browser: it launches Chromium with the real profile. Use `fake_cdp::FakeChrome` for tab lifecycle tests.

## CDP Communication

```rust
CdpConnection::connect(ws_url)  // Connect to target's WebSocket
cdp.send(method, params)        // Send CDP command, await response
cdp.eval(expression)            // Shorthand for Runtime.evaluate
```

Key CDP methods used:
- `Page.navigate`, `Page.goBack`, `Page.goForward`, `Page.reload`, `Page.close`
- `Page.captureScreenshot`
- `Runtime.evaluate` (for DOM inspection and value injection)
- `Input.dispatchMouseEvent` (for real pointer movement and clicks; see `docs/specs/pointer-movement.md`)
- `Input.dispatchKeyEvent`
- `Target.createTarget`, `Target.closeTarget`, `Target.activateTarget`

## Secrets Broker integration

- Socket/protocol transport belongs to published `secrets-broker-client` v0.3.0, pinned by exact git revision `9439cfa62098a6213daa466f69449bc8a99805fc`.
- `broker.rs` retains exact-host scope mapping and delegates transport to the shared client; `main.rs` retains CDP active-target discovery and passes only scope plus target ID.
- `broker-unlock --scope SCOPE` requests optional human approval through authd. `--current-origin` resolves the active tab's exact HTTPS hostname through `$XDG_CONFIG_HOME/browser-cli/credential-scopes.json` or `~/.config/browser-cli/credential-scopes.json`.
- The mapping file is a mode-`0600`, current-user-owned regular JSON file from lowercase exact hostname to broker scope. Never add credentials, wildcards, suffix matching, symlinks, or permissive modes.
- When `--scope` and `--current-origin` are combined, require exact equality. Fail closed for missing, malformed, insecure, unmapped, symlinked, non-regular, foreign-owned, or permissive modes.
- `broker-fill` first requests the fill. An already-authorized request skips unlock. On `Locked`, request approval once for the resolved exact scope and retry the fill exactly once. Approval denial, approval unavailability, or a second `Locked` response fails closed; never retry approval or fill again.
- The broker verifies the exact registered origin, fills approved selectors through CDP, and returns only filled-count metadata.
- Browser-cli never opens the credential store, accepts credential values for this path, or submits the form during broker fill. The operator clicks submit; MFA and CAPTCHA remain user-driven.


## Deployment

`./deploy.sh` builds the release binary, installs `$HOME/.cargo/bin/browser-cli`, and verifies the installed hash matches the build artifact. On agent-server, set `BROWSER_CLI_INSTALL_DIR=/home/osso/.local/bin`.

## Adding a new command

1. Add variant to `Command` enum with clap attributes
2. Add match arm in `main()` function
3. Use `CdpConnection::send()` for CDP methods or `cdp.eval()` for JS execution
4. For `browser`/`agent`, send it through `shared.rs` and map its daemon operation in `capabilities.rs` (listed only when the daemon advertises it)

## Prerequisites

`--browser chromium` needs Chrome with `--remote-debugging-port=9222`. `browser`/`agent` need the Browser daemon socket under `$XDG_RUNTIME_DIR` and a Pi session with browser use on.

## Build

```bash
cargo build --release
```
