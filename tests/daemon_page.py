"""Run from a private headless Browser Seat, with its environment intact.

    python3 -B tests/daemon_page.py --browser agent \
        --binary "$HOME/.cargo/bin/browser-cli" \
        --xdg-runtime-dir "$XDG_RUNTIME_DIR" --xdg-state-home "$XDG_STATE_HOME"

Use --browser browser for the full browser daemon. The caller starts and stops
its private seat; this fixture starts only an ephemeral loopback HTTP server.
The desktop guard checks the account's standard runtime and state paths without
connecting to the desktop daemon.
"""

import argparse
import json
import os
import pwd
import stat
import subprocess
from collections import Counter
from contextlib import contextmanager
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Event, Thread
from time import monotonic, sleep
from uuid import uuid4

import daemon_controls
import daemon_results
import pointer_cases
from tls_fixture import untrusted_origin

SOCKETS = {
    "browser": "browser/shared-tab.sock",
    "agent": "browser-agent/shared-tab.sock",
}
STORES = ("browser-cli/shared-sessions", "browser-cli/agent-sessions")
CONTROLS = {
    "Name": "textbox",
    "Notes": "textbox",
    "Country": "combobox",
    "Subscribe": "checkbox",
    "Save": "button",
    "Help": "link",
}
CONTROLS_PAGE = """<!doctype html><title>Controls</title>
<label for="name">Name</label><input id="name">
<label for="notes">Notes</label><textarea id="notes" readonly>Draft</textarea>
<label for="country">Country</label>
<select id="country" disabled><option selected>Italy</option><option>France</option></select>
<label><input type="checkbox" checked> Subscribe</label>
<button onclick="save()">Save</button><a href="#help">Help</a>
<output id="save-result">Save: none</output>
<script>
const saves = [];
function save() {
    saves.push(document.querySelector('#name').value);
    document.querySelector('#save-result').textContent = 'Save: ' + saves.join(',');
}
</script>"""
EDITS_PAGE = """<!doctype html><title>Edit items</title>
<button id="prepend">Prepend item</button><button id="replace">Replace B button</button>
<output id="order">Rows: A,B</output><output id="edits">Edits: none</output>
<output id="replacement">Original B</output>
<table><tbody id="items">
<tr><td>Item A</td><td><button>Edit</button></td></tr>
<tr><td>Item B</td><td><button>Edit</button></td></tr>
</tbody></table>
<script>
const items = document.querySelector('#items');
const edits = [];
items.onclick = event => {
    if (event.target.matches('button')) {
        edits.push(event.target.closest('tr').cells[0].textContent.slice(5));
        document.querySelector('#edits').textContent = 'Edits: ' + edits.join(',');
    }
};
document.querySelector('#prepend').onclick = () => {
    items.insertAdjacentHTML('afterbegin', '<tr><td>Item New</td><td><button>Edit</button></td></tr>');
    document.querySelector('#order').textContent = 'Rows: ' +
        Array.from(items.rows, row => row.cells[0].textContent.slice(5)).join(',');
};
document.querySelector('#replace').onclick = () => {
    const row = Array.from(items.rows).find(row => row.cells[0].textContent === 'Item B');
    const edit = row.querySelector('button');
    edit.replaceWith(edit.cloneNode(true));
    document.querySelector('#replacement').textContent = 'Replaced B';
};
</script>"""
BLOCKED_PAGE = """<!doctype html><title>Blocked actions</title>
<style>
.stack { position: relative; width: 12em; height: 3em; }
.stack > * { position: absolute; inset: 0; }
#overlay { z-index: 1; background: white; }
</style>
<button id="disabled" disabled onclick="record('disabled')">Disabled</button>
<div class="stack">
  <button id="covered" onclick="record('covered')">Covered</button>
  <div id="overlay" onclick="record('overlay')">Overlay</div>
</div>
<input id="readonly" readonly value="fixed">
<input class="duplicate" value="first"><input class="duplicate" value="second">
<button id="inspect" onclick="inspect()">Read values</button>
<output id="outcome">Unread</output>
<script>
const clicks = [];
function record(name) { clicks.push(name); }
function inspect() {
    const fields = document.querySelectorAll('#readonly, .duplicate');
    document.querySelector('#outcome').textContent = 'Values: ' +
        Array.from(fields, field => field.value).join(',') +
        '; Clicks: ' + (clicks.join(',') || 'none');
    for (const field of fields) field.value = field.defaultValue;
    clicks.length = 0;
}
</script>"""
WAITS_PAGE = """<!doctype html><title>Wait screen</title>
<p>Wait screen arrived</p>
<button id="subject" hidden disabled>Waiting target</button>
<button id="show">Show target</button><button id="enable">Enable target</button>
<output id="ready-state">Disabled</output><img src="/pending.svg" alt="">
<script>
const subject = document.querySelector('#subject');
document.querySelector('#show').onclick = () => { subject.hidden = false; };
document.querySelector('#enable').onclick = () => {
    setTimeout(() => {
        subject.disabled = false;
        document.querySelector('#ready-state').textContent = 'Enabled';
    }, 300);
};
</script>"""


