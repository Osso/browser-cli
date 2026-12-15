"""Signed file picker in a private desktop seat: dummy Pi key, fake portal, no live picker.

Run on aso only; the headless agent build never advertises upload:
  /usr/bin/python -B tests/daemon_picker_seat.py --scripts target/browser-fixtures/scripts \
      --binary /home/osso/.cargo/bin/browser-cli --app /home/osso/.local/libexec/browser/bin/browser
"""

import argparse
import base64
import hashlib
import os
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

HOST = "fixture-host"
FILE = b"abc"
PAGE = """<!doctype html><title>Picker</title>
<input type="file" id="f"><output id="files">Files: none</output>
<script>
const f = document.getElementById('f');
f.onchange = () => {
    const file = f.files[0];
    document.getElementById('files').textContent =
        'Files: ' + (file ? file.name + ':' + file.size : 'none');
};
</script>"""

# Stand-in for `pi server capability sign`: Pi's token format with a dummy key.
# Modes model one Browser verifier rule each; the token is printed on stdout only.
SIGNER = r"""#!/usr/bin/python -B
import base64, json, os, sys, time
from pathlib import Path
from cryptography.hazmat.primitives import serialization

home = Path(__file__).parent
with (home / "argv.log").open("a") as log:
    log.write(json.dumps(sys.argv[1:]) + "\n")
mode = (home / "mode").read_text()
if mode == "not_allowed":
    print("pi server: not_allowed: test", file=sys.stderr)
    sys.exit(1)
args = sys.argv[1:]
assert args[:5] == ["server", "capability", "sign", "--verifier", "browser"], args
op = dict(value.split("=", 1) for flag, value in zip(args[5::2], args[6::2]) if flag == "--op")
last = home / "last.json"
if mode == "replay":
    print(json.loads(last.read_text())["token"])
    sys.exit(0)
b64 = lambda data: base64.urlsafe_b64encode(data).rstrip(b"=").decode()
nonce = json.loads(last.read_text())["nonce"] if mode == "old_nonce" else b64(os.urandom(16))
if mode == "other_tab":
    op["tab"] = str(int(op["tab"]) + 1)
if mode == "other_field":
    op["field"] = "file (multiple)"
issued = int(time.time() * 1000) + {"future": 10_000, "before_start": -120_000}.get(mode, 0)
lifetime = 120_000 if mode == "long_window" else 60_000
payload = json.dumps({
    "v": 1, "host": "HOST", "fingerprint": (home / "fingerprint").read_text(),
    "verifier": "browser", "capability": "picker", "sessionId": "s1",
    "sessionName": "Fixture", "rootRef": "HOST/s1", "op": op, "nonce": nonce,
    "issuedAtMs": issued, "expiresAtMs": issued + lifetime,
}).encode()
pem = (home / ("wrong.pem" if mode == "wrong_key" else "key.pem")).read_bytes()
key = serialization.load_pem_private_key(pem, None)
token = "pcap1." + b64(payload) + "." + b64(key.sign(b"pi-capability-v1\n" + payload))
with (home / "issued.log").open("a") as log:
    log.write(token + "\n")
if mode == "valid":
    last.write_text(json.dumps({"token": token, "nonce": nonce}))
print(token)
""".replace("HOST", HOST)


def require(condition, message):
    if not condition:
        raise AssertionError(message)


class Signer:
    """A private directory holding the stand-in `pi`, its dummy keys and logs."""

    def __init__(self, home: Path):
        self.home = home
        key = Ed25519PrivateKey.generate()
        raw = key.public_key().public_bytes(
            serialization.Encoding.Raw, serialization.PublicFormat.Raw
        )
        digest = base64.b64encode(hashlib.sha256(raw).digest()).rstrip(b"=")
        self.fingerprint = "SHA256:" + digest.decode()
        self.pin = (
            f"{self.fingerprint}\ned25519 {base64.b64encode(raw).decode()} {HOST}\n"
        )
        pem = serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8
        plain = serialization.NoEncryption()
        (home / "key.pem").write_bytes(key.private_bytes(*pem, plain))
        wrong = Ed25519PrivateKey.generate()
        (home / "wrong.pem").write_bytes(wrong.private_bytes(*pem, plain))
        (home / "fingerprint").write_text(self.fingerprint)
        script = home / "pi"
        script.write_text(SIGNER)
        script.chmod(0o700)
        self.mode("valid")
        # stdout and stderr of every CLI command, scanned for tokens at the end.
        self.outputs = []

    def mode(self, mode):
        (self.home / "mode").write_text(mode)

    def calls(self):
        log = self.home / "argv.log"
        return log.read_text().splitlines() if log.exists() else []

    def tokens(self):
        log = self.home / "issued.log"
        return log.read_text().split() if log.exists() else []


