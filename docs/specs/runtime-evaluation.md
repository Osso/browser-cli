# Runtime evaluation

`CdpConnection::eval` in `src/cdp.rs` evaluates JavaScript through CDP. See [CDP communication](../../AGENTS.md#cdp-communication) for the connection API.

## Browser daemon

- [x] `--browser browser` sends `eval` to the selected Agent tab. The script runs in an isolated WebKit world. Return the JSON value, not a quoted copy of the JSON. Undefined becomes null. Script errors fail the command.
- [x] `tests/cli.rs` checks the socket request and stdout. The browser repository's `scripts/shared_tab_check.py` checks document title, DOM child count, resource status and duration, script errors, and ordinary-tab exclusion.

## What CDP must do

- [x] Reject `Runtime.evaluate` responses containing `exceptionDetails`, even without a top-level protocol error, before returning any value, description, or null.
- [x] Report the exception object's description when available, otherwise the exception text.
- [x] Preserve successful JSON values, description-only results, and undefined results represented as null. General `eval` does not await Promises and preserves Promise descriptions.
- [x] Condition waits request `awaitPromise: true` for each probe. Accept only a resolved boolean, repeat false results until the deadline and propagate rejection through the same exception handling as general `eval`. Do not report an element found before completion.

## How it works

- [CDP communication](../../AGENTS.md#cdp-communication)

## Implementation inventory

- `src/cdp.rs` — WebSocket transport, command-specific awaited evaluation, and shared runtime evaluation result handling.
- `src/commands.rs::wait_for_condition` — selected-document checks. `src/wait.rs` owns condition parsing and the polling deadline.

## Tests asserting this spec

- `src/cdp.rs`, `eval_tests` — real loopback WebSocket CDP fixture; exception descriptions, exception text taking precedence over values, exceptions without values/descriptions, and successful result compatibility without Promise awaiting.
- `src/commands.rs`, `tests::selector_wait_*` — actual selector-wait path through a loopback WebSocket fixture; remain pending until delayed resolution, rejection (text or description), or protocol error. The fixture returns an immediate Promise description unless awaiting is requested. Tests cover the CDP boundary, not browser JavaScript execution or DOM polling.

## Verification evidence

`cargo test --locked --bin browser-cli cdp::eval_tests -- --nocapture` at `2d10d367a8ec47e431ffc65f3d2429989fd2a6b0`: four tests passed. Before the fix, the three exception regressions failed by returning description, value, and null; successful result compatibility passed.

Selector-wait proof at `e93041fe231b2f2ceff8d64f5dc0e487c2edcad4`:

- `cargo test --locked --bin browser-cli selector_wait_ -- --nocapture`: four tests passed. Before implementation (base `6e39999` plus regression tests), all four failed because the wait completed before the fixture released resolution, rejection, or protocol error.
- `cargo test --locked --bin browser-cli cdp::eval_tests -- --nocapture`: four tests passed, including synchronous values, Promise descriptions, undefined, and exception compatibility.
- `cargo fmt`: successful before the implementation commit. Subsequent changes only record this evidence; test proof remains valid for unchanged source.

Boundary: loopback CDP transport and production selector-wait completion/error handling. No live-browser, DOM polling, command stdout, or account integration proof.

## Out of scope for CDP

- General Promise awaiting outside browser automation commands.
- Browser/account integration, JavaScript changes, and network behavior changes.