def require(condition, detail):
    if not condition:
        raise AssertionError(detail)


def absolute(path):
    if not path.is_absolute():
        raise ValueError(f"Expected an absolute path: {path}")
    return path.resolve()


def desktop_roots():
    account_home = Path(pwd.getpwuid(os.getuid()).pw_dir)
    return (
        Path(f"/run/user/{os.getuid()}").resolve(),
        (account_home / ".local/state").resolve(),
    )


def reject_desktop(paths, desktop):
    for path in paths:
        for live in desktop:
            if path == live or path in live.parents or live in path.parents:
                raise ValueError(
                    f"Private path overlaps a desktop path: {path} and {live}"
                )


def owned_path(path, file_type, forbidden_permissions=0):
    info = path.lstat()
    if (
        stat.S_IFMT(info.st_mode) != file_type
        or info.st_uid != os.getuid()
        or info.st_mode & forbidden_permissions
    ):
        raise ValueError(f"Expected a private user-owned path: {path}")
    return info.st_dev, info.st_ino


def desktop_metadata(runtime, state):
    """Identify the live sockets and session stores without reading them.

    Other agents may add bindings to the live stores meanwhile, so the store
    directories' mtimes are not compared; `leaked_bindings` checks this run's.
    """
    paths = [runtime / relative for relative in SOCKETS.values()]
    paths += [state / relative for relative in STORES]
    result = {}
    for path in paths:
        try:
            info = path.lstat()
        except FileNotFoundError:
            result[path] = None
        else:
            result[path] = (info.st_dev, info.st_ino, info.st_mode)
    return result


def leaked_bindings(state, sessions):
    # SessionStore names each binding file by the hex bytes of its session key.
    return [
        path
        for store in STORES
        for session in sessions
        if (path := state / store / session.encode().hex()).exists()
    ]


def check_desktop_untouched(desktop, before, sessions):
    after = desktop_metadata(*desktop)
    changed = [path for path in before if after[path] != before[path]]
    leaked = leaked_bindings(desktop[1], sessions)
    require(not changed and not leaked, f"Desktop changed: {changed}, {leaked}")


def private_environment(args, desktop, desktop_before):
    runtime = absolute(args.xdg_runtime_dir)
    state = absolute(args.xdg_state_home)
    reject_desktop((runtime, state), desktop)
    env = {"XDG_RUNTIME_DIR": str(runtime), "XDG_STATE_HOME": str(state)}
    for name, value in env.items():
        provided = os.environ.get(name)
        if not provided or str(absolute(Path(provided))) != value:
            raise ValueError(
                f"Pass both the private Seat environment and its {name} path"
            )
    if os.environ.get("WLR_BACKENDS") != "headless":
        raise ValueError("Run this fixture from a headless Seat")
    owned_path(runtime, stat.S_IFDIR, 0o077)
    display = os.environ.get("WAYLAND_DISPLAY", "")
    if not display or Path(display).name != display:
        raise ValueError("The Seat's Wayland socket must be inside its private runtime")
    owned_path(runtime / display, stat.S_IFSOCK)
    socket = runtime / SOCKETS[args.browser]
    owned_path(socket.parent, stat.S_IFDIR, 0o022)
    socket_id = owned_path(socket, stat.S_IFSOCK)
    if any(info and info[:2] == socket_id for info in desktop_before.values()):
        raise ValueError("The Seat socket aliases a desktop endpoint")

    if not state.exists():
        owned_path(state.parent, stat.S_IFDIR, 0o022)
        state.mkdir(mode=0o700)
    owned_path(state, stat.S_IFDIR, 0o022)
    for relative in (*STORES, "browser-cli"):
        try:
            owned_path(state / relative, stat.S_IFDIR, 0o022)
        except FileNotFoundError:
            pass
    # Do not forward desktop endpoints, tab/session overrides, or credentials.
    # PATH holds only the stand-in signer, never the real pi server.
    return {**env, "PATH": str(absolute(args.signer_dir))}, socket


