"""Opt-in real proxy probe. Only synthetic labels leave this private Chromium page."""

import json
import os
import subprocess
import sys
from pathlib import Path

from chromium_actions import private_chromium
from chromium_controls import Page, control


def exercise(page):
    page.open(
        "shipping.html",
        """<!doctype html><title>Sample checkout</title>
        <label>Invoice number<input></label>
        <label>Delivery destination<input></label>
        <button>Place order</button>
        <script>window.actions=[];
        for(const name of ['click','input','change']) document.addEventListener(name,e=>actions.push(e.type));
        </script>""",
    )
    before = page.rows()
    delivery = control(before, "textbox", "Delivery destination")
    config = os.environ.get("XDG_CONFIG_HOME", str(Path.home() / ".config"))
    result = subprocess.run(
        [*page.command, "--json", "find", "Shipping address"],
        check=False,
        env={**page.env, "XDG_CONFIG_HOME": config},
        capture_output=True,
        text=True,
        timeout=20,
    )
    assert result.returncode == 0, result.stderr
    rows = json.loads(result.stdout)
    assert rows and rows[0] == delivery, rows
    assert all(row in before for row in rows), rows
    assert page.eval(
        "[actions, ...Array.from(document.querySelectorAll('input'), el => el.value)]"
    ) == [[], "", ""]
    print(
        "PASS: Shipping address → Delivery destination; local reference preserved; no control activated"
    )


if __name__ == "__main__":
    with private_chromium(sys.argv[1]) as fixture:
        exercise(Page(*fixture))
