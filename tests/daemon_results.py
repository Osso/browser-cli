"""Key, popup, field, download and full-page cases for the private daemon page fixture."""

import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory

import save_secret

PASSWORD = "synthetic-secret"
REPORT = b"synthetic report\n" * 4096
# All tabs share the engine clipboard, so these could expose text copied in another tab.
CLIPBOARD_KEYS = (
    "Control+c",
    "ctrl+X",
    "Control+v",
    "Control+Shift+v",
    "Control+Alt+c",
    "Control+Insert",
    "Shift+Insert",
    "Shift+Delete",
)
FULL_WIDTH, FULL_HEIGHT = 1200, 3000
TOP, BOTTOM = bytes((40, 112, 72)), bytes((64, 80, 160))

PAGES = {
    "keys.html": """<!doctype html><title>Keys</title><p>Keys</p>
<input id="first" value="first"><input id="second" value="second">
<output id="focus">none</output><output id="keys"></output>
<script>
const keys = [], focus = document.querySelector('#focus');
document.addEventListener('focusin', ({target}) => { focus.textContent = target.id; });
document.addEventListener('keydown', event => {
    if (['Control', 'Shift', 'Alt', 'Meta'].includes(event.key)) return;
    const held = ['ctrl', 'shift', 'alt', 'meta'].filter(name => event[name + 'Key']);
    keys.push([...held, event.key].join('+'));
    document.querySelector('#keys').textContent = keys.join(' ');
});
</script>""",
    "opener.html": """<!doctype html><title>Opener</title><p>Opener</p>
<a id="blank" href="popup.html" target="_blank">New tab</a>
<button id="script" onclick="window.open('popup.html')">Script</button>
<button id="later" onclick="setTimeout(() => window.open('popup.html'), 700)">Later</button>
<button id="plain" onclick="this.textContent = 'Done'">Plain</button>
<button id="alert" onclick="alert('Synthetic alert')">Alert</button>
<a id="away" href="popup.html">Away</a>""",
    "popup.html": "<!doctype html><title>Popup</title><p>Popup page</p>",
    "fields.html": f"""<!doctype html><title>Fields</title><p>Fields</p>
<input id="name" value="initial" data-empty="">
<textarea id="notes">Draft</textarea>
<select id="country"><option value="it">Italy</option><option value="fr" selected>France</option></select>
<input id="hidden" type="hidden" value="hidden value">
<input class="twice" value="1"><input class="twice" value="2">
<div id="secret"><input id="password" type="password" value="{PASSWORD}"></div>
<div id="rich"><b>Bold</b> text</div>
<input id="range" type="range" min="0" max="10" step="2" value="4">
<output id="events">none</output>
<script>
const events = [];
for (const type of ['input', 'change'])
    document.querySelector('#range').addEventListener(type, ({{target}}) => {{
        events.push(type + ':' + target.value);
        document.querySelector('#events').textContent = events.join(' ');
    }});
</script>""",
    "new-key.html": save_secret.PAGE,
    "downloads.html": """<!doctype html><title>Downloads</title><p>Downloads</p>
<a id="report" href="report.bin?private-query" download>Report</a>
<a id="late" href="late.bin">Late</a>
<a id="nothing" href="no-content">Nothing</a>
<button id="count" onclick="this.textContent = ++clicks">0</button>
<script>let clicks = 0;</script>""",
    "report.bin": REPORT.decode(),
    "late.bin": REPORT.decode(),
    "full.html": f"""<!doctype html><title>Full</title>
<style>html {{ scrollbar-width: none; }} body {{ margin: 0; width: {FULL_WIDTH}px; height: {FULL_HEIGHT}px; }}
div {{ position: absolute; left: 0; width: 100px; height: 40px; }}</style>
<p style="margin: 0 0 0 200px">Full</p>
<div style="top: 0; background: #287048"></div>
<div style="top: {FULL_HEIGHT - 40}px; background: #4050a0"></div>
<output id="scroll" style="position: absolute; top: 60px"></output>
<script>setInterval(() => {{
    document.querySelector('#scroll').textContent = `${{scrollX}},${{scrollY}} ${{innerWidth}}x${{innerHeight}}`;
}}, 50);</script>""",
}


def require(condition, detail):
    if not condition:
        raise AssertionError(detail)


def refused(page, reason, *args):
    result = page.run(*args)
    require(
        result.returncode == 1 and not result.stdout and reason in result.stderr,
        (args, reason, result),
    )


def read_json(page, *args):
    return json.loads(page.call("--json", *args))


def check_keys(page):
    page.open("keys.html")
    page.call("click", "#second")
    page.text("#focus", "second")
    page.call("press", "Control+a")
    page.call("press", "x")
    require(page.call("get", "value", "#second") == "x", "Control+a did not select")
    page.call("press", "Shift+a")
    require(page.call("get", "value", "#second") == "xA", "Shift+a did not type A")
    page.call("press", "shift+TAB")
    page.text("#focus", "first")
    page.call("press", "Control+Shift+F9")
    page.call("press", "Alt+Meta+k")
    for key in ("Hyper+a", "Control+", "Control+nokey", *CLIPBOARD_KEYS):
        refused(page, "unsupported key", "press", key)
    page.text("#keys", "ctrl+a x shift+A shift+Tab ctrl+shift+F9 alt+meta+k")
    require(page.call("get", "value", "#second") == "xA", "A refused key changed text")


def own_tab(page):
    return next(row["id"] for row in page.array("tabs", "list") if row["selected"])