class Portal:
    """A FileChooser on the seat's private bus that returns one synthetic file or cancels."""

    XML = """<node><interface name="org.freedesktop.portal.FileChooser">
<property name="version" type="u" access="read"/>
<method name="OpenFile"><arg type="s" direction="in"/><arg type="s" direction="in"/>
<arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
</interface></node>"""
    OBJECT = "/org/freedesktop/portal/desktop"

    def __init__(self, address, chosen: Path):
        from gi.repository import Gio, GLib

        self.GLib = GLib
        self.calls = []
        self.deny = False
        self.chosen = chosen
        flags = (
            Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
            | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
        )
        self.bus = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)
        interface = Gio.DBusNodeInfo.new_for_xml(self.XML).interfaces[0]
        self.bus.register_object(
            self.OBJECT,
            interface,
            self.open_file,
            lambda *_: GLib.Variant("u", 4),
            None,
        )
        reply = self.bus.call_sync(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            GLib.Variant("(su)", ("org.freedesktop.portal.Desktop", 4)),
            None,
            Gio.DBusCallFlags.NONE,
            2000,
            None,
        )
        require(reply.unpack() == (1,), f"Portal name not owned: {reply.unpack()}")
        self.loop = GLib.MainLoop()
        threading.Thread(target=self.loop.run, daemon=True).start()

    def open_file(self, connection, sender, _path, _iface, _method, params, invocation):
        GLib = self.GLib
        _, title, options = params.unpack()
        self.calls.append((title, options["accept_label"], options["multiple"]))
        client = sender[1:].replace(".", "_")
        handle = f"{self.OBJECT}/request/{client}/{options['handle_token']}"
        invocation.return_value(GLib.Variant("(o)", (handle,)))
        data = {} if self.deny else {"uris": GLib.Variant("as", [self.chosen.as_uri()])}
        connection.emit_signal(
            sender,
            handle,
            "org.freedesktop.portal.Request",
            "Response",
            GLib.Variant("(ua{sv})", (int(self.deny), data)),
        )

    def close(self):
        self.loop.quit()
        self.bus.close_sync(None)


def private_bus(seat):
    from seat import seat_processes

    for pid in seat_processes(Path(seat.env["XDG_RUNTIME_DIR"])):
        try:
            environ = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
        except OSError:
            continue
        for entry in environ:
            if entry.startswith(b"DBUS_SESSION_BUS_ADDRESS="):
                return entry.split(b"=", 1)[1].decode()
    raise RuntimeError("No private seat bus")


def cli(seat, args, signer, *command):
    env = {name: seat.env[name] for name in ("XDG_RUNTIME_DIR", "XDG_STATE_HOME")}
    env["PATH"] = str(signer.home)
    result = subprocess.run(
        [args.binary, "--browser", "browser", "--session", "picker", *command],
        check=False,
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )
    signer.outputs += [result.stdout, result.stderr]
    return result


def leaked(signer, outputs, roots):
    """Locations (never token text) that contain a dummy token or its signature.

    The stand-in signer keeps its dummy-key tokens in its own private temporary
    directory, outside the scanned roots, only so this scan knows what to look for.
    """
    secrets = [
        part for token in signer.tokens() for part in (token, token.split(".")[2])
    ]
    texts = [*outputs, *signer.calls()]
    found = [
        f"output {i}" for i, text in enumerate(texts) if any(s in text for s in secrets)
    ]
    for root in roots:
        for path in Path(root).rglob("*"):
            if path.is_file() and not path.is_symlink():
                data = path.read_bytes()
                if any(s.encode() in data for s in secrets):
                    found.append(str(path))
    return found


