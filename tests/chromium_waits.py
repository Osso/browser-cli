"""Exercise wait conditions in the private Chromium fixture, never a desktop tab."""

import subprocess
import sys

from chromium_actions import private_chromium


def exercise(command, env, root):
    def call(*args, error=None):
        result = subprocess.run(
            [*command, *args],
            check=False,
            env=env,
            capture_output=True,
            text=True,
            timeout=6,
        )
        if error:
            assert result.returncode and error in result.stderr and not result.stdout, (
                result
            )
        else:
            assert result.returncode == 0, result
        return result.stdout

    page = root / "wait.html"
    page.write_text('<title>Waiting</title><button hidden id="submit">Save</button>')
    call("open", page.as_uri())
    call("wait", "#submit", "--timeout-ms", "2500")
    call("wait", "--load", "interactive")
    call("wait", "--load", "complete")
    for flag, value in [
        ("--visible", "#submit"),
        ("--text", "Save"),
        ("--url", "#next"),
    ]:
        call("wait", flag, value, "--timeout-ms", "150", error="Timed out")
    call("eval", "submit.hidden = false; submit.disabled = true")
    call("wait", "--visible", "#submit", "--timeout-ms", "1000")
    call("wait", "--ready", "#submit", "--timeout-ms", "150", error="Timed out")
    call(
        "eval",
        "submit.disabled=false; submit.animate([{transform:'translateX(0)'},{transform:'translateX(100px)'}], {duration:1000, iterations:Infinity});true",
    )
    call("wait", "--ready", "#submit", "--timeout-ms", "350", error="Timed out")
    call(
        "eval",
        "setTimeout(()=> {submit.getAnimations().forEach(a=>a.cancel()); location.hash='next'}, 400)",
    )
    call("wait", "--ready", "#submit", "--timeout-ms", "2500")
    call("wait", "--text", "Save", "--timeout-ms", "1000")
    call("wait", "--url", "#next", "--timeout-ms", "1000")
    print("PASS: attached vs hidden, disabled vs ready, URL, load, text and timeouts")


if __name__ == "__main__":
    with private_chromium(sys.argv[1]) as fixture:
        exercise(*fixture)
