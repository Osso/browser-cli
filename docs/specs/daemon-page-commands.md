# Daemon page commands

Key combinations, opened tabs, field reads, downloads and full-page screenshots on `--browser browser` and `--browser agent`. Browser performs each operation in the selected Agent tab; the CLI signs the request and prints the result. User-approved on 2026-12-22.

## What it must do

Unchecked items need proof with the installed builds on both hosts.

### Key combinations

- [ ] `press` accepts `Modifier+...+Key` with Control/Ctrl, Shift, Alt and Meta/Super, case-insensitive, and any key that works alone. The page sees the matching modifier state. Shift makes a letter uppercase but does not translate digits or symbols: `Shift+1` sends `1` with Shift held.
- [ ] Keys reach only the page, never Browser's own shortcuts. Clipboard keys fail with `unsupported key`: Control with c, x, v or Insert, and Shift with Insert or Delete, also with more modifiers. All tabs share the engine clipboard, so they could paste text that the user copied in another tab.

### Opened tabs

- [ ] `click` prints `✓ Clicked`, then one `Opened tab [ID] TITLE - URL` line for each tab that the click opened. `click` and `press` reply after the page has handled the input, or at once for a dialog, a navigation or a closing tab. A page that stays busy gets its reply after 1 s; a tab that it opens later appears only in `tabs list`. `--json` prints `{"opened":[...]}`. Use the ID with `--tab`; the session stays on its own tab.
- [ ] `--json tabs list` adds `opener`, the ID of the tab that opened this one, so a tab that opens later can be found. Other tabs have no `opener`.

### Field reads and range sliders

- [ ] `get value`, `get attr` and `get html` need exactly one match. They fail for a missing, ambiguous or stale target; hidden elements are allowed. `get html` returns innerHTML.
- [ ] `get attr` prints an empty line for an absent attribute; `--json` prints `null`, so it differs from an empty string.
- [ ] Field reads do not return passwords: `get value`, and `get attr` for `value`, fail with `denied` on a password input, and `get html` omits its value attribute. This prevents accidental reads; it is not a security boundary. `eval` can read a password field: the CLI offers it on `--browser browser`, and both daemons accept it when signed.
- [ ] `fill` sets a range slider and fires input and change events. If the slider cannot hold exactly that value, it fails and changes nothing.

### Downloads

- [ ] Browser saves a download from an Agent tab to its user's XDG download directory under a free name. It never overwrites or opens a file. The path is on the daemon's host; on agent-server, managed projects run as other users and cannot read it. A link to a type that WebKit cannot display also downloads.
- [ ] `downloads` lists the newest 32 downloads of the selected tab, oldest first, with path, byte count and state. `--json` prints `id`, `url`, `path`, `state` (`in_progress`, `finished`, `failed`), `bytes` and `error`. URLs omit user information, query and fragment; `data:` and `blob:` URLs show only the scheme. `path` is empty until WebKit asks for a destination, and stays empty if no download directory is configured. The list survives navigation but not a sleeping or closed tab.
- [ ] The page stays usable after a link that downloads or returns no content (204). Known fault in Browser `e9476d9`: after an ordinary link does this, page commands fail with `target document is not ready` until `reload`. Links with a `download` attribute are not affected.
- [ ] A response that ends before its Content-Length is `failed`. Browser cannot detect this for a compressed or chunked response unless WebKit reports it.
- [ ] `downloads --wait` returns when the tab has at least one download and none is in progress. It fails if the newest one failed, or after `--timeout-ms` (default 30000).
- [ ] A slow server can start an attachment after the click reply. `--wait --after ID` ignores the download with that ID and older ones, so an earlier finished download does not end the wait. An unknown ID fails.

### Full-page screenshots

- [ ] `screenshot --full` captures the whole document without changing scroll position, viewport or DOM. A page above 64 million image pixels fails; the image is never cropped.

### Backends

- [x] Chromium and WPE reject `downloads` before any browser connection.

## Implementation inventory

- `src/shared.rs` — requests, click and attribute output, tab openers.
- `src/shared/downloads.rs` — `downloads` output and waiting.
- `src/capabilities.rs` — `press_modifiers`, `value`, `attr`, `html`, `downloads`, `screenshot_full`.
- Browser `src/shared_tab.rs`, `src/engine/shared_view.rs`, `assets/shared_page.js` — operations.

## Tests asserting this spec

- `tests/daemon_actions.rs` — simulated daemon: exact requests, opened tabs, openers, absent attributes, download waiting and failure.
- `tests/cli.rs` — Chromium and WPE rejection.

## Out of scope

- Ordinary desktop tabs, WPE WebDriver, and JavaScript dialogs in tabs that a page opened.
