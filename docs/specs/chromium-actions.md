# Chromium actions

`src/commands/action.rs` implements the Chromium part of [P0 action safety](agent-automation.md) for the explicitly selected tab.

## What it must do

- [x] Reject multiple CSS matches, including file inputs. Never act on the first match by default.
- [x] Wait up to three seconds for one visible, enabled element with the same identity, type and rectangle in two samples 50 ms apart. On timeout report the unmet condition and exit nonzero.
- [x] Scroll the target into view. Click only when the center hits the target or an enabled descendant. Send one real pointer press and release. Do not click through an overlay.
- [x] `fill` replaces and `type` appends text in writable text-like inputs and textareas. Check again after focus. Never write to a replacement control. Emit one input event.
- [x] `attach` and file `fill` use the checked file input and Chromium's native events. Never repeat an action to check its result.

## How it works

- [Tab ownership](../../README.md#shared-browser-daemon)

## Implementation inventory

- `src/commands.rs` — action exports, pointer coordinates and file paths.
- `src/commands/action.rs` — bounded polling, pointer and file dispatch.
- `src/commands/action.js` — DOM readiness, identity and text writes.

## Tests asserting this spec

Build the CLI with `cargo build`, then run `python tests/chromium_actions.py target/debug/browser-cli`. The fixture starts private headless Chromium on an ephemeral loopback port. It checks actual recipients, values and event counts, including delayed readiness and blocked actions. Other Python fixtures can import `private_chromium(binary)` for a command prefix, private environment and temporary directory.

## Known gaps (current cycle)

- [ ] A page can change between the final hit test and CDP pointer dispatch. A successful dispatch does not prove application completion.

## Out of scope

Use `snapshot -ic` references for same-origin frames and open shadow roots. Closed shadow trees and cross-origin frames are not covered. No keyboard emulation, credential handling or changes to other backends.