def run_cases(seat, args, signer, portal, origin):
    outputs = []

    def attach(case, mode, expected_error=None, deny=False):
        signer.mode(mode)
        portal.deny = deny
        before = len(portal.calls)
        # A distinct URL per case: reopening the same URL can return before the new document commits.
        url = f"{origin}/picker.html?case={len(outputs)}"
        opened = cli(seat, args, signer, "open", url)
        require(opened.returncode == 0, opened.stderr)
        for wait in (("--url", url), ("--load", "complete"), ("#f",)):
            waited = cli(seat, args, signer, "wait", *wait)
            require(waited.returncode == 0, f"{case}: wait {wait}: {waited.stderr}")
        result = cli(seat, args, signer, "attach", "#f")
        outputs.extend([result.stdout, result.stderr])
        files = cli(seat, args, signer, "get", "text", "#files").stdout.strip()
        calls = portal.calls[before:]
        if expected_error is None:
            require(
                (result.returncode, result.stdout, result.stderr)
                == (0, "✓ Attached 1 file\n", ""),
                f"{case}: {result}",
            )
            require(files == "Files: synthetic.txt:3", f"{case}: page shows {files}")
        else:
            reasons = (
                expected_error
                if isinstance(expected_error, tuple)
                else (expected_error,)
            )
            require(
                result.returncode == 1
                and result.stdout == ""
                and result.stderr in {f"Error: {r}\n" for r in reasons},
                f"{case}: {result}",
            )
            require(files == "Files: none", f"{case}: page changed to {files}")
        return result, calls

    title = (
        f'Share files with {origin} — Pi "Fixture" ("s1") — field "file", target "#f"'
    )
    shown = [(title, "Share", False)]
    _, calls = attach("valid token", "valid")
    require(calls == shown, f"valid token: portal calls {calls}")
    for case, mode, reason in (
        ("old token on a new challenge", "replay", "picker operation mismatch"),
        (
            "current operation with a used nonce",
            "old_nonce",
            "capability nonce already used",
        ),
        ("other signing key", "wrong_key", "invalid signature for pinned Pi server"),
        ("token issued in the future", "future", "invalid capability time window"),
        (
            "token issued before Browser started",
            "before_start",
            "capability predates Browser",
        ),
        ("lifetime over 60 s", "long_window", "invalid capability time window"),
        ("token for another tab", "other_tab", "picker operation mismatch"),
        ("token for another field", "other_field", "picker operation mismatch"),
    ):
        reasons = reason if isinstance(reason, tuple) else (reason,)
        _, calls = attach(
            case, mode, tuple(f"Browser approve_pick: {r}" for r in reasons)
        )
        require(calls == [], f"{case}: portal opened {calls}")
    _, calls = attach(
        "refused signature",
        "not_allowed",
        "Picker approval was not signed: pi server: not_allowed: test",
    )
    require(calls == [], f"refused signature: portal opened {calls}")
    _, calls = attach(
        "portal cancel", "valid", "Browser approve_pick: denied", deny=True
    )
    require(calls == shown, f"portal cancel: portal calls {calls}")
    _, calls = attach("valid token after rejections", "valid")
    require(calls == shown, f"recovery: portal calls {calls}")
    return outputs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scripts", required=True, type=Path)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--app", required=True, type=Path)
    args = parser.parse_args()
    args.browser = "browser"
    os.environ["TMPDIR"] = "/tmp"
    sys.path.insert(0, str(args.scripts.resolve(strict=True)))
    sys.path.insert(0, str(Path(__file__).parent))
    from private_seat import launch
    from seat import serve_fixtures

    with (
        tempfile.TemporaryDirectory(prefix="picker-signer-") as home,
        tempfile.TemporaryDirectory(prefix="picker-page-") as pages,
        serve_fixtures(Path(pages)) as server,
        launch(args) as seat,
    ):
        signer = Signer(Path(home))
        (Path(pages) / "picker.html").write_text(PAGE)
        origin = f"http://localhost:{server.server_port}"
        chosen = seat.out / "synthetic.txt"
        chosen.write_bytes(FILE)
        portal = Portal(private_bus(seat), chosen)
        try:
            listed = cli(seat, args, signer, "capabilities").stdout.splitlines()
            require("attach" not in listed, "attach advertised without a pin")
            opened = cli(seat, args, signer, "open", f"{origin}/picker.html")
            require(opened.returncode == 0, opened.stderr)
            refused = cli(seat, args, signer, "attach", "#f")
            require(
                (refused.returncode, refused.stderr)
                == (1, "Error: Browser pick_files: unavailable\n"),
                f"unpinned: {refused}",
            )
            require(
                signer.calls() == [] and portal.calls == [],
                "unpinned: signed or picked",
            )
            print("PASS unpinned Browser refuses before signing or opening the portal")

            pin = (
                Path(seat.env["XDG_CONFIG_HOME"]) / "browser" / "signed-picker-pin.txt"
            )
            pin.parent.mkdir(parents=True, exist_ok=True)
            pin.write_text(signer.pin)
            listed = cli(seat, args, signer, "capabilities").stdout.splitlines()
            require("attach" in listed, f"attach not advertised with a pin: {listed}")
            run_cases(seat, args, signer, portal, origin)
            print(
                "PASS signed picker: valid, replayed, reused nonce, wrong key, time window, "
                "other tab or field, refused signature, portal cancel and recovery"
            )
            found = leaked(
                signer, signer.outputs, [seat.out, seat.env["XDG_RUNTIME_DIR"]]
            )
            require(not found, f"token leaked: {found}")
            print(
                f"PASS {len(signer.tokens())} tokens absent from CLI output, argv and seat files"
            )
        finally:
            portal.close()


if __name__ == "__main__":
    main()