def installed_binary(path):
    binary = absolute(path)
    checkout = Path(__file__).resolve().parents[1]
    if (
        checkout in binary.parents
        or not binary.is_file()
        or not os.access(binary, os.X_OK)
    ):
        raise ValueError(
            f"Provide an installed browser-cli executable, not a build artifact: {path}"
        )
    return binary


def error_page(name):
    return f"""<!doctype html><title>{name} errors</title>
<p id="page">{name} fixture loaded</p>
<script>
console.log('fixture-log-{name}');
console.error('fixture-error-{name}');
throw new Error('fixture-exception-{name}');
</script><p id="{name}-loaded">Loaded</p>"""


@contextmanager
def serve_pages(tls):
    from daemon_native import NATIVE_PAGE

    pages = {
        **daemon_controls.PAGES,
        **daemon_results.PAGES,
        "native.html": NATIVE_PAGE,
        "pointer.html": pointer_cases.PAGE,
        "captures.html": NATIVE_PAGE,
        "viewport.html": NATIVE_PAGE,
        "network-clean.html": '<!doctype html><title>Clean</title><p id="network-clean">Clean</p>',
        "failures.html": f"""<!doctype html><title>Failure fixture</title>
        <script>
        Promise.allSettled([fetch('{tls}/cert?private-query#fragment'),"""
        + """
                            fetch('/unavailable?private-query#fragment'),
                            fetch('/disconnect?private-query#fragment')]).then(() => {
            document.body.insertAdjacentHTML('beforeend','<p id="finished">Finished</p>');
        });</script>""",
        "primary.html": error_page("primary"),
        "second.html": error_page("second"),
        "slow.html": "<!doctype html><title>Slow fixture</title>",
        "clean.html": '<!doctype html><title>Clean fixture</title><p id="clean-loaded">Clean document</p>',
        "controls.html": CONTROLS_PAGE,
        "edits.html": EDITS_PAGE,
        "edits-next.html": EDITS_PAGE,
        "blocked.html": BLOCKED_PAGE,
        "waits.html": WAITS_PAGE,
        "pending.svg": '<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>',
    }
    pending, release = Event(), Event()
    requests = Counter()

    class Handler(SimpleHTTPRequestHandler):
        def do_GET(self):
            name = self.path.removeprefix("/")
            if name.startswith("disconnect?"):
                self.close_connection = True
                return
            if name.startswith("unavailable?"):
                self.send_error(503, "private-response")
                return
            if name in ("favicon.ico", "no-content"):
                self.send_response(204)
                self.end_headers()
                return
            name = name.partition("?")[0]
            if name not in pages:
                self.send_error(404)
                return
            requests[name] += 1
            if name in ("clean.html", "late.bin"):
                sleep(0.65)
            if name == "slow.html":
                sleep(6)
            if name == "pending.svg":
                pending.set()
                if not release.wait(20):
                    self.send_error(504)
                    return
            super().do_GET()

        def end_headers(self):
            self.send_header("Cache-Control", "no-store")
            if self.path == "/late.bin":
                self.send_header(
                    "Content-Disposition", 'attachment; filename="../../late.bin"'
                )
            super().end_headers()

        def log_message(self, *_args):
            pass

    with TemporaryDirectory(prefix="browser-daemon-page-") as directory:
        for name, html in pages.items():
            if name.endswith(".html"):
                html += f'<span hidden id="arrived-{Path(name).stem}"></span>'
            (Path(directory) / name).write_text(html, encoding="utf-8")
        factory = partial(Handler, directory=directory)
        with ThreadingHTTPServer(("127.0.0.1", 0), factory) as server:
            worker = Thread(target=server.serve_forever)
            worker.start()
            try:
                yield (
                    f"http://127.0.0.1:{server.server_port}",
                    requests,
                    pending,
                    release,
                )
            finally:
                release.set()
                server.shutdown()
                worker.join()


