# Semantic find

Semantic find ranks already minimized candidate rows for [P1 agent automation](agent-automation.md#p1--find-and-reuse-the-right-control). The ranker is in `src/find.rs`. `src/controls.rs` maps validated positions back to the original rows. The selected browser provides the same controls as `snapshot -ic`. `find` sends the query, roles, labels and short row or frame context to the configured proxy. Descriptions and the query can contain private text; they are not sanitized free text. It does not send the DOM, field values, URLs, selectors, reference IDs or screenshots as additional fields. Chromium and both daemon builds exclude nested field contents when they derive labels and row context, but other description text can still contain private data. Selection state remains in the local rows and can appear in results; it is not a separate proxy-bound field.

## What it must do

### Data and results

- [x] Send only the query and ordered candidate rows supplied by the caller. The caller must omit page references and selectors from those rows. An empty candidate list requires no credential read or request.
- [x] Keep field contents out of control labels and row context, including when a label or row contains an editor or select. Keep the selection in local snapshot state only. Verify this on each reference-capable backend.
- [x] Return matching zero-based positions in model order. An empty result is valid. Reject the entire result if its JSON is malformed, if any position is not a nonnegative integer in bounds, or if any position occurs twice.
- [x] Require one complete assistant result with no tool call. Do not offer tools, execute model output, or activate any page control.

### Proxy and credentials

- [x] Use only `http://192.168.2.149:8317/v1/chat/completions` with the model ID `explore` (`proxy/explore`). CLIProxyAPI owns model routing and fallback. Do not follow redirects, use an ambient HTTP proxy, or call model providers directly.
- [x] Read the bearer key only from the user-provisioned `$XDG_CONFIG_HOME/browser-cli/proxy.key`, or `~/.config/browser-cli/proxy.key` when `XDG_CONFIG_HOME` is unset, empty or relative. Do not read Pi credentials. Do not report key contents or raw responses in errors.
- [x] Bound the HTTP operation to 12 seconds. Retry connection failures and HTTP 429, 502, 503 and 504 at most twice with exponential backoff and jitter. Honor a delay in seconds from `Retry-After`; do not retry if the delay exceeds the budget or the header is not in seconds. Do not retry permanent errors, incomplete results or requests that time out after connection.

## How it works

- [P1 agent automation contract](agent-automation.md#p1--find-and-reuse-the-right-control)

## Implementation inventory

- `src/find.rs` — ranking request, proxy key lookup and response validation.

## Tests asserting this spec

- `tests/chromium_controls.py` checks that Chromium control descriptions exclude synthetic nested field contents while retaining the row identity and separate selection state. This check does not contact the proxy. `tests/daemon_controls.py` runs the same check (`check_private_descriptions`) against both daemon builds in private seats.
- `src/find.rs` (`cargo test find::tests::`) — loopback fake HTTP fixtures with synthetic rows and credentials, plus XDG path and index validation tests.

## Known gaps (current cycle)

- [x] Verify the installed CLI on both daemon builds. `tests/chromium_find.py` and `tests/daemon_controls.py` (`check_find`) exercise the live proxy with a synthetic private fixture and check the returned reference and absence of page actions.

VERIFIED on 2026-12-15 with Browser `6f999cf` (aso desktop SHA-256 prefix `aeeb094e`, agent-server Agent `a7e6e90a`) and installed CLI `19f900a`, then by an independent verifier. On both hosts `find "Shipping address"` ranked the synthetic Delivery destination row first, every match was an unchanged snapshot row and the page recorded no focus, click, input or change event. On both hosts labels and row context excluded the synthetic note, draft and selected option, kept the row identity and reported the selection only in `selected`. The fixture does not capture the proxy request; the request fields are asserted by the unit tests in `src/find.rs` and `src/controls.rs`.

## Out of scope

- Testing with personal page content or real forms.
