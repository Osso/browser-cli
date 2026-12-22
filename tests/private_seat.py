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

from dummy_signer import Signer, cli_env


def call(seat, args, *command):
    env = cli_env(seat, seat.signer)
    if command[0] != "--session":
        command = ("--session", "fixture", *command)
    result = subprocess.run(
        [args.binary, "--browser", args.browser, *command],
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

    with (
        tempfile.TemporaryDirectory(prefix="private-bcli-") as directory,
        tempfile.TemporaryDirectory(prefix="private-bcli-signer-") as signer_home,
    ):
        out = Path(directory)
        # Downloads must stay in the seat, never in the user's own directory.
        (out / "downloads").mkdir()
        (out / "config").mkdir()
        (out / "config/user-dirs.dirs").write_text(
            f'XDG_DOWNLOAD_DIR="{out}/downloads"\n'
        )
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
            seat.signer = Signer(Path(signer_home))
            seat.signer.pin(seat.env["XDG_CONFIG_HOME"], args.browser)
            yield seat


def desktop_focus(seat):
    """The focused private compositor window and each browser window's active tab."""
    from session_store import read_session

    window = json.loads(seat.run("niri", "msg", "--json", "focused-window"))
    stores = sorted(Path(seat.env["XDG_DATA_HOME"]).glob("*/session.sqlite"))
    assert len(stores) == 1, stores
    windows = read_session(stores[0].parent)["windows"]
    # A hidden agent panel's own active tab may move to a remaining agent tab.
    active = [
        (w["active_panel"], w["active_tab"], [p["hidden"] for p in w["panels"]])
        for w in windows
    ]
    tabs = {tab["id"] for w in windows for tab in w["tabs"]}
    return window and window["id"], active, tabs


def check_close_focus(seat, args):
    """Closing one session's background tab keeps window focus and the active tab."""
    from seat import serve_fixtures

    with (
        tempfile.TemporaryDirectory() as directory,
        serve_fixtures(Path(directory)) as server,
    ):
        for name in ("a", "b"):
            (Path(directory) / f"{name}.html").write_text(
                f"<title>Focus {name}</title>"
            )
        origin = f"http://localhost:{server.server_port}"
        sessions = {name: f"focus-{name}" for name in ("a", "b")}
        for name, session in sessions.items():
            call(seat, args, "--session", session, "open", f"{origin}/{name}.html")
        closing = call(seat, args, "--session", sessions["a"], "--json", "tabs", "list")
        closed = next(int(t["id"]) for t in json.loads(closing) if t["selected"])
        time.sleep(1)
        window, active, tabs = desktop_focus(seat)
        assert window is not None, "No focused private window"
        assert closed in tabs and closed not in {a[1] for a in active}, (
            closed,
            active,
        )
        call(seat, args, "--session", sessions["a"], "close")
        deadline = time.monotonic() + 5
        while closed in (after := desktop_focus(seat))[2]:
            assert time.monotonic() < deadline, f"Tab {closed} is still stored"
            time.sleep(0.2)
        assert after[:2] == (window, active), ((window, active), after[:2])
        title = call(seat, args, "--session", sessions["b"], "get", "title")
        assert title == "Focus b", title
        call(seat, args, "--session", sessions["b"], "close")
        print(f"PASS close keeps focused window {window} and active tabs {active}")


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
        if not args.diagnostics_only:
            check_close_focus(seat, args)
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
                "--signer-dir",
                seat.signer.home,
            ],
            env=seat.env,
            check=True,
            timeout=180,
        )


if __name__ == "__main__":
    main()
