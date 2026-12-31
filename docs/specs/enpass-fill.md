# Enpass login fill

`enpass-fill` is an explicit account-specific request through the browser daemon, separate from Secrets Broker and page fill. The CLI sends account selection metadata only; Enpass approves the fill while its vault is unlocked; the browser owns credential delivery, origin/document binding, and DOM fill confirmation.

## What it must do

- [x] Accept `enpass-fill --origin <origin> --username <account> [--item <UUID>]` only with `--browser browser` and a selected `--tab` or bound `--session`. Other backends reject it before a browser connection.
- [x] Require an exact serialized HTTPS origin or HTTP origin with hostname `localhost`. Reject paths, trailing slashes, userinfo, queries, fragments, noncanonical origins, and empty usernames before connecting.
- [x] Send `enpass_fill` with a JSON string containing exactly `origin` and `username`, plus `item` when `--item` is given, in `argument`, signed for the selected tab ID and a nonempty daemon instance. Use the stored instance for `--session`. For `--tab`, first send a signed `list` request and use the instance from the matching tab ID. If lookup fails or the instance is empty, do not request a fill.
- [x] `--item` is optional and selects one item by its canonical UUID (lowercase hexadecimal, 8-4-4-4-12). `--origin` and `--username` stay required. Omit the `item` field when the option is absent. Reject any other form before connecting, without printing the value.
- [ ] Allow a 70-second socket deadline only for the interactive action; ordinary commands retain their five-second deadline. The fixture confirms that Enpass succeeds after six seconds, but does not wait out the full deadline.
- [x] When the page shows only a username field, the browser fills it without Enpass and answers `username filled`. Print that the form must continue and that the command must run again for the password.
- [x] Print fixed success only for `{"ok":true,"result":"filled"}`; report `denied` and `unavailable` with a fixed text for each known reason, which names the cause and the next step (`enpass_failure` in `src/shared.rs`). A denial without a reason normally means that there is not exactly one matching login; Enpass does not say more, because that would tell what the vault contains. Other replies fail without relaying daemon data or input values.
- [x] For `denied: N items match`, where N is a decimal count, both commands print the count and tell the user to select one item with `--item UUID`.
- [x] `enpass-second-step --origin <origin> --username <account> [--item <UUID>]` sends `enpass_second_step` for the one-time code of the second sign-in step, with the same target, argument, signing, backend and deadline rules. Print fixed success only for `code filled`. Use its own texts for `denied`, `no_code_field`, `several_code_fields` and `enpass_error` (`second_step_failure` in `src/shared.rs`). The code never reaches the CLI. Passkeys start with a click on the page's own button; backup codes are not supported.
- [ ] The browser confirms actual DOM fill before reporting `filled`; no password reaches the CLI and no form submission is requested.

## How it works

- [Browser daemon usage](../../README.md#shared-browser-daemon)

## Implementation inventory

- `src/main.rs` — action arguments and backend restriction.
- `src/shared.rs` — origin and item validation, request construction, deadline and sanitized response handling.

## Tests asserting this spec

- `tests/cli.rs` — CLI subprocesses with a private simulated Unix socket; no actual browser or Enpass credentials.
- `tests/daemon_signing.rs` — check the signed operations with a stand-in signer.

## Known gaps (current cycle)

- [ ] The actual Enpass decision and DOM fill are browser-side integration behavior; the CLI fixtures only simulate the daemon's confirmation.

## Out of scope

- Changes to Secrets Broker, ordinary page fill, Chromium or WPE credential integration, native browser transport, and form submission.
