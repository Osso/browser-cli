"""Run with python tests/chromium_actions.py target/debug/browser-cli."""

import json
import os
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path
from urllib.parse import quote
from urllib.request import ProxyHandler, build_opener

PAGE = """<!doctype html><style>
#covered,#overlay {position:absolute;top:200px;left:20px;width:100px;height:50px}
@keyframes move {to {transform:translateX(100px)}}
#moving {animation:move 2s linear infinite alternate}
</style>
<input id="name"><textarea id="notes"></textarea><button id="save"><span>Save</span></button>
<button id="disabled" disabled>Disabled</button>
<button id="covered">Covered</button><button id="overlay">Overlay</button>
<input class="dup"><input class="dup"><input readonly id="locked" value="old">
<input type="file" id="file"><input type="file" id="other">
<input id="hidden" style="opacity:0"><input id="moving"><button id="later" disabled>Later</button>
<script>
window.events=[];
for (const type of ['input','change','click']) document.addEventListener(type, e=>{
  const el=e.target.closest('button,input,textarea');
  if (type==='click') events.push([el.id, e.isTrusted, document.querySelector('#name').value]);
  else events.push([el.id, type, el.files ? el.files[0].name : el.value]);
});
</script>"""


def live_target(profile, chrome):
    local = build_opener(ProxyHandler({}))
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if chrome.poll() is not None:
            raise RuntimeError("Private Chromium exited before startup")
        try:
            port, endpoint = (profile / "DevToolsActivePort").read_text().splitlines()
            base = f"http://127.0.0.1:{int(port)}"
            with local.open(base + "/json/version", timeout=1) as response:
                assert json.load(response)["webSocketDebuggerUrl"].endswith(endpoint)
            with local.open(base + "/json/list", timeout=1) as response:
                tabs = [
                    t["id"]
                    for t in json.load(response)
                    if t["type"] == "page" and t["url"] == "about:blank"
                ]
            if tabs:
                return port, tabs[0]
        except (OSError, ValueError):
            pass
        time.sleep(0.05)
    raise TimeoutError("Private Chromium did not publish a live target")


def exercise(command, env, root):
    def call(*args, error=None):
        result = subprocess.run(
            [*command, *args],
            check=False,
            env=env,
            capture_output=True,
            text=True,
            timeout=10,
        )
        if error:
            assert result.returncode != 0 and error in result.stderr, (args, result)
        else:
            assert result.returncode == 0, (args, result)
        return result.stdout

    def evaluate(js):
        return json.loads(call("eval", js))

    call("open", "data:text/html," + quote(PAGE))
    assert evaluate("window.events") == []
    upload = root / "sample.txt"
    upload.write_text("sample")
    for args, error in [
        (("click", "#disabled"), "disabled"),
        (("click", "#covered"), "covered"),
        (("click", ".dup"), "Ambiguous"),
        (("fill", ".dup", "bad"), "Ambiguous"),
        (("fill", "#locked", "bad"), "read-only"),
        (("type", "#hidden", "bad"), "not visible"),
        (("type", "#moving", "bad"), "not stable"),
        (("fill", "[type=file]", str(upload)), "Ambiguous"),
        (("attach", "[type=file]", str(upload)), "Ambiguous"),
        (("fill", "#save", "bad"), "not an editable"),
    ]:
        call(*args, error=error)
        assert evaluate("events") == []
        print("rejected", *args[:2], error)
    assert evaluate("Array.from(document.querySelectorAll('input'),el=>el.value)") == [
        "",
        "",
        "",
        "old",
        "",
        "",
        "",
        "",
    ]
    # A real pointer click focuses this private document. A page-world override
    # of the focus method would not run in the isolated controls world.
    call("click", "#save")
    assert evaluate("events.splice(0)") == [["save", True, ""]]
    evaluate(
        "document.querySelector('#name').onfocus=function(){this.replaceWith(this.cloneNode())};true"
    )
    call("fill", "#name", "wrong", error="Target changed")
    assert evaluate("[document.querySelector('#name').value, events]") == ["", []]
    print("passed: no write to replacement on focus")
    call("fill", "#name", "Sample")
    call("click", "#save")
    call("type", "#notes", "One")
    call("type", "#notes", " Two")
    call("attach", "#file", str(upload))
    call("fill", "#other", str(upload))
    assert evaluate("events") == [
        ["name", "input", "Sample"],
        ["save", True, "Sample"],
        ["notes", "input", "One"],
        ["notes", "input", "One Two"],
        ["file", "input", upload.name],
        ["file", "change", upload.name],
        ["other", "input", upload.name],
        ["other", "change", upload.name],
    ]
    print("passed: trusted Save:Sample, text append, single upload events")
    # The moving input covers this button for almost as long as a click waits.
    evaluate("moving.style.animation='none';setTimeout(()=>later.disabled=false,500)")
    call("click", "#later")
    evaluate("setTimeout(()=>document.querySelector('#locked').readOnly=false,500)")
    call("fill", "#locked", "ready")
    assert evaluate("events.slice(8)") == [
        ["later", True, "Sample"],
        ["locked", "input", "ready"],
    ]
    print("passed: delayed click and fill, no replay")
    evaluate(
        "document.querySelector('#name').oninput=function(){this.value='Sample'};true"
    )
    call("fill", "#name", "Other", error="restored the old value")
    evaluate(
        "document.querySelector('#name').oninput=function(){this.value=this.value.toUpperCase()};true"
    )
    call("fill", "#name", "Other")
    assert evaluate("document.querySelector('#name').value") == "OTHER"
    print("passed: restored value fails, formatted value succeeds")


@contextmanager
def private_chromium(binary):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        profile = root / "profile"
        env = {
            "PATH": os.environ["PATH"],
            "HOME": directory,
            "TMPDIR": directory,
            "XDG_RUNTIME_DIR": directory,
        }
        with subprocess.Popen(
            [
                "chromium",
                "--headless",
                "--disable-background-networking",
                "--disable-sync",
                "--no-first-run",
                "--remote-debugging-address=127.0.0.1",
                "--remote-debugging-port=0",
                f"--user-data-dir={profile}",
                "about:blank",
            ],
            env=env,
            stderr=root.joinpath("chrome.log").open("w"),
        ) as chrome:
            try:
                port, tab = live_target(profile, chrome)
                yield (
                    [binary, "--browser", "chromium", "--port", port, "--tab", tab],
                    env,
                    root,
                )
            except Exception:
                print((root / "chrome.log").read_text()[-1200:], file=sys.stderr)
                raise
            finally:
                chrome.terminate()
                try:
                    chrome.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    chrome.kill()


if __name__ == "__main__":
    with private_chromium(sys.argv[1]) as fixture:
        exercise(*fixture)
