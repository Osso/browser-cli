# Runtime events

`runtime console` and `runtime exceptions` report console messages and uncaught JavaScript errors. This spec defines the daemon contract for `--browser browser` and `--browser agent` from the [Agent browser automation roadmap](agent-automation.md#p3--diagnose-a-page-from-its-own-tab). The shared daemon decoder and formatter are in `src/runtime.rs`.

## What it must do

### Browser and Agent daemons

- [x] Send `runtime_console` or `runtime_exceptions` to the selected Agent tab and daemon instance. Return events for that tab's current document only. Exclude events from other tabs, private windows, and previous documents.
- [x] Return events captured during initial page load after `open`, without reloading the page or repeating the action.
- [x] Report an explicit error when capture is unavailable for the selected view.
- [x] As with `snapshot`, the response `result` is a string that encodes a JSON array. `"[]"` means capture was available and recorded no events. A raw array, malformed JSON, or a decoded value other than an array is an error.
- [x] Each console entry has a nonempty string `type` and a string `text`. Each exception entry has a string `message`. In either array, `url` is a string and `lineNumber` and `columnNumber` are integers when present. Reject a malformed entry without printing any events.
- [x] With `--json`, print the decoded array, not a quoted string. In text mode, print `[<type>] <text>` for console entries and `[exceptions] <message>` for exception entries. Preserve event order. Print `[]` in JSON mode or nothing in text mode if there are no events.

### Chromium CDP

- [x] Collect events over a CDP connection to the selected tab during `--wait-ms`, with a reload only when requested. This is not a query for a daemon's stored current-document events. Preserve existing CDP event fields and output.
- [x] A CDP connection that ends before `--wait-ms` is an error, not an empty or partial result.

## How it works

- [Backend selection and shared daemon](../../README.md#shared-browser-daemon)
- [CDP communication](../../AGENTS.md#cdp-communication)

## Implementation inventory

- `src/shared.rs` — selected-tab queries without reload or event replay. `--reload` and `--wait-ms` require Chromium.
- `src/runtime.rs` — daemon result decoding and validation, shared presentation, and CDP event collection and conversion.

## Tests asserting this spec

- `src/runtime.rs`, `runtime::tests` — daemon result decoding, ordered text and JSON output, empty results, malformed results with no partial output, and CDP console and exception conversion and text output.
- `tests/chromium_runtime.py` — real Chromium captures `console.error` and an uncaught exception during an explicit reload, then reports empty arrays on a clean document.
- `tests/cli.rs`, `runtime_*` — daemon request names and selected tab, empty vs unavailable capture and rejection of CDP options.

## Known gaps (current cycle)

- [x] Verify dispatch and failure handling through the CLI for both daemon backends with simulated sockets.
- [x] Verify with both real browser builds that events from initial load are readable without replay. Check source locations when available, isolation from a second tab and a previous document, and empty capture.
- [x] Verify the explicit error for a real view without capture. The private-seat fixture does not cover it. Browser's native `shared_document_fixture` (`src/engine/shared_view/fixture.rs`) loads ordinary same-origin HTML in a second uninstrumented WPE view. Browser reports that, from `b3c58ba`, the fixture asserts errors for both `runtime_console` and `runtime_exceptions` on the full and headless builds. This is Browser-owned native evidence; the CLI did not run it.

VERIFIED on 2026-12-15: after Browser `b3c58ba` was deployed (aso desktop SHA-256 prefix `fc5ad6c3`, agent-server Agent `b9fca424`), the installed CLI `d80b7d6` passed `--diagnostics-only` again on both hosts, including runtime capture and clean navigation.

VERIFIED on 2026-12-15: installed CLI `d80b7d6` with Browser `519c71e` (aso desktop SHA-256 prefix `39b60985`, agent-server Agent `d42e9d54`) passed `tests/private_seat.py --diagnostics-only` on both hosts. Initial-load `log` and `error` messages and the uncaught exception were readable after `open` without reload. The second tab's events were excluded. Both queries returned `[]` on the next document, and each page was requested once. An independent verifier repeated both runs. On aso, console and exception events included `url`, `lineNumber` and `columnNumber`.

## Out of scope

- Network events and a desktop developer-tools panel.
