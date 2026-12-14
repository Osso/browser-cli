"""Start the installed browser on a disposable headless seat for CLI acceptance."""

import argparse
import json
import os
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path


def call(seat, args, *command):
    env = {name: seat.env[name] for name in ("XDG_RUNTIME_DIR", "XDG_STATE_HOME")}
    result = subprocess.run(
        [args.binary, "--browser", args.browser, "--session", "fixture", *command],
        check=False,
        env=env,
        capture_output=True,
        text=True,
        timeout=10,
    )
    if result.returncode:
        raise RuntimeError(result.stderr)
    return result.stdout.strip()


@contextmanager
def launch(args):
    from seat import Seat

    with tempfile.TemporaryDirectory(prefix="private-bcli-") as directory:
        out = Path(directory)
        with Seat(
            [str(args.app)],
            out,
            scale=1,
            renderer="pixman",
            env={"LIBGL_ALWAYS_SOFTWARE": "1"},
        ) as seat:
            runtime = Path(seat.env["XDG_RUNTIME_DIR"])
            service = "browser-agent" if args.browser == "agent" else "browser"
            deadline = time.monotonic() + 15
            while not (runtime / service / "shared-tab.sock").is_socket():
                if not seat.alive() or time.monotonic() >= deadline:
                    raise RuntimeError(f"Private {service} did not start")
                time.sleep(0.1)
            yield seat


def dimensions(args):
    from seat import serve_fixtures

    if args.browser != "browser":
        raise ValueError(
            "The dimensions probe requires the full browser's eval operation"
        )
    with (
        tempfile.TemporaryDirectory() as directory,
        serve_fixtures(Path(directory)) as server,
    ):
        root = Path(directory)
        (root / "index.html").write_text(
            '<title>Local dimensions</title><img id="art" src="art.svg">'
        )
        (root / "art.svg").write_text(
            '<svg xmlns="http://www.w3.org/2000/svg" width="37" height="23"/>'
        )
        url = f"http://localhost:{server.server_port}/index.html"
        for run in (1, 2):
            with launch(args) as seat:
                call(seat, args, "open", url)
                call(seat, args, "wait", "#art")
                call(seat, args, "snapshot", "-ic")
                result = json.loads(
                    call(
                        seat,
                        args,
                        "eval",
                        "(() => {const img=document.querySelector('#art'); return [img.complete,img.naturalWidth,img.naturalHeight,localStorage.getItem('synthetic')]})()",
                    )
                )
                assert result == [True, 37, 23, None], result
                if run == 1:
                    marker = call(
                        seat,
                        args,
                        "eval",
                        "localStorage.setItem('synthetic','previous');localStorage.getItem('synthetic')",
                    )
                    assert json.loads(marker) == "previous"
                print(f"PASS private seat {run}: {result}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--scripts",
        required=True,
        type=Path,
        help="Browser project's scripts directory",
    )
    parser.add_argument("--browser", required=True, choices=("browser", "agent"))
    parser.add_argument(
        "--binary", required=True, type=Path, help="Installed browser-cli"
    )
    parser.add_argument(
        "--app", required=True, type=Path, help="Installed browser build"
    )
    parser.add_argument(
        "--find-config",
        type=Path,
        help="Opt in to the synthetic proxy test using this absolute XDG config directory",
    )
    parser.add_argument(
        "--diagnostics-only",
        action="store_true",
        help="Test daemon network failures in two disposable tabs",
    )
    parser.add_argument(
        "--dimensions",
        action="store_true",
        help="Run only the synthetic storage and image isolation probe",
    )
    args = parser.parse_args()
    # WebKit's sandbox maps /var/tmp itself. Keep the private bus and XDG roots outside it.
    os.environ["TMPDIR"] = "/tmp"
    sys.path.insert(0, str(args.scripts.resolve(strict=True)))
    if args.dimensions:
        dimensions(args)
        return
    with launch(args) as seat:
        runner = Path(__file__).with_name("daemon_page.py")
        subprocess.run(
            [
                sys.executable,
                "-B",
                runner,
                *(["--diagnostics-only"] if args.diagnostics_only else []),
                *(["--find-config", args.find_config] if args.find_config else []),
                "--binary",
                args.binary,
                "--browser",
                args.browser,
                "--xdg-runtime-dir",
                seat.env["XDG_RUNTIME_DIR"],
                "--xdg-state-home",
                seat.env["XDG_STATE_HOME"],
            ],
            env=seat.env,
            check=True,
            timeout=180,
        )


if __name__ == "__main__":
    main()
