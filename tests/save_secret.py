"""Run with python3 -B tests/save_secret.py target/debug/browser-cli.

Reads synthetic values in a private headless Chromium. daemon_results.py runs the same
check against a private browser daemon.
"""

import stat
import sys

SECRET = "synthetic-secret-1"
PAGE = f"""<!doctype html><title>New key</title><p>New key</p>
<div role="dialog"><h2>Save Your Key</h2><code id="text"> {SECRET} </code>
<input id="field" readonly value="{SECRET}"><textarea id="area">{SECRET}</textarea>
<input id="masked" type="password" value="{SECRET}"><p id="empty"> </p></div>"""


def save(page, target, output):
    result = page.run("save-secret", target, "--output", str(output))
    assert SECRET not in result.stdout + result.stderr, f"{target}: value printed"
    return result


def check(page, root):
    snapshot = page.call("--json", "snapshot", "-ic")
    assert SECRET not in snapshot, "value in the control snapshot"
    for name in ("text", "field", "area"):
        output = root / f"{name}.key"
        result = save(page, f"#{name}", output)
        assert result.returncode == 0, result.stderr
        assert result.stdout == f"✓ Saved {len(SECRET)} characters to {output}\n"
        assert output.read_text() == SECRET
        assert stat.S_IMODE(output.stat().st_mode) == 0o600
        assert save(page, f"#{name}", output).returncode != 0, "existing path accepted"
    for target in ("#masked", "#empty", "#missing", "input"):
        output = root / "refused.key"
        assert save(page, target, output).returncode != 0, target
        assert not output.exists(), target


if __name__ == "__main__":
    from chromium_actions import private_chromium
    from chromium_controls import Page

    with private_chromium(sys.argv[1]) as fixture:
        chromium_page = Page(*fixture)
        chromium_page.open("new-key.html", PAGE)
        check(chromium_page, chromium_page.root)
    print("PASS: values saved to private files, never printed; refusals left no file")