class Page:
    def __init__(self, binary, backend, env, socket, origin):
        self.session = f"daemon-page-{uuid4().hex}"
        self.command = [binary, "--browser", backend, "--session", self.session]
        self.env, self.socket, self.origin = env, socket, origin
        self.socket_id = owned_path(socket, stat.S_IFSOCK)
        self.open_attempted = False
        self.calls = 0

    def run(self, *args, config_home=None):
        owned_path(self.socket.parent, stat.S_IFDIR, 0o022)
        require(
            owned_path(self.socket, stat.S_IFSOCK) == self.socket_id,
            "Seat socket changed",
        )
        self.calls += 1
        env = self.env
        if config_home is not None:
            require(args == ("--json", "find", "Shipping address"), args)
            env = {**env, "XDG_CONFIG_HOME": str(config_home)}
        return subprocess.run(
            [*self.command, *args],
            check=False,
            env=env,
            capture_output=True,
            encoding="utf-8",
            timeout=20 if config_home else 15,
        )

    def call(self, *args):
        result = self.run(*args)
        require(result.returncode == 0, result)
        return result.stdout.strip()

    def in_tab(self, tab, *args):
        """Run one command in a tab that this session's page opened."""
        session_command = self.command
        self.command = [*session_command[:-2], "--tab", tab]
        try:
            return self.call(*args)
        finally:
            self.command = session_command

    def close(self):
        try:
            bound = [row["id"] for row in self.array("tabs", "list") if row["selected"]]
        finally:
            self.call("close")
        require(len(bound) == 1, (self.session, bound))
        remaining = self.array("tabs", "list")
        require(
            all(row["id"] != bound[0] for row in remaining),
            f"Closed tab {bound[0]} is still present",
        )

    def wait(self, *condition, timeout_ms=2500, expires=False):
        args = ("wait", *condition, "--timeout-ms", str(timeout_ms))
        if expires:
            result = self.run(*args)
            require(
                result.returncode > 0
                and not result.stdout
                and "Timed out" in result.stderr,
                result,
            )
        else:
            self.call(*args)

    def open(self, name):
        url = f"{self.origin}/{name}"
        self.open_attempted = True
        self.call("open", url)
        self.wait(f"#arrived-{Path(name).stem}", timeout_ms=8000)
        require(self.call("get", "url") == url, f"Wrong document: expected {url}")
        return url

    def open_pointer(self):
        self.open("pointer.html")

    def frame_button(self):
        return control(self.snapshot(), "Inner", "button")["ref"]

    def array(self, *args):
        return decode_array(self.call("--json", *args))

    def snapshot(self):
        raw = self.call("--json", "snapshot", "-ic")
        rows = decode_array(raw)
        refs = [row.get("ref") for row in rows]
        require(
            all(
                isinstance(ref, str) and ref.startswith("@") and len(ref) > 1
                for ref in refs
            ),
            rows,
        )
        require(len(set(refs)) == len(refs), rows)
        print(
            f"  snapshot: {len(rows)} controls, {len(raw.encode('utf-8'))} JSON bytes"
        )
        return rows

    def text(self, selector, expected):
        actual = self.call("get", "text", selector)
        require(
            actual == expected, f"{selector}: expected {expected!r}, got {actual!r}"
        )

    def count(self, selector, expected):
        actual = self.call("get", "count", selector)
        require(
            actual == str(expected),
            f"{selector}: expected count {expected}, got {actual!r}",
        )


def decode_array(raw):
    rows = json.loads(raw)
    require(isinstance(rows, list) and all(isinstance(row, dict) for row in rows), rows)
    return rows


def check_event(rows, field, marker, url, other, *, kind=None):
    require(all(f"-{other}" not in row[field] for row in rows), rows)
    hits = [row for row in rows if marker in row[field]]
    require(len(hits) == 1, (marker, rows))
    event = hits[0]
    if kind is not None:
        require(event["type"] == kind, event)
    if "url" in event:
        require(isinstance(event["url"], str) and event["url"] in ("", url), event)
    for key in ("lineNumber", "columnNumber"):
        if key in event:
            require(type(event[key]) is int, event)


