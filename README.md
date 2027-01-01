# browser-cli

By default, `browser-cli` controls Agent tabs in the running [full browser](#shared-browser-daemon). It also supports the standalone agent daemon, Chromium CDP and WPE WebDriver. It does not require Node.js or Playwright.

See the [agent automation roadmap](docs/specs/agent-automation.md) for planned changes and their acceptance tests. The commands below describe current behavior.

## Installation

`./deploy.sh` builds the locked release and verifies the installed hash. It installs to `/usr/local/bin`. Before moving an existing installation, update external callers and form-broker consumer registrations that still use the old path.

Older release binaries still use the previous proxy key location.

## Chromium prerequisites (`--browser chromium` only)

With `--browser chromium`, the CLI connects to an existing instance with remote debugging enabled. If none is listening, `open` with `--session` starts Chromium. To start it manually:

```bash
google-chrome-stable --remote-debugging-port=9222
```

Chromium serves one browser process per profile and routes a second launch to
the live browser, which opens a tab and never enables the requested debugging
port. When `browser-cli` finds a Chromium process that already uses the target
profile, it reports the process and exits instead of launching:

```
Error: Chromium already runs with profile /home/osso/.config/chromium (pid 4242)
without remote debugging on port 9222. Close it and retry, or start it with
--remote-debugging-port=9222.
```

When `browser-cli` starts a browser itself, it uses
`/home/osso/.config/chromium` when `--user-data-dir` is omitted. Use the global
`--user-data-dir PATH` option to select another profile:

```bash
browser-cli --browser chromium --session research --user-data-dir ~/.local/share/browser-cli/profile open https://example.com
```

Remote debugging exposes the connected profile's authenticated browser state
to automation. Before asking `browser-cli` to auto-start a browser with a
profile, fully close every Chromium process using that profile; concurrent
access can corrupt or lock it, and auto-start refuses that launch.

When `browser-cli` starts Chrome itself, it uses native Chromium Wayland when
`WAYLAND_DISPLAY` is non-empty. If desktop variables are missing (for example,
a restarted agent process), it discovers an active `wayland-*` socket under
`XDG_RUNTIME_DIR` or `/run/user/<uid>` and supplies the required environment to
Chromium. It also restores `DBUS_SESSION_BUS_ADDRESS` from the runtime bus when
the launching process lacks desktop-session variables, allowing Chromium to
reach keyring and native desktop integrations. An explicit non-empty
`WAYLAND_DISPLAY` takes precedence. Otherwise, a non-empty `DISPLAY` preserves
X11 behavior and disables socket discovery.

## WPE WebDriver

Select WPE explicitly. WPE requires a local W3C WebDriver port, a release browser binary, and a named session. The WPE path never starts or attaches Chromium and never falls back to CDP.

```bash
export BROWSER_CLI_WPE_BINARY=/absolute/path/to/wpe-browser
browser-cli --browser wpe --port 4444 --session research open https://example.com
browser-cli --browser wpe --port 4444 --session research get title
browser-cli --browser wpe --port 4444 --session research snapshot --interactive --compact
browser-cli --browser wpe --port 4444 --session research close
```

The named session is an independent persistent WebDriver session. A WPE session with multiple window handles requires an explicit `--tab <handle>`; browser-cli rejects a handle that does not belong to that named session. After opening `https://globalcomix.com/favicon.ico`, the GlobalComix monitor uses `globalcomix-web-next` to set `web_next=1` at `/` before opening the home page. WPE supports viewport screenshots, navigation, URL/title/text, CSS click/fill/type, key press, selector, `--visible` or millisecond wait, interactive DOM labels, broker unlock/fill, and close. `broker-fill` selects the top frame and prints only the field count. It needs a WebDriver scope registered for that driver in Secrets Broker. The snapshot is **not** a full accessibility tree. Unsupported commands return an error and do not use CDP. See [the WPE contract](docs/specs/wpe-webdriver.md) and [operation details](docs/wiki/systems/wpe-webdriver.md), including simulated-driver coverage.

## Private test seats

`--session` isolates a tab, **not a signed-out profile**. Do not infer guest status from a new session. For an isolated check, launch the installed browser on a fresh headless `Seat` from the browser project's `scripts/seat.py`. Keep its private runtime, data, state, configuration and cache; pass that runtime and state to each CLI command. Verify the site's signed-out state before a guest workflow. Never change a shared profile to perform that check.

Use `scripts/` from the `Osso/browser` revision that matches the installed build. Keep `src/browser/style.rs` from that revision in the same source tree. Do not use the obsolete Syncthing browser checkout on aso. On aso, this synthetic probe runs two disposable full-browser seats on the same loopback origin. It checks image completion and natural dimensions, writes a storage marker on the first seat only and verifies absence on the second:

```text
/usr/bin/python -B tests/private_seat.py --dimensions --browser browser --scripts /path/to/matching/browser/scripts --binary /usr/local/bin/browser-cli --app /home/osso/.local/libexec/browser/bin/browser
```

Each seat pins a dummy Pi key in its own profile, and the CLI signs with a stand-in `pi` (`tests/dummy_signer.py`); the real Pi key is never used. The seat test interpreter needs `cryptography`; agent-server's system Python lacks it, so use a venv with `--system-site-packages` plus `cryptography` there. `tests/daemon_signing_seat.py --browser browser|agent` (same `--scripts`, `--binary` and `--app`) checks [signed operations](#signed-daemon-operations) and attach by path.

Use `--diagnostics-only` for HTTP, network, TLS and viewport image checks in disposable tabs. It also checks the initial console and exceptions if the daemon advertises both queries. The TLS fixture requires OpenSSL. Omit both flags for the private daemon acceptance suite. The screenshot tests use ImageMagick to check pixels. On agent-server use `--browser agent`, `--scripts /path/to/matching/browser/scripts`, `--binary /home/osso/.local/bin/browser-cli` and `--app /home/osso/.local/libexec/browser-agent/bin/browser`. The image probe requires `eval`, which is not available through `--browser agent`.

## Backend capabilities

`browser-cli --json capabilities` reports `backend` and `commands` without opening a tab. For `browser` and `agent`, this queries the running daemon. An older daemon without discovery returns an error. For `chromium` and `wpe` the list describes CLI driver support, not browser availability. A listed command can still require a selected tab, a configured client key, or permission. Both verified daemons advertise `snapshot_refs` and support `snapshot -ic` references, row context and states, role/name selectors, `--scope`, same-document `--diff`, reference clicks and fills, and `find`. Stale references fail; a diff in another tab or after navigation fails. Both verified daemons advertise and support `select` by option value, `check`, `uncheck`, `hover` and directional `scroll`. Reference clicks reach controls in iframes and open shadow roots; snapshots identify the frame or host. Daemon tabs are hidden views: scrolling changes position but fires no `scroll` events, so scroll-driven lazy loading does not trigger. Check `get text` or page state, not listeners. Both verified daemons advertise and support `screenshot --element @ref`, which crops to the element's viewport pixels, and `screenshot --annotate`, which draws a red outline and an exact `@ref` label on each fully visible control in a copy of the image. Annotation does not change the page or the next plain capture. Daemon `snapshot -ic --scope`, `snapshot -ic --diff` and `find` require `snapshot_refs`; without it, the CLI fails before requesting a snapshot. Plain `snapshot -ic` does not require references.

## Shared browser daemon

Use `--browser browser` or `--browser agent` to send commands over the current user's Unix socket. `--browser browser` connects to `$XDG_RUNTIME_DIR/browser/shared-tab.sock` (the full browser). `--browser agent` uses the same protocol on `$XDG_RUNTIME_DIR/browser-agent/shared-tab.sock` (the agent build, where every regular tab is a CLI target). Both backends require an absolute `XDG_RUNTIME_DIR` and never fall back to Chromium.

Backend precedence is `--browser` > `$BROWSER_CLI_BROWSER` > `~/.config/environment.d/70-browser-cli.conf` > compiled default `browser` (used when the file is absent and neither flag nor env is set). The file must contain a single plain `BROWSER_CLI_BROWSER=browser` assignment (replace `browser` with the backend name); it is not shell-parsed. Valid values are `browser`, `chromium`, `wpe`, and `agent`; the flag, environment variable and config file all reject the old name `shared`. Without a `--browser` or `$BROWSER_CLI_BROWSER` override, a malformed or unreadable config file is an error. Invalid backend values fail before a connection. Bare `browser-cli` with no env and no config therefore selects the same `browser` daemon as explicit `--browser browser`; select Chromium explicitly with `--browser chromium` for CDP work.

`tabs list` and `tabs new [URL]` need no selector. `tabs new` opens a blank tab if you omit the URL. It rejects `--tab`. With `--session KEY`, it binds the key to the new tab. `close` and `tabs close` both request closure of the selected tab. They require daemon `close` support. On both verified daemons, `--session KEY close` removes only that session's tab; later commands and a second close fail without falling back to another tab. Closing a background session tab keeps the user's focus and active tab.

Page commands need a numeric `--tab <id>` or a session binding created with `open`, `tabs new`, or `tabs switch`. `browser` and `agent` store session bindings separately from Chromium and from each other (`$XDG_STATE_HOME/browser-cli/shared-sessions` and `$XDG_STATE_HOME/browser-cli/agent-sessions` — the `shared-sessions` directory name is preserved). Bindings store `<id>:<instance>` to prevent stale selections after a daemon restart.

When `open <url>` runs with `--session KEY` (or `$BROWSER_CLI_SESSION`) and no live binding exists (unbound, closed tab, or changed daemon instance), it creates a new tab with the normalized URL, binds the session to it, and prints the opened URL. When a live binding exists, `open <url>` navigates the bound tab. `open` without `--tab` or `--session` stays an error.

```bash
browser-cli tabs list
browser-cli --json tabs list
browser-cli --json tabs new https://example.com
browser-cli --session research open example.com
browser-cli --session research open http://example.com
browser-cli --tab 9 get url
browser-cli --session research tabs switch 9   # tab ID from `tabs list`
browser-cli --session research --json get title
browser-cli --tab 9 get text '#headline'
browser-cli --tab 9 get count '.item'
browser-cli --tab 9 click '#continue'
browser-cli --tab 9 fill 'input[type=email]' reader@example.com
browser-cli --tab 9 press Enter
browser-cli --tab 9 back
browser-cli --tab 9 forward
browser-cli --tab 9 reload
browser-cli --tab 9 wait 500
browser-cli --tab 9 wait '#ready'
browser-cli --tab 9 screenshot /tmp/claude/screenshot.jpg
browser-cli --tab 9 snapshot --interactive --compact
browser-cli --browser browser --tab 9 eval 'document.title'
browser-cli --browser browser --tab 9 eval "performance.getEntriesByType('resource').map(r => [r.name, r.responseStatus, r.duration])"
```

`--json tabs new [URL]` returns one object with a numeric `id`, `title`, `url`, `loaded`, and `instance`. Both `tabs new` and `open` add `https://` to a host without a scheme and accept explicit HTTP URLs. `--json get title` and `--json get url` return the same field objects as Chromium. Fill and type send `[selector,text]` as a JSON string and do not echo either value. `screenshot` requests a PNG and writes JPEG quality 15 by default. Set `--format png` for lossless output or `--quality 1..100` for JPEG. Daemons reject `--full`; element capture and annotations require their corresponding capabilities. `wait <ms>` sleeps locally; `wait <selector>` checks attachment, even for hidden elements. Other [wait conditions](#wait) require the daemon's `wait_state` command and fail on an older daemon. `back`, `forward`, and `reload` map directly to the daemon's `back`, `forward`, and `reload` requests.

On `--browser browser`, `eval` runs JavaScript in a separate WebKit world on the selected Agent tab. It shares the DOM, but not page-script globals. Do not rely on `window` properties between calls. The command serializes the immediate result without waiting for a Promise. For example, `Promise.resolve(5)` prints `{}`. Results print as JSON; use `--json` for compact output. The page determines which resource timing details are available.

**Action safety:** On both daemons, [P0 checks](docs/specs/agent-automation.md#p0--trust-actions-and-waits) with Browser `0daf2e6` rejected disabled and covered clicks, read-only fills and fills with duplicate selectors without changing the page. The aso Browser also refused a moving target and an ambiguous click; the Agent was not tested for these. Verify the page result after an action.

**Compatibility status:** The normal browser and installed CLI have been tested together for tab discovery, direct ID access, session switching, reading URL/title/text, and filling and clicking on a background page. Live-browser compatibility is checked by the browser repository's scripts. CLI fake-socket tests cover `--browser agent` socket selection, `$BROWSER_CLI_BROWSER`, isolated `browser`/`agent` session bindings, tab creation (`tabs new` and `open` auto-create/rebind), `screenshot`, `back`, `forward`, `reload`, `get count`, `wait`, `snapshot --interactive --compact`, and (for `--browser browser` only) `eval`. `snapshot --interactive --compact` currently returns DOM control labels and selectors, not the standard accessibility snapshot. `runtime console` and `runtime exceptions` require a daemon with [current-document event capture](docs/specs/runtime-events.md). Use `--json` to get the array and source locations. An older daemon reports an error, not an empty capture. `--reload` and `--wait-ms` are Chromium-only. Secrets Broker integration requires Chromium or a registered WebDriver endpoint. These are gaps relative to [the existing browser-cli commands](src/commands.rs), not a different command contract.

### Keys, opened tabs, field reads and downloads

These need a daemon that lists them in `capabilities`. See [the contract and limits](docs/specs/daemon-page-commands.md).

```bash
browser-cli --session research press Control+a             # also Shift+Tab, Alt+Meta+k
browser-cli --session research --json click '#open'        # {"opened":[{"id":12,...}]}
browser-cli --tab 12 get title                             # act on the opened tab
browser-cli --session research get value '#country'
browser-cli --session research --json get attr '#a' href   # null if absent
browser-cli --session research get html '#summary'
browser-cli --session research save-secret '#new-key' --output key.txt  # new mode-600 file; not printed
browser-cli --session research fill '#volume' 8            # range slider
browser-cli --session research downloads --wait            # then --wait --after ID for the next one
browser-cli --session research screenshot --full --format png page.png
```

- `click` does not move the session to a tab that it opened. Close that tab with `--tab ID close`.
- Clipboard keys such as `Control+v` fail with `unsupported key`, because all tabs share the engine clipboard.
- Directly after `open`, reads (`get`, `snapshot -ic`, `find`, `screenshot`) wait up to about 15 s for the new document.
- `get value`, `get attr` and `get html` do not return passwords. This prevents accidental reads; `eval` can still read the page.
- `save-secret` prints only the character count and the path. It needs one non-empty match, and refuses password inputs and existing files. The file is on the CLI's host.
- Downloads go to the daemon user's XDG download directory, on the daemon's host. Existing files are never overwritten.

### Signed daemon operations

Every request to `--browser browser` or `--browser agent` is signed. For each request, the CLI runs `pi server capability sign --verifier browser` with four operation keys: `command`, `tab` (the request's tab ID, `0` for `list`, `new` and `capabilities`), `instance` (or `none`) and `argument` (lowercase hex SHA-256 of the exact argument text). Pi server identifies the calling session itself and signs only when that session has browser use enabled (a per-session flag, default off, separate from computer use). The token is valid once, for at most 60 seconds. It goes only into the request body, never into arguments, output or errors; the CLI holds no key. A process that no Pi session started gets no token and cannot use the daemons.

The daemon checks each token against the Pi server key the user pinned: `$XDG_CONFIG_HOME/browser/signed-picker-pin.txt` for the desktop Browser (about:config → Certificates → Review Pi server key; compare with `pi server key fingerprint`), `$XDG_CONFIG_HOME/browser-agent/signed-picker-pin.txt` for the Agent (written by its deploy). Without a pin, every command fails with `unavailable`. Daemon errors print verbatim as `Error: Browser <command>: <reason>`, for example `capability required`, `operation mismatch` or `capability nonce already used`. A refused signature prints `Error: Browser operation was not signed: <pi server reason>`. `enpass-fill` keeps its fixed outcomes.

`attach <selector> <file>...` sends absolute paths; a relative path is resolved against the CLI's working directory. The daemon reads the files itself, as its own user in the host's file view (on agent-server, `osso` in the host mount namespace), so the paths must name the same file there. Project sandboxes have their own `/tmp` and `/home/osso/<project>` views; their paths are not translated. Each must be a regular file; at most 16 files and 16 MiB in total, and one file for a single-file field. The page receives each file's base name. The daemon dispatches `input` and `change` and never submits the form. There is no picker and no manual selection.

### Enpass login fill

```bash
browser-cli --browser browser --tab 9 enpass-fill --origin https://example.com --username account@example.com
browser-cli --browser browser --session research enpass-fill --origin https://example.com --username account@example.com
```

This explicit action requests an Enpass login fill for the selected tab, exact serialized origin, and exact account username. Pass an HTTPS origin without a trailing slash, path, credentials, query, or fragment; HTTP is allowed only for `localhost` (including a port). The interactive request has a 70-second deadline. The CLI receives no password and prints only fixed confirmation or a sanitized failure, which names the cause and the next step. On the first page of a login in two steps it fills only the username; run it again when the password field shows. The browser performs document binding and confirms actual DOM filling. This command does not submit forms, replace Secrets Broker commands, or use ordinary page fill. Chromium and WPE reject it before any browser connection. See [the Enpass fill contract](docs/specs/enpass-fill.md).

When several items match the origin and username, add `--item UUID` with the canonical (lowercase, hyphenated) Enpass item UUID. The origin and username stay required, and the browser daemon must support the `item` field.

For the second sign-in step, `enpass-second-step` takes the same options and requests the one-time code of the same account. It fills the code field and does not submit the form; the CLI never receives the code. It does not support backup codes. For a passkey, click the passkey button of the page.

### JavaScript dialogs

```bash
browser-cli --browser agent --session research --json dialog
browser-cli --browser agent --session research dialog accept 5f0c2a4e-8b1d-4c3a-9e7f-2d6b1a0c9e11
browser-cli --browser agent --session research dialog dismiss 5f0c2a4e-8b1d-4c3a-9e7f-2d6b1a0c9e11
browser-cli --browser agent --session research dialog answer 5f0c2a4e-8b1d-4c3a-9e7f-2d6b1a0c9e11 'reply text'
```

`dialog` (or `dialog show`) reads the open `alert`, `confirm` or `prompt` of the selected tab. `--json` prints bare `null` or `{"id":"UUID","type":"alert|confirm|prompt","text":"...","origin":"https://..."}`; without `--json` the CLI prints `No open dialog` or the type, ID and origin, then the text. `origin` is the committed top-level origin of the tab, not proof of the calling frame. A reply names the dialog ID: `accept` presses OK (a prompt returns its default text), `dismiss` presses Cancel, and `answer` sends prompt text, which can be empty. The daemon rejects a stale ID; the CLI prints its error and never retries or resubmits. The daemon checks that the calling Pi session created the Agent tab. Open a fresh tab after a daemon restart. Ordinary tabs and Enpass are excluded. Inspection uses `dialog`; replies use `dialog_reply`. Chromium and WPE reject `dialog` before any browser connection. See [the dialog contract](docs/specs/page-dialogs.md).

## Secrets Broker integration

`browser-cli` uses the pinned `secrets-broker-client` crate, for socket framing and protocol transport. It never opens the credential store or accepts credential values as arguments. The broker service listens on `/run/secrets-broker/broker.sock` by default.

```bash
browser-cli --browser chromium broker-unlock --scope browser:citi
browser-cli --browser chromium broker-fill --scope browser:citi
```

`broker-fill` uses the selected Chromium target or the top frame of the selected named WebDriver session. With `--current-origin`, create a mode-`0600` `credential-scopes.json` mapping exact lowercase HTTPS hostnames to broker scopes; it never contains credentials:

```json
{
  "online.citi.com": "browser:citi"
}
```

```bash
browser-cli --browser chromium broker-unlock --current-origin
browser-cli --browser chromium broker-fill --current-origin
```

`$XDG_CONFIG_HOME/browser-cli/credential-scopes.json` takes precedence when `XDG_CONFIG_HOME` is set. Use `--scope-config PATH` to select another mapping file. Supplying both `--current-origin` and `--scope` requires an exact match. Unmapped hosts, insecure URLs, symlinks, non-regular files, files not owned by the current user, malformed mappings, and modes other than `0600` fail closed.

`broker-fill` sends only the resolved scope and either the CDP target ID or the stored WebDriver session ID through the shared client. If the broker is already authorized, it performs one fill request and does not unlock. If the broker replies `Locked`, browser-cli requests approval once for that exact resolved scope, then retries the fill exactly once. Approval denial, approval unavailability, and a second `Locked` response fail closed without another fill or unlock attempt. `broker-unlock` remains an optional explicit approval command.

The broker verifies the exact registered browser origin, fills registered selectors through the configured endpoint, and returns only filled-count metadata. Credentials never enter browser-cli output, arguments, or responses. Broker fill does not submit forms; the browser operator clicks the sign-in control, and MFA/CAPTCHA remain user-driven. Use `--socket PATH` only when the broker is deployed at a different socket path.

`click` resolves the target rectangle, rejects missing or zero-size elements, and dispatches `mouseMoved`, `mousePressed`, and `mouseReleased` through CDP at the element center. This supports custom controls such as browser-rendered listboxes that do not respond to DOM `.click()`.

Deploy this revision with:

```bash
./deploy.sh
```

The script builds the release binary, installs it at `/usr/local/bin/browser-cli`, and verifies the installed hash matches the build artifact.

## Verification

Feature/source commit `34b850125ba037d411f2e4abde330cda3706e6d2` was pushed to remote `master`; this evidence applies to that Chromium release only. Local `./run-tests.sh` passed `cargo fmt`, `cargo clippy -- -D warnings`, and 62 feature tests. Test-only commit `f9a177bc1494cd022d2def573c186daf4c60f56e` added external proof that optional `broker-unlock` remains available; that runner passed 63 tests. GitHub CI run `31033510969` passed. The deployed release was installed by `./deploy.sh`; installed and release SHA-256 is `a2bad6e754d3703e15f7a510f6309b1ae6e5b2e05d84d55133d421994361b0d3`. No `browser-cli` process remained after deployment.

Fresh terminal-principal smoke used PID `1478667`, start time `151617732`, and TTY `34816`. The first exact `browser:citi` fill returned `Locked`; browser-cli requested that exact leaf unlock once, approval/unlock was recorded, and one retry succeeded with only `Filled 2 credential fields` printed. No sign-in or submit occurred; the browser was navigated to `example.com` afterward to clear the form. The broker remained active as PID `3373670` with `NRestarts 0`.

## Chromium usage

### Tab selection (required)

Every page command acts on one explicit tab, so concurrent agents never drive each other's tabs. Without a selector, commands fail.

```bash
browser-cli --browser chromium --session <key> open https://example.com   # or BROWSER_CLI_SESSION=<key>
browser-cli --browser chromium --tab <targetId> get url                     # or BROWSER_CLI_TAB=<targetId>
```

- `--session` binds the key to its own background tab, stored in `$XDG_STATE_HOME/browser-cli/sessions` (default `~/.local/state/...`). Only `open` creates that tab, directly at the requested URL; it also replaces a tab that was closed. Every other page command on a session without a live tab fails with `session '<key>' has no tab; run 'open <url>' first` and creates nothing.
- Only `open` with `--session` auto-starts the browser. Other commands fail when no browser listens on the port. (Chromium backend only; the default `browser` daemon never auto-starts Chromium.) After the session tab exists, `open` closes the new-tab or blank start page that its own launch opened; restored and other tabs stay open.
- `--tab` names an existing CDP target ID (shown by `tabs list`); a closed tab fails instead of falling back.
- Explicit flags override the environment pair. `--tab` and `--session` together are rejected.
- Pi sets `BROWSER_CLI_SESSION=<sessionId>:<agentId>` for its browser-cli tool automatically.

### Navigation

```bash
browser-cli --browser chromium open <url>       # Navigate (aliases: goto, navigate)
browser-cli --browser chromium back             # Go back
browser-cli --browser chromium forward          # Go forward
browser-cli --browser chromium reload           # Reload page
browser-cli --browser chromium close            # Close selected tab (aliases: quit, exit)
```

`open` adds `https://` only when the URL names no scheme; `about:`, `data:`, `blob:`, `chrome:`, `javascript:` and `view-source:` URLs open as given. Chromium commands fail with `CDP <method> got no response within 60s` when Chrome never answers a request, instead of waiting forever. (The examples below use the explicit `chromium` backend; with the default `browser` backend the same commands go to the daemon tab selected with `--tab`/`--session`.)

### Interactions

```bash
browser-cli --browser chromium click <selector>           # Move the pointer like a hand, then click near the center; --direct skips the movement
browser-cli --browser chromium type <selector> <text>     # Append text to element
browser-cli --browser chromium fill <selector> <text>     # Clear and fill element
browser-cli --browser chromium attach <selector> <file>   # Attach file(s) to input[type=file]
browser-cli --browser chromium press <key>                # Press key (alias: key)
```

### Get information

```bash
browser-cli --browser chromium get title                  # Get page title
browser-cli --browser chromium get url                    # Get current URL
browser-cli --browser chromium get text [selector]        # Get element/page text
browser-cli --browser chromium get html <selector>        # Get innerHTML
browser-cli --browser chromium get value <selector>       # Get input value
browser-cli --browser chromium get attr <selector> <name> # Get attribute
browser-cli --browser chromium save-secret <selector> --output <file> # Save value or text; do not print it
browser-cli --browser chromium get count <selector>       # Count matching elements
```

### Tab management

```bash
browser-cli --browser chromium tabs list                  # List tabs with target IDs; * marks the selected tab
browser-cli --browser chromium tabs new [url]             # Open a background tab; with --session it becomes the session tab
browser-cli --browser chromium tabs close                 # Close the selected tab
browser-cli --browser chromium tabs switch <id>           # Rebind --session to that tab (never activates it)
```

### Screenshots

```bash
browser-cli --browser chromium screenshot                 # Save to /tmp/claude/screenshot.jpg
browser-cli --browser chromium screenshot path.jpg        # Save to path
browser-cli --browser chromium screenshot --full path.jpg # Full page
browser-cli --browser chromium screenshot --element '#preview' --format png preview.png
browser-cli --browser chromium screenshot --annotate --quality 90 controls.jpg
```

### Chromium interactive snapshots

`snapshot -ic` lists visible controls, their names and relevant states. `--json` returns an array. Plain `snapshot` still prints the accessibility tree. Pass the `@…` reference from a compact snapshot to `click`, `fill`, `type` or `attach`. It identifies the original element, not its position. Take a new snapshot after navigation or replacement. Use a CSS selector or `role=button[name=Save]` to select by exact name instead. The role and name lookup uses DOM labels, not a complete accessibility tree.

Use `snapshot -ic --scope '#form'` for a subtree. `snapshot -ic --diff` reports added (`+`), changed (`~`) and removed (`-`) controls since the last snapshot in that document and scope. Open shadow trees and same-origin frames are included; closed roots and cross-origin frames are not.

### Control actions

Use `select '#country' it-IT` for an exact option value, `check '#notify'` or `uncheck '#notify'` for a checkbox, `hover '#preview'` to move the pointer (`click` and `hover` use a [human-like movement](docs/specs/pointer-movement.md) unless you add `--direct`), and `scroll down 300` to scroll the viewport by CSS pixels. Directions are `up`, `down`, `left` and `right`. Chromium supports these commands; each daemon requires the corresponding protocol command. WPE WebDriver does not support them.

### Failed requests

`--json failed-requests` reads the current document's recorded failures on daemons that advertise it. Chromium instead monitors new main-document HTTP requests for 1500 ms, configurable with `--wait-ms`. It does not reload or recover events from before capture. Entries contain the method, URL without user information, query or fragment, and an HTTP status or `network`/`tls` error. A missing status with no transport error means the status was unavailable.

### Semantic search

`browser-cli --session research find "Shipping address"` ranks controls without clicking. It requires a reference-capable snapshot and a CLIProxyAPI client key in secrets-broker (`cli/browser-cli`). The [search client](docs/specs/semantic-find.md) sends the query and control descriptions, including row context, to `proxy/explore`. An external model may receive this text; it is not sanitized free text. Chromium and both verified daemons exclude nested field contents when deriving labels and row context, but descriptions can still contain private data. Selection state stays in local rows and can appear in results; it is not a separate proxy-bound field. Use only on pages whose descriptions may be shared. The CLI validates the returned positions and prints matching local rows. `--json` returns an array.

### Wait

```bash
browser-cli --browser chromium wait 2000                  # Wait milliseconds
browser-cli --browser chromium wait '#field'             # Attached, even if hidden
browser-cli --browser chromium wait --visible '#field' --timeout-ms 3000
browser-cli --browser chromium wait --ready '#save'
browser-cli --browser chromium wait --text 'Order confirmed'
browser-cli --browser chromium wait --url '/receipt'
browser-cli --browser chromium wait --load complete
```

Choose one condition. URL and rendered-text matches use literal substrings. `interactive` also accepts `complete`. `--ready` requires one visible, stable, enabled target that receives a pointer at its center. The CLI checks every 200 ms and fails on timeout (30 s by default; WPE selector waits: 10 s). Set `--timeout-ms` on conditions, not sleeps. On both daemons, the P0 checks with Browser `0daf2e6` returned the new document's URL and title immediately after a delayed `open`. Chromium `open` reads the title and URL together after the initial document has left the loading state. Use a page-specific wait to prove application readiness before acting.

### JavaScript

```bash
browser-cli --browser chromium eval "document.title"      # Run JavaScript
```

### Runtime diagnostics

```bash
browser-cli --browser chromium --json runtime console --reload       # Capture console API calls during reload
browser-cli --browser chromium --json runtime exceptions --reload    # Capture runtime exceptions during reload
browser-cli --browser chromium --json runtime console --wait-ms 3000 # Collect future console events for 3s
```

### Global options

Global options go before the subcommand:

```bash
browser-cli --browser chromium --port 9222 ...            # CDP port (default: 9222)
browser-cli --browser chromium --json ...                 # JSON output
browser-cli --browser chromium --user-data-dir PATH ...   # Chromium profile for auto-started browser
```

When `--user-data-dir` is omitted, an auto-started browser uses
`/home/osso/.config/chromium`. Never use the same user-data directory for
concurrently running Chromium processes.

## Example

```bash
# Start Chrome with remote debugging
google-chrome-stable --remote-debugging-port=9222 &

# Navigate and interact (explicit Chromium backend; bare browser-cli now defaults to the `browser` daemon)
browser-cli --browser chromium open https://example.com
browser-cli --browser chromium fill "input[name=search]" "hello world"
browser-cli --browser chromium attach "input[type=file]" ./document.pdf
browser-cli --browser chromium click "button[type=submit]"
browser-cli --browser chromium wait 2000
browser-cli --browser chromium screenshot result.jpg
browser-cli --browser chromium get title
```

## License

MIT
