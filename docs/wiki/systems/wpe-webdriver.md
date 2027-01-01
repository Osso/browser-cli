# WPE WebDriver operation

`browser-cli --browser wpe` uses the W3C WebDriver HTTP endpoints on `127.0.0.1:<--port>`. It does not use CDP or start Chromium. `--port` is required. The driver session request includes `wpe:browserOptions.binary` from the absolute `BROWSER_CLI_WPE_BINARY` path and `wpe:browserOptions.args: ["--automation"]`.

A named session is a persisted WebDriver session ID and driver port stored under `$XDG_STATE_HOME/browser-cli/wpe-sessions` (or `~/.local/state/browser-cli/wpe-sessions`). The name is hex-encoded for its filename. Reusing a name with a different port fails. A per-name file lock serializes commands from concurrent processes. `open` creates the session when needed; other commands require an existing session; `close` deletes it. Each command checks the driver's window handles. One handle is selected explicitly; multiple handles require `--tab <handle>`, and a handle not owned by that named session fails.

Supported operations are `globalcomix-web-next` (fixed layout preference), `screenshot` (viewport only), `open`, `close`, `click`, `type`, `fill`, `press`, `get url`, `get title`, `get text`, `broker-fill`, `broker-unlock`, `wait` for a CSS selector or milliseconds, `wait --visible` for a displayed match, and `snapshot --interactive`. Snapshot output is a visible interactive-DOM label list. It is not the browser's accessibility tree and does not claim full accessibility semantics. All other command variants return an unsupported-command error; there is no CDP fallback.

The automated tests use loopback HTTP fixtures. They verify the session capabilities and window selection behavior, not a live WPE browser or the WPE driver's binary-launch behavior.