def check_opened_row(page, row, opener):
    require(row["url"] in ("", "about:blank", f"{page.origin}/popup.html"), row)
    popup = str(row["id"])
    page.in_tab(popup, "wait", "#arrived-popup")
    require(page.in_tab(popup, "get", "title") == "Popup", row)
    listed = {tab["id"]: tab for tab in page.array("tabs", "list")}
    require(listed[popup].get("opener") == opener, listed[popup])
    require("opener" not in listed[opener], listed[opener])
    page.in_tab(popup, "close")


def check_opened(page):
    page.open("opener.html")
    opener = own_tab(page)
    for target in ("#blank", "#script"):
        opened = read_json(page, "click", target)["opened"]
        require(len(opened) == 1, (target, opened))
        check_opened_row(page, opened[0], opener)
        require(page.call("get", "title") == "Opener", "The session left its tab")

    before = {row["id"] for row in page.array("tabs", "list")}
    for target in ("#later", "#plain"):
        require(read_json(page, "click", target) == {"opened": []}, target)
    page.wait("--text", "Done")
    page.call("wait", "1200")
    late = [row for row in page.array("tabs", "list") if row["id"] not in before]
    require(len(late) == 1, late)
    check_opened_row(page, late[0], opener)

    require(read_json(page, "click", "#alert") == {"opened": []}, "#alert")
    dialog = read_json(page, "dialog", "show")
    require(dialog["text"] == "Synthetic alert", dialog)
    page.call("dialog", "accept", dialog["id"])
    require(read_json(page, "click", "#away") == {"opened": []}, "#away")
    page.wait("#arrived-popup")


def check_fields(page):
    page.open("fields.html")
    for target, value in (
        ("#name", "initial"),
        ("#notes", "Draft"),
        ("#country", "fr"),
        ("#hidden", "hidden value"),
        ("#range", "4"),
    ):
        actual = page.call("get", "value", target)
        require(actual == value, (target, actual))
    page.call("fill", "#name", "changed")
    require(page.call("get", "value", "#name") == "changed", "value is not live")
    require(read_json(page, "get", "attr", "#name", "value") == "initial", "attr")
    require(read_json(page, "get", "attr", "#name", "data-empty") == "", "empty attr")
    require(read_json(page, "get", "attr", "#name", "missing") is None, "absent attr")
    html = page.call("get", "html", "#rich")
    require(html == "<b>Bold</b> text", html)
    refused(page, "invalid argument", "get", "value", "#rich")
    for command in (("value", ".twice"), ("html", ".twice"), ("attr", ".twice", "id")):
        refused(page, "ambiguous target", "get", *command)
    refused(page, "target not found", "get", "value", "#nowhere")

    refused(page, "denied", "get", "value", "#password")
    for name in ("value", "VALUE"):
        refused(page, "denied", "get", "attr", "#password", name)
    for target in ("#secret", "body"):
        html = page.call("get", "html", target)
        require('id="password"' in html and PASSWORD not in html, f"{target} html")

    for value in ("5", "12", "-2", "high", ""):
        refused(page, "invalid argument", "fill", "#range", value)
    page.text("#events", "none")
    page.call("fill", "#range", "8")
    require(page.call("get", "value", "#range") == "8", "range value")
    page.text("#events", "input:8 change:8")


def check_save_secret(page):
    page.open("new-key.html")
    with TemporaryDirectory() as directory:
        save_secret.check(page, Path(directory))


def check_downloads(page):
    # The seat's own user-dirs.dirs selects this directory; see private_seat.launch.
    directory = Path(os.environ["XDG_CONFIG_HOME"]).parent / "downloads"
    page.open("downloads.html")
    require(page.array("downloads") == [], "A new document has downloads")
    paths, after = [], ()
    # The server delays the last response past the click reply.
    for target, name in (
        ("#report", "report.bin"),
        ("#report", "report.bin"),
        ("#late", "late.bin"),
    ):
        page.call("click", target)
        rows = read_json(page, "downloads", "--wait", "--timeout-ms", "5000", *after)
        require(len(rows) == len(paths) + 1, rows)
        row = rows[-1]
        after = ("--after", row["id"])
        require(
            (row["state"], row["bytes"], row["error"])
            == ("finished", len(REPORT), None),
            row,
        )
        require(row["url"] == f"{page.origin}/{name}", row)
        path = Path(row["path"])
        require(path.parent == directory and path.read_bytes() == REPORT, row)
        paths.append(path)
    require(paths[0].name == "report.bin" and len(set(paths)) == 3, paths)
    files = sorted(directory.iterdir())
    require(files == sorted(paths), files)

    # Neither the attachment above nor a 204 replaces the document.
    page.call("click", "#count")
    page.text("#count", "1")
    page.call("click", "#nothing")
    page.call("wait", "500")
    page.call("click", "#count")
    page.text("#count", "2")


def check_full(page):
    from daemon_native import capture_png, pixel

    page.open("full.html")
    page.call("scroll", "down", "300")
    page.call("wait", "200")
    before = page.call("get", "text", "#scroll")
    require(before.startswith("0,300 "), before)
    with TemporaryDirectory() as directory:
        (width, height), rows = capture_png(page, Path(directory), "full", "--full")
    page.call("wait", "200")
    page.text("#scroll", before)
    require(width >= FULL_WIDTH and height == FULL_HEIGHT, (width, height))
    for y, color in ((20, TOP), (FULL_HEIGHT - 20, BOTTOM)):
        require(pixel(rows, 50, y) == color, (y, pixel(rows, 50, y)))


CASES = (
    ("key combinations", check_keys),
    ("opened tabs", check_opened),
    ("field reads and range", check_fields),
    ("save-secret", check_save_secret),
    ("downloads", check_downloads),
    ("full-page screenshot", check_full),
)
