"""Signed daemon operations in a private seat: the installed Browser or Agent, a dummy pinned key.

Checks each Browser verifier rule with real page effects: a rejected operation
leaves the page unchanged. Attach reads files by path; no portal, no form submit.
  /usr/bin/python -B tests/daemon_signing_seat.py --browser browser \
      --scripts target/browser-fixtures/scripts \
      --binary /home/osso/.cargo/bin/browser-cli --app /home/osso/.local/libexec/browser/bin/browser
"""

import argparse
import hashlib
import json
import os
import socket
import subprocess
import sys
import tempfile
from pathlib import Path

PAGE = """<!doctype html><title>Signed</title>
<form id="form"><button type="button" id="b">Click</button>
<input id="t" value="initial"><input type="file" id="f"><input type="file" id="many" multiple></form>
<output id="state"></output>
<script>
let clicks = 0, submits = 0;
const names = (input) => [...input.files].map((x) => x.name + ':' + x.size).join(',') || 'none';
const show = () => document.getElementById('state').textContent =
    `clicks=${clicks} text=${t.value} files=${names(f)} many=${names(many)} submits=${submits}`;
b.onclick = () => { clicks++; show(); };
t.oninput = show; f.onchange = show; many.onchange = show;
form.onsubmit = (event) => { event.preventDefault(); submits++; show(); };
show();
</script>"""

# Signer mode → Browser's rule. Validation order: signature, version, pin,
# verifier/capability, session, operation, time, nonce.
REJECTIONS = (
    ("wrong_key", "invalid signature for pinned Pi server"),
    ("picker", "wrong verifier or capability"),
    ("other_command", "operation mismatch"),
    ("other_tab", "operation mismatch"),
    ("other_instance", "operation mismatch"),
    ("other_argument", "operation mismatch"),
    ("future", "invalid capability time window"),
    ("long_window", "invalid capability time window"),
    ("before_start", "capability predates Browser"),
)
SOCKETS = {
    "browser": "browser/shared-tab.sock",
    "agent": "browser-agent/shared-tab.sock",
}


def require(condition, message):
    if not condition:
        raise AssertionError(message)