def check_runtime_tab(page, name, url, other):
    page.text("#page", f"{name} fixture loaded")
    logs = page.array("runtime", "console")
    errors = page.array("runtime", "exceptions")
    check_event(logs, "text", f"fixture-log-{name}", url, other, kind="log")
    check_event(logs, "text", f"fixture-error-{name}", url, other, kind="error")
    check_event(errors, "message", f"fixture-exception-{name}", url, other)


def open_marked(page, name):
    url = f"{page.origin}/{name}.html"
    page.open_attempted = True
    reply = page.call("open", url)
    if name == "clean":
        require("primary errors" not in reply, reply)
    page.wait(f"#{name}-loaded", timeout_ms=8000)
    require(page.call("get", "url") == url, url)
    # The daemon publishes cached tab titles separately from the page DOM.
    expected = "Clean fixture" if name == "clean" else f"{name} errors"
    deadline = monotonic() + 2.5
    while (title := page.call("get", "title")) != expected:
        require(monotonic() < deadline, (url, expected, title))
        sleep(0.1)
    return url


def check_runtime(primary, second, requests):
    primary_url = open_marked(primary, "primary")
    second_url = open_marked(second, "second")
    check_runtime_tab(primary, "primary", primary_url, "second")
    check_runtime_tab(second, "second", second_url, "primary")

    open_marked(primary, "clean")
    primary.text("#clean-loaded", "Clean document")
    for kind in ("console", "exceptions"):
        clean = primary.array("runtime", kind)
        require(clean == [], (kind, clean))
    check_runtime_tab(second, "second", second_url, "primary")
    require(
        all(
            requests[name] == 1
            for name in ("primary.html", "second.html", "clean.html")
        ),
        requests,
    )


def control(rows, label, role, context=None):
    matches = [
        row
        for row in rows
        if row["label"] == label
        and row["role"] == role
        and (context is None or context in row.get("context", ""))
    ]
    require(len(matches) == 1, (label, role, context, matches))
    return matches[0]


def check_controls(page):
    page.open("controls.html")
    rows = page.snapshot()
    found = {label: control(rows, label, role) for label, role in CONTROLS.items()}
    for label, state, expected in (
        ("Notes", "readonly", True),
        ("Country", "disabled", True),
        ("Country", "selected", "Italy"),
        ("Subscribe", "checked", True),
    ):
        actual = found[label].get(state)
        require(type(actual) is type(expected) and actual == expected, found[label])
    start = page.calls
    page.call("fill", found["Name"]["ref"], "Sample")
    page.call("click", found["Save"]["ref"])
    page.text("#save-result", "Save: Sample")
    print(
        f"  found 6/6 labeled controls; fill, save and visible proof: {page.calls - start} commands"
    )


def edit_ref(page, item):
    return control(page.snapshot(), "Edit", "button", f"Item {item}")["ref"]


def is_stale(result):
    error = result.stderr.lower()
    return (
        result.returncode > 0
        and not result.stdout
        and ("stale" in error or "detached" in error)
    )


def check_edits(page):
    page.open("edits.html")
    rows = page.snapshot()
    control(rows, "Edit", "button", "Item A")
    old_b = control(rows, "Edit", "button", "Item B")["ref"]
    page.count("#items button", 2)
    page.call("click", "#prepend")
    page.text("#order", "Rows: New,A,B")
    page.count("#items button", 3)

    prior = page.run("click", old_b)
    page.text("#edits", "Edits: none" if prior.returncode else "Edits: B")
    require(prior.returncode == 0 or is_stale(prior), prior)
    current_b = edit_ref(page, "B")
    page.call("click", current_b)
    expected = "Edits: B" if prior.returncode else "Edits: B,B"
    page.text("#edits", expected)

    page.call("click", "#replace")
    page.text("#replacement", "Replaced B")
    replacement_b = edit_ref(page, "B")
    detached = page.run("click", current_b)
    page.text("#edits", expected)
    require(is_stale(detached), detached)

    page.open("edits-next.html")
    new_b = edit_ref(page, "B")
    previous_document = page.run("click", replacement_b)
    page.text("#edits", "Edits: none")
    require(is_stale(previous_document), previous_document)
    page.call("click", new_b)
    page.text("#edits", "Edits: B")


