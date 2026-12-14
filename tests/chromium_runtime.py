"""Check Chromium runtime capture and clean navigation on a synthetic page."""

import json
import sys

from chromium_controls import Page, private_chromium


def exercise(page):
    url = page.open(
        "first.html",
        """<title>First</title><script>
        console.error('fixture-log'); throw new Error('fixture-thrown');
        </script>""",
    )
    for kind, field, marker in (
        ("console", "text", "fixture-log"),
        ("exceptions", "message", "fixture-thrown"),
    ):
        events = json.loads(
            page.call("--json", "runtime", kind, "--reload", "--wait-ms", "900")
        )
        matches = [row for row in events if marker in row[field]]
        assert len(matches) == 1 and matches[0]["url"] == url, events
        if kind == "console":
            assert matches[0]["type"] == "error", events
    page.open("clean.html", "<title>Clean</title>")
    for kind in ("console", "exceptions"):
        events = json.loads(page.call("--json", "runtime", kind, "--wait-ms", "250"))
        assert events == [], events
    print(
        "PASS Chromium: console.error and uncaught error during requested reload; clean page empty"
    )


if __name__ == "__main__":
    with private_chromium(sys.argv[1]) as fixture:
        exercise(Page(*fixture))
