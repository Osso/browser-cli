# Daemon page commands

Key combinations, opened tabs, field reads, downloads and full-page screenshots on `--browser browser` and `--browser agent`. Browser performs each operation in the selected Agent tab; the CLI signs the request and prints the result. User-approved on 2026-12-22.

## What it must do

VERIFIED on 2026-12-22 with Browser `9c0a23a` (aso desktop SHA-256 prefix `5ff14ddc`, agent-server Agent `f638bcf0`) and installed CLI `482b04e`: the private-seat suite at `905ddb8` passed 21/21 and the signing suite 5/5 on both hosts. An independent verifier then checked on both hosts recovery after a load that never commits, early-ended responses, `--after`, name conflicts, the 32-entry limit, a missing download directory, password reads after a fill, stale and hidden targets, reply times, and an unchanged DOM, viewport and scroll position after a full-page capture.

Not tested: every key and modifier pair, compressed or chunked downloads that end early, loss of the list in a sleeping tab, and file access by managed-project users on agent-server.

### Key combinations

- [x] `press` accepts `Modifier+...+Key` with Control/Ctrl, Shift, Alt and Meta/Super, case-insensitive, and any key that works alone. The page sees the matching modifier state. Shift makes a letter uppercase but does not translate digits or symbols: `Shift+1` sends `1` with Shift held.
- [x] Keys reach only the page, never Browser's own shortcuts. Clipboard keys fail with `unsupported key`: Control with c, x, v or Insert, and Shift with Insert or Delete, also with more modifiers. All tabs share the engine clipboard, so they could paste text that the user copied in another tab.

### Opened tabs

- [x] `click` prints `✓ Clicked`, then one `Opened tab [ID] TITLE - URL` line for each tab that the click opened. `click` and `press` reply after the page has handled the input, or at once for a dialog, a navigation or a closing tab. A page that stays busy gets its reply after 1 s; a tab that it opens later appears only in `tabs list`. `--json` prints `{"opened":[...]}`. Use the ID with `--tab`; the session stays on its own tab.
- [x] `--json tabs list` adds `opener`, the ID of the tab that opened this one, so a tab that opens later can be found. Other tabs have no `opener`.

### Field reads and range sliders

- [x] `get value`, `get attr` and `get html` need exactly one match. They fail for a missing, ambiguous or stale target; hidden elements are allowed. `get html` returns innerHTML.
- [x] `get attr` prints an empty line for an absent attribute; `--json` prints `null`, so it differs from an empty string.
- [x] Chromium `--json get attr` prints the same JSON string or `null`.
- [x] Field reads do not return passwords: `get value`, and `get attr` for `value`, fail with `denied` on a password input, and `get html` omits its value attribute. This prevents accidental reads; it is not a security boundary. `eval` can read a password field: the CLI offers it on `--browser browser`, and both daemons accept it when signed.
- [x] `fill` sets a range slider and fires input and change events. If the slider cannot hold exactly that value, it fails and changes nothing.

### Saving a secret

User-requested on 2026-12-25: an agent must be able to save a new API key from a provider page without the key in its output.

- [x] `save-secret TARGET --output FILE` writes the value of an input, textarea or select, or the text of another element, to FILE without the white space around it. It prints only the character count and the path. The value is never in stdout or stderr, also not when the command fails.
- [x] FILE is new, has mode 600 and is on the CLI's host. An existing path is refused and stays unchanged.
- [x] A missing, ambiguous or empty target fails and leaves no file. A password input fails with `denied`, as for `get value`; use the page's own control to reveal the key first.
- [x] Available on `browser`, `agent` and Chromium. WPE rejects it.

VERIFIED on 2026-12-25 with installed CLI `bab0689`: the private-seat suite passed 22/22 on aso (Browser `7a452be`) and on agent-server (Agent `ed4124c`), including `save-secret`.

`snapshot -ic` omits field values and plain text, but shows the label of a button or link and the text of a table row or list item that contains a control. A Chromium snapshot without `-ic`, `get`, `eval` and a screenshot can show the key.

### Downloads

- [x] Browser saves a download from an Agent tab to its user's XDG download directory under a free name. It never overwrites or opens a file. The path is on the daemon's host; on agent-server, managed projects run as other users and cannot read it. A link to a type that WebKit cannot display also downloads.
- [x] `downloads` lists the newest 32 downloads of the selected tab, oldest first, with path, byte count and state. `--json` prints `id`, `url`, `path`, `state` (`in_progress`, `finished`, `failed`), `bytes` and `error`. URLs omit user information, query and fragment; `data:` and `blob:` URLs show only the scheme. `path` is empty until WebKit asks for a destination, and stays empty if no download directory is configured. The list survives navigation but not a sleeping or closed tab.
- [x] The page stays usable after a link that downloads or returns no content (204). Browser before `9c0a23a` failed here with `target document is not ready` until `reload`.
- [x] A response that ends before its Content-Length is `failed`. Browser cannot detect this for a compressed or chunked response unless WebKit reports it.
- [x] `downloads --wait` returns when the tab has at least one download and none is in progress. It fails if the newest one failed, or after `--timeout-ms` (default 30000).
- [x] A slow server can start an attachment after the click reply. `--wait --after ID` ignores the download with that ID and older ones, so an earlier finished download does not end the wait. An unknown ID fails.

### Waits

- [x] `wait` directly after `open` continues while the navigation replaces the document (`document changed`, `target document is not ready`), until its own timeout. Other errors end it at once.
- [x] `get`, `snapshot -ic`, `find` and `screenshot` repeat on the same two errors. No new attempt starts after 15 s; then they fail with the last error. Browser waits 3 s for a document in each attempt.
- [x] Commands that change the page repeat only on `target document is not ready`, which Browser reports before it does anything. They fail at once on `document changed`, because a part of the operation can be done. A dialog reply is never repeated.

### Missing browser

- [x] Without a socket, or with a socket that nobody serves, each command fails at once and says that the browser does not run now. If `/run/pi-agent-browser/<project>` does not exist, it says instead that the project has no browser of its own, and to pass `host` or ask Maintenance.

### Unsupported commands

- [x] A command that the backend does not support fails before any browser connection. The error names the command, and the command or backend that works instead.

### Full-page screenshots

- [x] `screenshot --full` captures the whole document without changing scroll position, viewport or DOM. A page above 64 million image pixels fails; the image is never cropped.

### Backends

- [x] Chromium and WPE reject `downloads` before any browser connection.

## Implementation inventory

- `src/shared.rs` — requests, click and attribute output, tab openers.
- `src/shared/downloads.rs` — `downloads` output and waiting.
- `src/secret_file.rs`, `src/secret_file.js` — `save-secret` file and Chromium read.
- `src/capabilities.rs` — `press_modifiers`, `value` (also `save-secret`), `attr`, `html`, `downloads`, `screenshot_full`.
- Browser `src/shared_tab.rs`, `src/engine/shared_view.rs`, `assets/shared_page.js` — operations.

## Tests asserting this spec

- `tests/daemon_actions.rs` — simulated daemon: exact requests, opened tabs, openers, absent attributes, saved secrets, waits during a navigation, download waiting and failure.
- `tests/save_secret.py` — saved secrets in private Chromium and, through `tests/daemon_results.py`, in a private daemon.
- `tests/cli.rs` — Chromium and WPE rejection.

## Out of scope

- Ordinary desktop tabs, WPE WebDriver, and JavaScript dialogs in tabs that a page opened.