def check_blocked(page):
    page.open("blocked.html")
    page.count(".duplicate", 2)
    page.count("#missing", 0)
    expected = "Values: fixed,first,second; Clicks: none"
    page.call("click", "#inspect")
    page.text("#outcome", expected)
    failures = []
    for args in (
        ("click", "#disabled"),
        ("click", "#covered"),
        ("fill", "#readonly", "changed"),
        ("fill", ".duplicate", "changed"),
    ):
        result = page.run(*args)
        page.call("click", "#inspect")
        actual = page.call("get", "text", "#outcome")
        rejected = result.returncode > 0 and not result.stdout and result.stderr.strip()
        if not rejected or actual != expected:
            failures.append((result, actual))
    require(not failures, failures)


def check_waits(page, pending, release):
    try:
        url = page.open("waits.html")
        require(pending.wait(3), "The document did not request the held image")
        page.wait("--url", url)
        page.wait("--load", "interactive")
        page.wait("--text", "Wait screen arrived")
        page.wait("--load", "complete", timeout_ms=350, expires=True)
    finally:
        release.set()
    page.wait("--load", "complete")
    page.count("#subject", 1)
    page.wait("#subject")
    for predicate in (
        ("#missing",),
        ("--visible", "#subject"),
        ("--text", "Waiting target"),
        ("--url", "/not-navigated"),
    ):
        page.wait(*predicate, timeout_ms=350, expires=True)
    page.call("click", "#show")
    page.wait("--visible", "#subject")
    page.wait("--text", "Waiting target")
    page.wait("--ready", "#subject", timeout_ms=350, expires=True)
    page.call("click", "#enable")
    page.wait("--ready", "#subject")
    page.text("#ready-state", "Enabled")


def check_settled_title(page):
    """After `open` returns, URL and title must already describe the new document."""
    page.open("controls.html")
    url = f"{page.origin}/clean.html"
    page.call("open", url)  # The server delays this document by 0.65 s.
    url_now, title_now = page.call("get", "url"), page.call("get", "title")
    require(
        (url_now, title_now) == (url, "Clean fixture"),
        f"Unsettled after open: {url_now!r} with title {title_now!r}",
    )
    page.text("#clean-loaded", "Clean document")


def check_slow_document(page):
    """A read waits for a document that takes longer than Browser's own 3 s."""
    page.open("controls.html")
    page.call("open", f"{page.origin}/slow.html")
    title = page.call("get", "title")
    require(title == "Slow fixture", title)


def record_case(failures, name, action, *args):
    try:
        action(*args)
    except (
        AssertionError,
        KeyError,
        ValueError,
        OSError,
        subprocess.SubprocessError,
    ) as error:
        failures.append(name)
        print(f"FAIL {name}: {error}", flush=True)
    else:
        print(f"PASS {name}", flush=True)


def check_diagnostics(page, other, backend, tls):
    capabilities = json.loads(page.call("--json", "capabilities"))
    require(capabilities["backend"] == backend, capabilities)
    commands = capabilities["commands"]
    require("failed-requests" in commands, commands)
    page.open_attempted = other.open_attempted = True
    page.call("open", page.origin + "/failures.html")
    page.wait("#finished", timeout_ms=8000)
    other.call("open", other.origin + "/network-clean.html")
    other.wait("#network-clean", timeout_ms=8000)
    rows = page.array("failed-requests")
    require(all(set(row) == {"url", "method", "status", "error"} for row in rows), rows)
    actual = {(row["url"], row["method"], row["status"], row["error"]) for row in rows}
    require(
        actual
        == {
            (page.origin + "/unavailable", "GET", 503, None),
            (page.origin + "/disconnect", "GET", None, "network"),
            (tls + "/cert", "GET", None, "tls"),
        },
        rows,
    )
    require(not other.array("failed-requests"), "Cross-tab failure leak")
    for kind in ("console", "exceptions"):
        if f"runtime {kind}" not in commands:
            result = page.run("--json", "runtime", kind)
            require(
                result.returncode
                and not result.stdout
                and "unavailable" in result.stderr,
                result,
            )
    if "snapshot --scope" not in commands:
        for flags in (("--scope", "#missing"), ("--diff",)):
            result = page.run("snapshot", "-ic", *flags)
            require(
                result.returncode
                and not result.stdout
                and "snapshot_refs" in result.stderr,
                result,
            )
        print("  unsupported scope and diff rejected without returning full snapshots")
    page.call("open", page.origin + "/network-clean.html")
    page.wait("#network-clean", timeout_ms=8000)
    require(not page.array("failed-requests"), "Previous-document failure leak")
    print(
        "  HTTP 503, disconnect, TLS, sanitized URLs, clean second tab and navigation"
    )