class Fixture:
    def __init__(self, seat, args, files: Path):
        from dummy_signer import cli_env

        self.seat, self.args, self.files = seat, args, files
        self.signer = seat.signer
        self.env = cli_env(seat, self.signer)
        self.outputs = []

    def run(self, *command, cwd=None):
        result = subprocess.run(
            [
                self.args.binary,
                "--browser",
                self.args.browser,
                "--session",
                "signed",
                *command,
            ],
            check=False,
            env=self.env,
            cwd=cwd,
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.outputs += [result.stdout, result.stderr]
        return result

    def call(self, *command):
        self.signer.mode("valid")
        result = self.run(*command)
        require(result.returncode == 0, f"{command}: {result}")
        return result.stdout.strip()

    def state(self):
        return self.call("get", "text", "#state")

    def refused(self, command, mode, error):
        """Run `command` with the signer in `mode`; it fails with `error` and changes nothing."""
        before = self.state()
        self.signer.mode(mode)
        result = self.run(*command)
        require(
            (result.returncode, result.stdout, result.stderr)
            == (1, "", f"Error: {error}\n"),
            f"{command} {mode}: {result}",
        )
        after = self.state()
        require(after == before, f"{command} {mode}: page changed {before} → {after}")

    def signed_raw(self, tab, command, argument):
        """A stand-in-signed request sent straight to the socket, bypassing the CLI's path handling."""
        self.signer.mode("valid")
        digest = hashlib.sha256(argument.encode()).hexdigest()
        ops = [
            f"command={command}",
            f"tab={tab}",
            "instance=none",
            f"argument={digest}",
        ]
        signed = subprocess.run(
            [
                self.signer.home / "pi",
                "server",
                "capability",
                "sign",
                "--verifier",
                "browser",
                *(x for op in ops for x in ("--op", op)),
            ],
            check=True,
            capture_output=True,
            text=True,
            timeout=10,
        )
        request = {"tab": tab, "command": command, "argument": argument}
        return self.raw({**request, "capability": signed.stdout.strip()})

    def raw(self, request):
        """One request straight to the seat socket, bypassing the CLI's signing."""
        path = Path(self.seat.env["XDG_RUNTIME_DIR"]) / SOCKETS[self.args.browser]
        with socket.socket(socket.AF_UNIX) as stream:
            stream.settimeout(5)
            stream.connect(str(path))
            stream.sendall(json.dumps(request).encode() + b"\n")
            stream.shutdown(socket.SHUT_WR)
            return json.loads(stream.makefile().readline())


def check_unpinned(fixture, pin, url):
    pin.unlink()
    for command, name in ((("tabs", "list"), "list"), (("open", url), "new")):
        fixture.signer.mode("valid")
        result = fixture.run(*command)
        require(
            (result.returncode, result.stderr)
            == (1, f"Error: Browser {name}: unavailable\n"),
            f"unpinned {command}: {result}",
        )
    result = fixture.run("capabilities")
    require(
        (result.returncode, result.stderr)
        == (1, "Error: Browser capabilities: unavailable\n"),
        f"unpinned capabilities: {result}",
    )
    reply = fixture.raw({"tab": 0, "command": "list", "argument": ""})
    require(reply == {"ok": False, "error": "unavailable"}, f"unpinned raw: {reply}")
    print("PASS unpinned: capabilities, list, new and a raw request are unavailable")


def check_rules(fixture):
    synthetic = fixture.files / "synthetic.txt"
    operations = (
        (("click", "#b"), "Browser click"),
        (("fill", "#t", "signed"), "Browser fill"),
        (("attach", "#f", str(synthetic)), "Browser attach"),
        (("tabs", "list"), "Browser list"),
    )
    for command, prefix in operations:
        for mode, reason in REJECTIONS:
            fixture.refused(command, mode, f"{prefix}: {reason}")
        fixture.call(*command)
        fixture.refused(command, "replay", f"{prefix}: capability nonce already used")
        fixture.refused(
            command,
            "not_allowed",
            "Browser operation was not signed: pi server: not_allowed: test",
        )
    state = fixture.state()
    require(
        state == "clicks=1 text=signed files=synthetic.txt:3 many=none submits=0",
        f"accepted operations: {state}",
    )
    print(
        f"PASS click, fill, attach and list: {len(REJECTIONS)} verifier rules, replay and "
        "refused signature leave the page unchanged; each valid token applied once"
    )


def check_attach(fixture):
    files = fixture.files
    (files / "relative.txt").write_bytes(b"relative")
    (files / "large.bin").write_bytes(b"")
    os.truncate(files / "large.bin", 16 * 1024 * 1024 + 1)
    for index in range(17):
        (files / f"part{index}.txt").write_bytes(b"x")
    parts = [str(files / f"part{index}.txt") for index in range(17)]
    for command, reason in (
        (("attach", "#f", str(files / "missing.txt")), "file unavailable"),
        (("attach", "#f", str(files)), "file unavailable"),
        (("attach", "#many", *parts), "too many files"),
        (("attach", "#f", str(files / "large.bin")), "files exceed size limit"),
        (("attach", "#f", *parts[:2]), "file count does not match field"),
    ):
        fixture.refused(command, "valid", f"Browser attach: {reason}")
    before = fixture.state()
    row = next(
        t for t in json.loads(fixture.call("--json", "tabs", "list")) if t["selected"]
    )
    argument = json.dumps({"target": "#f", "files": ["relative.txt"]})
    reply = fixture.signed_raw(int(row["id"]), "attach", argument)
    require(
        reply == {"ok": False, "error": "file path must be absolute"},
        f"raw relative: {reply}",
    )
    require(fixture.state() == before, "raw relative path changed the page")
    fixture.signer.mode("valid")
    relative = fixture.run("attach", "#f", "relative.txt", cwd=files)
    require(
        (relative.returncode, relative.stdout) == (0, "✓ Attached 1 file\n"),
        f"relative: {relative}",
    )
    fixture.call("attach", "#many", *parts[:2])
    state = fixture.state()
    require(
        state
        == "clicks=1 text=signed files=relative.txt:8 many=part0.txt:1,part1.txt:1 submits=0",
        f"attach: {state}",
    )
    print(
        "PASS attach by path: daemon refuses a relative path; the CLI resolves one from its cwd; two files on a multiple field; "
        "missing, directory, 17 files, over 16 MiB and two files on a single field refused; "
        "no form submit"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", required=True, choices=tuple(SOCKETS))
    parser.add_argument("--scripts", required=True, type=Path)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--app", required=True, type=Path)
    args = parser.parse_args()
    os.environ["TMPDIR"] = "/tmp"
    sys.path.insert(0, str(args.scripts.resolve(strict=True)))
    sys.path.insert(0, str(Path(__file__).parent))
    from dummy_signer import PIN_PATHS
    from private_seat import launch
    from seat import serve_fixtures

    with (
        tempfile.TemporaryDirectory(prefix="signed-page-") as pages,
        serve_fixtures(Path(pages)) as server,
        launch(args) as seat,
    ):
        (Path(pages) / "signed.html").write_text(PAGE)
        url = f"http://localhost:{server.server_port}/signed.html"
        files = seat.out / "files"
        files.mkdir()
        (files / "synthetic.txt").write_bytes(b"abc")
        fixture = Fixture(seat, args, files)
        pin = Path(seat.env["XDG_CONFIG_HOME"]) / PIN_PATHS[args.browser]
        check_unpinned(fixture, pin, url)
        fixture.signer.pin(seat.env["XDG_CONFIG_HOME"], args.browser)
        reply = fixture.raw({"tab": 0, "command": "list", "argument": ""})
        require(
            reply == {"ok": False, "error": "capability required"}, f"unsigned: {reply}"
        )
        print("PASS pinned: a raw request without a token is refused")
        listed = json.loads(fixture.call("--json", "capabilities"))["commands"]
        require("attach" in listed, f"attach not advertised: {listed}")
        fixture.call("open", url)
        fixture.call("wait", "#state")
        check_rules(fixture)
        check_attach(fixture)
        found = fixture.signer.leaked(
            fixture.outputs, [seat.out, seat.env["XDG_RUNTIME_DIR"]]
        )
        require(not found, f"token leaked: {found}")
        print(
            f"PASS {len(fixture.signer.tokens())} tokens absent from CLI output, signer argv "
            "and seat files"
        )


if __name__ == "__main__":
    main()
