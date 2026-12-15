"""A stand-in `pi` that signs Pi capability tokens with a dummy Ed25519 key.

Private-seat tests pin the dummy key in the seat's profile and put the stand-in
first on the CLI's PATH, so they never use the real pi server key. Each mode
models one Browser verifier rule; tokens go to stdout only. The stand-in runs
with the test's own interpreter, which must provide `cryptography`.
"""

import base64
import hashlib
import sys
from pathlib import Path

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

HOST = "fixture-host"
# Pin file, relative to the seat's XDG_CONFIG_HOME, per daemon build.
PIN_PATHS = {
    "browser": "browser/signed-picker-pin.txt",
    "agent": "browser-agent/signed-picker-pin.txt",
}

SCRIPT = r"""#!PYTHON -B
import base64, hashlib, json, os, sys, time
from pathlib import Path
from cryptography.hazmat.primitives import serialization

home = Path(__file__).parent
args = sys.argv[1:]
with (home / "argv.log").open("a") as log:
    log.write(json.dumps(args) + "\n")
mode = (home / "mode").read_text()
if mode == "not_allowed":
    print("pi server: not_allowed: test", file=sys.stderr)
    sys.exit(1)
assert args[:5] == ["server", "capability", "sign", "--verifier", "browser"], args
op = dict(value.split("=", 1) for flag, value in zip(args[5::2], args[6::2]) if flag == "--op")
last = home / "last.json"
if mode == "replay":
    # The last valid token for this command; other commands' tokens do not replace it.
    print(json.loads(last.read_text())[op["command"]])
    sys.exit(0)
b64 = lambda data: base64.urlsafe_b64encode(data).rstrip(b"=").decode()
if mode == "other_tab":
    op["tab"] = str(int(op["tab"]) + 1)
if mode == "other_instance":
    op["instance"] = "other-instance"
if mode == "other_command":
    op["command"] = "list" if op["command"] != "list" else "url"
if mode == "other_argument":
    op["argument"] = hashlib.sha256(b"other").hexdigest()
issued = int(time.time() * 1000) + {"future": 10_000, "before_start": -120_000}.get(mode, 0)
lifetime = 120_000 if mode == "long_window" else 60_000
payload = json.dumps({
    "v": 1, "host": "HOST", "fingerprint": (home / "fingerprint").read_text(),
    "verifier": "browser", "capability": "picker" if mode == "picker" else "browser",
    "sessionId": "s1", "sessionName": "Fixture", "rootRef": "HOST/s1", "op": op,
    "nonce": b64(os.urandom(16)), "issuedAtMs": issued, "expiresAtMs": issued + lifetime,
}).encode()
pem = (home / ("wrong.pem" if mode == "wrong_key" else "key.pem")).read_bytes()
key = serialization.load_pem_private_key(pem, None)
token = "pcap1." + b64(payload) + "." + b64(key.sign(b"pi-capability-v1\n" + payload))
with (home / "issued.log").open("a") as log:
    log.write(token + "\n")
if mode == "valid":
    saved = json.loads(last.read_text()) if last.exists() else {}
    last.write_text(json.dumps({**saved, op["command"]: token}))
print(token)
""".replace("HOST", HOST).replace("PYTHON", sys.executable)


class Signer:
    """A private directory holding the stand-in `pi`, its dummy keys and logs."""

    def __init__(self, home: Path):
        self.home = home
        key = Ed25519PrivateKey.generate()
        raw = key.public_key().public_bytes(
            serialization.Encoding.Raw, serialization.PublicFormat.Raw
        )
        digest = base64.b64encode(hashlib.sha256(raw).digest()).rstrip(b"=")
        fingerprint = "SHA256:" + digest.decode()
        self.pin_text = (
            f"{fingerprint}\ned25519 {base64.b64encode(raw).decode()} {HOST}\n"
        )
        pem = serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8
        plain = serialization.NoEncryption()
        (home / "key.pem").write_bytes(key.private_bytes(*pem, plain))
        wrong = Ed25519PrivateKey.generate()
        (home / "wrong.pem").write_bytes(wrong.private_bytes(*pem, plain))
        (home / "fingerprint").write_text(fingerprint)
        script = home / "pi"
        script.write_text(SCRIPT)
        script.chmod(0o700)
        self.mode("valid")

    def mode(self, mode):
        (self.home / "mode").write_text(mode)

    def pin(self, config_home: Path, backend: str):
        path = Path(config_home) / PIN_PATHS[backend]
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(self.pin_text)

    def calls(self):
        log = self.home / "argv.log"
        return log.read_text().splitlines() if log.exists() else []

    def tokens(self):
        log = self.home / "issued.log"
        return log.read_text().split() if log.exists() else []

    def leaked(self, outputs, roots):
        """Locations (never token text) that contain an issued token or its signature."""
        secrets = [
            part for token in self.tokens() for part in (token, token.split(".")[2])
        ]
        texts = [*outputs, *self.calls()]
        found = [
            f"output {i}"
            for i, text in enumerate(texts)
            if any(s in text for s in secrets)
        ]
        for root in roots:
            for path in Path(root).rglob("*"):
                if path.is_file() and not path.is_symlink():
                    data = path.read_bytes()
                    if any(s.encode() in data for s in secrets):
                        found.append(str(path))
        return found


def cli_env(seat, signer):
    """The CLI's whole environment: the seat's runtime and state, the stand-in signer only."""
    env = {name: seat.env[name] for name in ("XDG_RUNTIME_DIR", "XDG_STATE_HOME")}
    env["PATH"] = str(signer.home)
    return env