def exercise(binary, backend, env, socket, failures, args, sessions):
    from daemon_native import check_native, check_screenshots, check_viewport

    with (
        untrusted_origin() as tls,
        serve_pages(tls) as (origin, requests, pending, release),
    ):
        primary, second = (Page(binary, backend, env, socket, origin) for _ in range(2))
        sessions += [primary.session, second.session]
        try:
            record_case(
                failures,
                "network diagnostics",
                check_diagnostics,
                primary,
                second,
                backend,
                tls,
            )
            record_case(failures, "viewport and encoding", check_viewport, primary)
            if args.diagnostics_only:
                commands = json.loads(primary.call("--json", "capabilities"))[
                    "commands"
                ]
                if not {"runtime console", "runtime exceptions"}.issubset(commands):
                    print("NOT PROVEN: daemon does not advertise both runtime queries")
                    open_marked(primary, "primary")
                    open_marked(primary, "clean")
                    print("PASS delayed navigation and cached title update")
                    return
            record_case(
                failures,
                "runtime and clean navigation",
                check_runtime,
                primary,
                second,
                requests,
            )
            if args.diagnostics_only:
                return
            record_case(failures, "six controls and states", check_controls, primary)
            record_case(
                failures, "repeated Edit and stale references", check_edits, primary
            )
            record_case(failures, "blocked actions and counts", check_blocked, primary)
            record_case(
                failures, "settled title after open", check_settled_title, primary
            )
            record_case(failures, "read of a slow document", check_slow_document, primary)
            record_case(
                failures,
                "wait predicates and timeouts",
                check_waits,
                primary,
                pending,
                release,
            )
            record_case(
                failures, "100 Edit controls", daemon_controls.check_dense, primary
            )
            record_case(
                failures,
                "scope, diff and role",
                daemon_controls.check_scope,
                primary,
                second,
            )
            if args.find_config:
                record_case(
                    failures,
                    "synthetic semantic find",
                    daemon_controls.check_find,
                    primary,
                    args.find_config,
                )
            record_case(failures, "native actions", check_native, primary)
            record_case(failures, "screenshots", check_screenshots, primary)
            for name, check in (*daemon_results.CASES, *pointer_cases.CASES):
                record_case(failures, name, check, primary)
        finally:
            for name, page in (("primary", primary), ("second", second)):
                if page.open_attempted and not args.diagnostics_only:
                    record_case(failures, f"close {name} session", page.close)
                    print(
                        f"  {name}: {page.calls} CLI commands including checks and cleanup"
                    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--browser", choices=tuple(SOCKETS), required=True)
    parser.add_argument("--diagnostics-only", action="store_true")
    parser.add_argument("--find-config", type=Path)
    parser.add_argument("--xdg-runtime-dir", type=Path, required=True)
    parser.add_argument("--xdg-state-home", type=Path, required=True)
    parser.add_argument(
        "--signer-dir",
        type=Path,
        required=True,
        help="Directory holding only the stand-in `pi` signer for the seat's pinned dummy key",
    )
    args = parser.parse_args()
    desktop = desktop_roots()
    try:
        binary = installed_binary(args.binary)
        before = desktop_metadata(*desktop)
        env, socket = private_environment(args, desktop, before)
    except (OSError, ValueError) as error:
        parser.error(str(error))

    failures, sessions = [], []
    try:
        exercise(binary, args.browser, env, socket, failures, args, sessions)
    finally:
        record_case(
            failures,
            "desktop sockets unchanged and no fixture binding in desktop stores",
            check_desktop_untouched,
            desktop,
            before,
            sessions,
        )
    if failures:
        raise SystemExit(f"{args.browser}: {len(failures)} failed checks")


if __name__ == "__main__":
    main()
