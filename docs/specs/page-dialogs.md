# JavaScript page dialogs

`dialog` lets the Pi session that created an Agent tab read that tab's open JavaScript `alert`, `confirm` or `prompt` and reply to it explicitly. The daemon owns the dialog, its ID, the tab and session checks, and stale-ID rejection; the CLI only sends signed requests and prints results.

## What it must do

- [x] Accept `dialog`, `dialog show`, `dialog accept ID`, `dialog dismiss ID` and `dialog answer ID TEXT` only with `--browser browser` or `--browser agent`. Chromium and WPE reject them before any browser connection.
- [x] Sign each request for the selected tab ID and a nonempty daemon instance. Use the stored instance for `--session`. For `--tab`, first send a signed `list` request and use the instance of the matching tab ID.
- [x] `dialog` and `dialog show` send operation `dialog` with an empty argument. The daemon result is the text `null` or `{"id":"UUID","type":"alert|confirm|prompt","text":"...","origin":"https://..."}`. `--json` prints that bare `null` or object; text output prints `No open dialog`, or the type, ID and origin, then the dialog text. Reject non-text results, invalid JSON, missing or non-string fields and unknown dialog types.
- [x] `origin` is the committed top-level origin of the tab. It does not prove which frame called the dialog.
- [x] Replies send operation `dialog_reply` with compact JSON text: `{"id":"UUID","action":"accept"}`, `{"id":"UUID","action":"dismiss"}` or `{"id":"UUID","action":"answer","text":"..."}`. `answer` is for prompts only and allows empty text. `accept` on a prompt uses its default text.
- [x] A reply succeeds only for result `ok`. Daemon errors, including a stale ID, print verbatim as `Error: Browser dialog_reply: <reason>`. The CLI never retries or resubmits a reply.
- [x] `capabilities` lists `dialog` and `dialog show` when the daemon advertises `dialog`, and `dialog accept`, `dialog dismiss` and `dialog answer` when it advertises `dialog_reply`.
- The daemon must restrict requests to Agent tabs created by the calling Pi session since the last daemon start. It must refuse ordinary tabs, other sessions' tabs and Enpass dialogs.

## How it works

- [JavaScript dialogs](../../README.md#javascript-dialogs)
- [Signed daemon operations](../../README.md#signed-daemon-operations)

## Implementation inventory

- `src/main.rs` — `dialog` arguments and backend restriction.
- `src/shared.rs` — instance lookup, request construction and result printing.
- `src/capabilities.rs` — `dialog` and `dialog_reply` command names.

## Tests asserting this spec

- `tests/daemon_actions.rs` — fake daemon on both sockets with a stand-in signer: instance lookup, show output, exact reply arguments, `ok` confirmation, verbatim stale-ID error without retry, capabilities.
- `tests/cli.rs` — Chromium and WPE rejection.

## Known gaps (current cycle)

- [x] Check session ownership and stale-ID rejection against real daemons; the CLI fixtures only simulate them.
- [ ] Check that a real daemon refuses ordinary desktop tabs and Enpass dialogs.

VERIFIED on 2026-12-22 in private seats with a dummy signer, on the installed aso Browser (SHA-256 prefix `c387ec77`, CLI `fc497eb2`) and agent-server Agent (`771067b4`, CLI `f9d6285a`): alert, confirm, prompt answer and dismiss returned the expected values to the page. A used ID failed with `stale dialog`. Another Pi session's `dialog show` and `dialog accept` failed with `denied` and left the dialog open.

## Out of scope

- Automatic replies, ordinary tab dialogs, Enpass or credential prompts, Chromium and WPE dialogs.
