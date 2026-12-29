# Agent browser automation

This is the planned contract for `browser-cli`, starting with `--browser browser`.
The CLI selects a background tab and reports results. The browser controls the
page and records its events. See [backend selection and tab ownership](../../README.md#shared-browser-daemon).
Unchecked items still need acceptance evidence on one or more backends. Use `browser-cli --json capabilities` to check the selected backend. A daemon that lacks discovery returns an error, not a list of supported commands.

## What it must do

### P0 — Trust actions and waits

- [x] Resolve one target before an action. Report ambiguous matches. Never select the first match silently.
- [x] `tabs switch ID` binds the session to a tab ID from `tabs list`, never to a list position, which changes when a tab closes. An unknown ID fails.
- [x] When a new daemon tab cannot be bound to the session, the error gives the tab ID.
- [x] Wait up to a bounded deadline for the target to be ready. For clicks, require a visible, stable, enabled target that receives the pointer event. Do not click an overlay. For input, require an editable control. Report the failed condition and exit nonzero if it persists.
- [x] Distinguish existence from visibility and readiness. A hidden match cannot satisfy a visible wait. Support waits for text, URL and load state. A timeout or unsupported condition must never return success, including on Chromium.
- [x] Distinguish a navigation request from arrival. A delayed navigation must not pair a new URL with the previous document's title as proof of success.
- [x] Check the actual recipient and page result in tests. Event dispatch alone does not prove that an application completed its operation. Do not replay a click to check it.
- [x] Chromium `fill` and `type` fail when the page restores the old value during the input event. They do not write again. A value that the page formats is accepted.

VERIFIED on 2026-12-15 with Browser `0daf2e6` (aso desktop SHA-256 prefix `f70a0a18`, agent-server Agent `36027837`), installed CLI `19f900a` and the private-seat suite at `3978efc`, then independently on both hosts. Disabled click, covered click, read-only fill and fill with a duplicate selector each exited 1 without stdout and changed no value or click record. Their errors were `Browser click: disabled`, `Browser click: obstructed`, `Browser fill: not editable` and `Browser fill: ambiguous target`. Immediately after `open` of a page delayed 0.65 s, `get url` and `get title` described the new document. While an image was held, URL, `interactive` and text waits passed and `complete` expired after 350 ms. Hidden, missing and unmatched URL predicates expired. `--visible` passed only after showing the target and `--ready` only after a delayed enable. The daemon fixture does not test a moving target or an ambiguous click; Chromium and WPE tests cover those. A manual probe on 2026-12-22 on the aso Browser (SHA-256 prefix `c387ec77`) refused both without a page click: `not stable` and `ambiguous target`.

### P1 — Find and reuse the right control

- [x] Include labeled text fields, text areas, selects, checkboxes, radio buttons, links, buttons and equivalent interactive roles in `snapshot -ic`. Report accessible names and relevant states such as checked, selected, disabled and read-only.
- [x] Show short actionable references with enough context to distinguish repeated labels, for example `@e2 button "Edit" in "Item B"`. Support selection by role and name as well as CSS.
- [x] A reference must identify the original element in the selected tab and document. After inserting a row, `click @e2` must still target B or fail as stale, never click A. Reject detached, replaced and previous-document references.
- [x] Support subtree snapshots, search with context and differences from the previous snapshot of the same document. Never compare unrelated tabs or documents. Require advertised `snapshot_refs` before daemon scope, diff or semantic search. Do not report an unfiltered legacy snapshot as a scoped result or a diff.
- [x] On Chromium, a scoped snapshot includes the scope element itself when it is a control. `find` does not change the baseline of the next `--diff`. An editing host is a textbox, and an indeterminate checkbox has the state `checked=mixed`.
- [x] For semantic search such as `browser-cli find "Shipping address"`, reuse `proxy/explore` (CLIProxyAPI model ID `explore`). The proxy owns model selection and fallback. Return matches with page context and actionable references; searching must not activate a control.

VERIFIED on 2026-12-15 with Browser `6f999cf` (aso desktop SHA-256 prefix `aeeb094e`, agent-server Agent `a7e6e90a`), installed CLI `19f900a` and the private-seat suite at `503e44c`, then by an independent verifier. On both hosts `snapshot -ic` reported the six control kinds with names and checked, selected, disabled and read-only states. Repeated Edit references carried their row context and still hit B after a row insertion; replaced and previous-document references failed. All 100 Edit rows had distinct references (7,994 and 8,094 JSON bytes), and Item 073 was clicked in two commands; the verifier also clicked Item 100. Scope returned only the two scoped buttons, an unchanged diff was `[]`, and after a role/name click the diff reported only the changed row. A diff in another tab or after navigation failed without output. [Semantic find](semantic-find.md) was verified on both daemons.

### P2 — Complete common workflows without scripts

- [x] Select an option, check or uncheck a control, hover, and scroll. Verify the resulting selection, state, hover effect or scroll position.
- [x] Discover and act on controls in frames and open shadow roots. Identify the frame or host when needed to distinguish matches.

VERIFIED on 2026-12-15 with Browser `8783c41` (aso desktop SHA-256 prefix `c4606a8d`, agent-server Agent `bb63ad2e`), installed CLI `19f900a` and the private-seat suite at `af0e384`, then by an independent verifier. On both hosts these checks passed:

- `select @ref it-IT` chose the option whose value is `it-IT`, not the option whose label is `it-IT`.
- `check` and `uncheck` changed the checkbox and fired `change`.
- `hover` fired `pointerenter`.
- Snapshot rows separated two Apply buttons by `frame-tools` and `shadow-tools` context. Each reference click reached its own button.
- Scrolling down, right, up and left moved the page exactly 180 or 140 px from its start.

Daemon tabs are hidden views. They move the scroll position without dispatching `scroll` events, also for script `scrollBy`. Browser keeps this native behavior, so pages that react only to scroll events do not update in a daemon tab. The fixture therefore polls `scrollX` and `scrollY`. A reference click on the shadow-root button scrolled the document 19 px, although the button was visible.
- [x] Sign every daemon operation. The security boundary is the Pi session's capability, not a person in the loop (user decision 2026-12-14). For each request to `browser` or `agent`, the CLI gets one token from `pi server capability sign --verifier browser` ([Pi capability signing](../../../../pi-rust/docs/specs/capability-signing.md)) that binds the exact command, tab, instance and argument, and sends it with that request. The daemon verifies the token against the pinned Pi server key and refuses an unsigned, mismatched, expired or reused token, and every operation when no key is pinned. The CLI holds no key and never puts the token in arguments, output or errors.
- [x] Attach files by path. The agent names the files; the signed operation binds them. The daemon attaches exactly those files to the selected file input without a portal or manual selection, and the CLI verifies the selected files. Never submit the form. This replaces the `pick_files`/`approve_pick` picker flow, which required a manual selection.
VERIFIED on 2026-12-15 with Browser `a985227` (aso desktop SHA-256 prefix `fe7a34b6`, agent-server Agent `005c7159`) and installed CLI `e5b5b9b`: `tests/daemon_signing_seat.py` passed on both hosts with a dummy pinned key (unpinned and unsigned refusals, nine verifier rules, replay and refused signature on click, fill, attach and list with unchanged pages, attach-by-path limits, no form submit, no token leak). The private-seat regression suites passed 17/17 on both hosts. Live on the aso desktop with the real signer and the user's pin, `attach` put `live-synthetic.txt` (8 bytes) in a loopback page's input without submitting the form. Independently verified (signing paths, both seats). Live on agent-server at 10:43Z through a remote tool session from aso that carries the user's per-origin browser grant: the Agent service (`osso`, host mount namespace; binary SHA-256 prefix `ebd587d8`, CLI `47de18bc`) signed `capabilities`, then `open`, `wait`, `attach` and `close` on a loopback page. `attach` put `live-synthetic.txt` (14 bytes) in the input with `submits=0`.

- [x] Close the selected Agent tab without changing another session's tab or the user's focus.

VERIFIED on 2026-12-15 with Browser `7e50c85` (aso desktop SHA-256 prefix `0533941f`, agent-server Agent `3e7c5b93`), installed CLI `19f900a` and the private-seat suite at `af0e384`, then by an independent verifier. On both hosts, `close` removed only the selected session's tab. The other session kept its tab ID, URL and title. Afterwards, `get url` and a second `close` on the closed session exited 1 with no output, and did not fall back to another tab. The private seat runs the browser in a private nested niri. `tests/private_seat.py` (`check_close_focus`, `c6cfb66`) checks the window state before and after closing one session's background tab. On both hosts the private compositor's focused window ID stayed the same (2). The browser window kept its active panel and tab, `tabs` and tab 0. Panel visibility did not change. The closed tab left the session store, and the other session still returned its title. An independent verifier repeated the check. Its spot-check showed one further change: the agent panel's own `active_tab` moved from the closed tab to the remaining agent tab. That panel was not the window's active panel, so the user's view did not change.

### P3 — Diagnose a page from its own tab

- [x] **Browser dependency: error console.** `runtime console` must include page console messages, including `console.error`. `runtime exceptions` must report uncaught JavaScript errors. An error during initial page load must be readable after `open` without reloading or repeating the action.
- [x] On both `--browser browser` and `--browser agent`, use the selected tab and instance for `runtime_console` and `runtime_exceptions`. Return a JSON array for the current document only. Use `[]` for available capture with no events and an explicit error when capture is unavailable. Never mix events from other tabs, private windows or the previous document.
  Verified on both daemon builds; see [runtime events](runtime-events.md).
- [x] Report console `type` and `text`, or exception `message`, plus `url`, `lineNumber` and `columnNumber` when available. Support machine-readable output.
- [x] `failed-requests` distinguishes HTTP status ≥400, network or TLS failure, and unavailable status data. Exclude headers, bodies, URL user information, query strings and fragments. Daemons return current-document events. Chromium listens for new main-document HTTP events during a bounded `--wait-ms` interval.
- [x] Support element screenshots, lossless output, adjustable JPEG quality and annotations that correspond to snapshot references.

### Backend discovery and instructions

- [x] `browser-cli --json capabilities` must identify the selected backend and supported operations. Never switch engines to satisfy a missing capability.
- [x] Align help and the `browser-cli` skill with actual backend support. Document native Chromium uploads. Remove the first-tab upload workaround. Do not advertise a wait until it checks its condition.

## How it works

- [Backend selection and shared daemon](../../README.md#shared-browser-daemon)
- [Runtime evaluation](runtime-evaluation.md) and [WPE WebDriver](wpe-webdriver.md)

## Implementation inventory

| Repository | Current entry points | Responsibility |
| --- | --- | --- |
| `browser-cli` | `src/main.rs`, `src/shared.rs`, `src/capabilities.rs` | Arguments, backend selection, daemon discovery, shared-tab requests and results |
| `browser-cli` | `src/commands.rs`, `src/snapshot.rs`, `src/cdp.rs`, `src/runtime.rs` | Chromium actions, inspection and runtime events |
| `browser-cli` | `src/screenshot.rs`, `src/annotations.js` | PNG validation, image encoding, element clips and reference labels |
| `browser-cli` | `src/controls.rs`, `src/controls.js` | Chromium `snapshot -ic`, scoped differences and document-bound action references |
| `browser-cli` | `src/wpe.rs` | Explicit WebDriver backend |
| `browser` | `src/shared_tab.rs`, `src/browser/cli_target.rs` | Shared protocol, Agent tab selection and navigation |
| `browser` | `src/engine/cli_page.rs`, `src/engine/shared_view.rs` | Document readiness, page operations and input dispatch |

## Tests asserting this spec

Real-page tests run with `python3 -B tests/chromium_waits.py target/debug/browser-cli` and [Chromium action tests](chromium-actions.md). The wait fixture checks hidden, attached, disabled and delayed controls, rendered text, URL, load states and timeout failures. The daemon tests below require separate live proof.

- `tests/daemon_signing_seat.py --browser browser|agent` runs the installed build in a private seat with a dummy Ed25519 key pinned in the seat's profile and a stand-in `pi` in Pi's token format (`tests/dummy_signer.py`). Unpinned, `capabilities`, `list`, `new` and a raw request return `unavailable`. Pinned, a raw request without a token returns `capability required`. For click, fill, attach and list, a wrong key, an old `picker` capability, another command, tab, instance or argument, a token from the future, a lifetime over 60 s, a token from before Browser started, a replayed token and a refused signature each fail with Browser's rule and leave the page unchanged; each valid token applies once. Attach by path accepts a relative path and two files on a multiple field, refuses a missing file, a directory, 17 files, more than 16 MiB and two files on a single field, and never submits the form. No token appears in CLI output, signer argv or seat files.
- `tests/daemon_signing.rs` checks with a stand-in signer that each daemon request carries its own token and signs exactly its command, tab, instance and argument digest; that attach sends and signs absolute paths; that daemon rules print verbatim; and that a refused signature sends nothing to the daemon.
- `tests/private_seat.py` gives every private-seat suite the dummy signer and pin, so the suites never use the real Pi key.
- `src/failures.rs` tests failure validation and sanitization; `tests/chromium_failures.py` and `tests/daemon_page.py` check a live HTTP 503, disconnection, TLS failure and tab/document isolation. `tests/tls_fixture.py` uses OpenSSL to create a temporary untrusted loopback certificate. It never changes the trust store.
- `tests/chromium_screenshots.py` checks output pixels, dimensions and annotation isolation. `tests/daemon_native.py` checks a daemon element crop against the plain viewport pixels. It also checks that the annotated capture equals the plain capture plus Browser's red outline and font8x8 label of the exact `@ref`, and that the next plain capture is unchanged. Both checks passed on aso and agent-server (Browser 2362c38, independently verified). `src/screenshot.rs` tests JPEG quality, PNG bytes and failed writes on malformed inputs.
- `tests/chromium_navigation.py` checks that delayed navigation returns a matching title and URL on both new and existing tabs. Connection failures must exit nonzero, never report an initial `about:blank` or a Chromium error page as success.
- `tests/chromium_interactions.py` checks actual selection, checkbox values, event counts, hovered control and two-axis scrolling. `tests/daemon_actions.rs` checks daemon requests and errors.
- `tests/chromium_controls.py` runs the six-control, nested frame, open shadow tree, repeated label, stale reference, scope, diff and 100-row cases in Chromium.
- `browser-cli/tests/cli.rs` checks fake socket responses, session binding, command rejection and backend isolation. `src/commands.rs` tests selector wait completion over simulated CDP.
- [Private test seats](../../README.md#private-test-seats) run `tests/daemon_page.py`, `tests/daemon_controls.py` and `tests/daemon_native.py` against the installed CLI and a disposable browser. Socket fixtures alone cannot prove real page effects, event capture or tab isolation.

### Release checks

VERIFIED on 2026-12-14: the installed CLI from `b935c58` and private Chromium on both hosts discovered 6/6 labeled controls and 2/2 nested buttons. The original B reference still selected B after insertion. The 100-row check retained 100 distinct identities in 3,865 bytes on both runs. It used two commands before the effect check. Byte counts vary with reference length. `tests/chromium_find.py` ranked the synthetic Delivery destination first on both hosts and did not activate a control.

VERIFIED on aso and agent-server with the installed Browser and Agent executables (SHA-256 prefixes `b299d91d` and `9dd5af43`): `--diagnostics-only` distinguished an HTTP 503, a dropped connection and a TLS failure, stripped private URL components and checked tab and document isolation. Unavailable console and exception queries failed explicitly. The headless Agent rejected attachment. This does not prove event capture or desktop file selection. On both builds the delayed page's unique element appeared before its cached title. The fixture checks the new page marker, URL and subsequent title separately.

VERIFIED on 2026-12-14: the full private suite at `15069b0` failed 12 checks on each of those two daemon builds. Both reported success for a disabled click, sent the covered click to the overlay, wrote to a read-only field and changed the first duplicate input. Their compact snapshot found only Save and Help (2/6). Separate CSS checks on both hosts produced `Save: Sample` in three commands including the effect check. After prepending a row, B's old positional selector clicked A on both hosts. Both returned 24,394 bytes for 100 buttons (17,992 selector bytes) with no references or row context. Missing references prevented the semantic search and native action checks from reaching their targets. A failure in setup does not establish how the untested operation behaves.

### Baseline and acceptance fixtures

VERIFIED on 2026-12-14: the installed CLI matched the release build in the
`687e165` checkout. The private seat used the local release browser and system
WPE WebKit. The running desktop executable differed, but contained the same
2,923-byte page-operation script. These were isolated probes, not desktop tests.

| Fixture | Survey result | Acceptance |
| --- | --- | --- |
| Save, disabled button and covered target, each with distinct output | VERIFIED: Save produced `save:Sample`; both blocked clicks reported success. The overlay received the covered click. | Save still works. Neither blocked click fires any handler or reports success. |
| Two inputs with the same selector and one read-only input | VERIFIED: fill changed the first match and wrote to the read-only field. | Neither ambiguous nor read-only fill changes a value. |
| Labeled input, textarea, select, checkbox, button and link | VERIFIED: compact snapshot found 2 of 6. Separate frame and open shadow root buttons were also absent. | Discover all six and both nested buttons. |
| Two Edit rows; prepend a row | VERIFIED: the old positional selector changed from B to A. | The reference acts on B or fails as stale. |
| Hidden node, delayed navigation and simulated CDP | VERIFIED: selector wait matched a hidden node. The new URL appeared with the old title. Chromium URL and load waits exited 0 without sending a CDP command after connecting. | Wait for the requested condition or return a nonzero error. |
| 100 rows under `main > div > table > tbody`, each with an item cell and an ID-less Edit button cell | VERIFIED: 24,394 snapshot bytes, including 17,992 selector bytes. | Compare output bytes and commands per task while retaining all 100 row identities. Do not equate bytes with tokens. |
| Page logs a unique error and throws on load; another tab logs a different marker | Not tested in the survey. | Query after load without replay. Verify event kinds, text, source when available and exclusion of the other marker. Repeat with a clean page and with capture unavailable. |

## Known gaps (current cycle)

- [x] Prove the agreed shared-tab error-console contract on both browser builds with the installed CLI. Verified on 2026-12-15 with Browser `519c71e`; see [runtime events](runtime-events.md#known-gaps-current-cycle).
- [x] Turn the private-seat survey cases into regression tests alongside each change. Record wrong-target actions, false successes, controls found, output bytes and commands per workflow.

## Out of scope

- Replacing the Rust CLI or its browser integration. The changes retain explicit background tab selection and existing backend boundaries.
- A desktop developer-tools interface. The CLI needs browser events, not a visible panel.
