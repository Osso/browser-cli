"""Exercise real WPEWebDriver actions on a private seat and synthetic pages."""

import argparse
import socket
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

from daemon_page import BLOCKED_PAGE, CONTROLS_PAGE


def exercise(seat, binary, port, origin):
    prefix = [binary, "--browser", "wpe", "--port", str(port), "--session", "fixture"]

    def call(*args, error=None):
        result = subprocess.run(
            [*prefix, *args],
            env=seat.env,
            text=True,
            capture_output=True,
            timeout=15,
            check=False,
        )
        if error:
            assert (
                result.returncode > 0 and not result.stdout and error in result.stderr
            ), result
        else:
            result.check_returncode()
        return result.stdout.strip()

    call("open", origin + "/controls.html")
    try:
        call("wait", "#name")
        call("fill", "#name", "Sample")
        call("click", "button")
        assert call("get", "text", "#save-result") == "Save: Sample"
        call("open", origin + "/blocked.html")
        call("wait", "#inspect")
        call("fill", ".duplicate", "bad", error="ambiguous")
        call("click", "#disabled", error="disabled")
        call("click", "#covered", error="does not receive pointer events")
        call("fill", "#readonly", "bad", error="read-only")
        call("click", "#inspect")
        assert (
            call("get", "text", "#outcome")
            == "Values: fixed,first,second; Clicks: none"
        )
    finally:
        call("close")
    print(
        "PASS WPE: Save: Sample; four rejected actions, no changes or clicks; closed session"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("scripts", "app", "binary"):
        parser.add_argument("--" + name, required=True, type=Path)
    args = parser.parse_args()
    sys.path.insert(0, str(args.scripts.resolve(strict=True)))
    from seat import Seat, serve_fixtures
    from webdriver_fixture import wait_for_driver

    with TemporaryDirectory() as out:
        web = Path(out) / "web"
        web.mkdir()
        (web / "controls.html").write_text(CONTROLS_PAGE)
        (web / "blocked.html").write_text(BLOCKED_PAGE)
        with socket.socket() as reserve:
            reserve.bind(("127.0.0.1", 0))
            port = reserve.getsockname()[1]
        driver = ["/usr/bin/WPEWebDriver", "--host=127.0.0.1", f"--port={port}"]
        env = {
            "LIBGL_ALWAYS_SOFTWARE": "1",
            "BROWSER_CLI_WPE_BINARY": str(args.app.resolve(strict=True)),
        }
        with (
            serve_fixtures(web) as server,
            Seat(driver, Path(out), scale=1, renderer="pixman", env=env) as seat,
        ):
            wait_for_driver(f"http://127.0.0.1:{port}")
            exercise(seat, args.binary, port, f"http://localhost:{server.server_port}")


if __name__ == "__main__":
    main()
