"""Run with python3 -B tests/chromium_failures.py target/debug/browser-cli."""

import json
import sys
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
from urllib.parse import urlsplit

from chromium_controls import Page, private_chromium
from tls_fixture import untrusted_origin


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        path = urlsplit(self.path).path
        if path == "/disconnect":
            # Close the connection without sending HTTP headers or a status.
            return
        if path in {"/", "/other", "/previous"}:
            self.reply(200, b"<!doctype html><title>Failed requests fixture</title>")
        elif path in {"/unavailable", "/previous-only", "/other-only"}:
            self.reply(503, b"private-response-body")
        else:
            self.reply(204, b"")

    def reply(self, status, body):
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Type", "text/html")
        self.send_header("X-Fixture", "private-response-header")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):
        pass


@contextmanager
def loopback_fixture():
    with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}"
        finally:
            server.shutdown()
            thread.join()


def open_http(page, url):
    page.call("open", url)
    page.call("wait", "--load", "complete")


def start_requests(page, *paths):
    # Repeat during the live window rather than guessing when CDP subscribed.
    page.eval(
        f"const paths = {json.dumps(paths)};"
        "window.failureTimer = setInterval(() => {"
        "  for (const path of paths) fetch(path, {cache: 'no-store'}).catch(() => {});"
        "}, 150); true"
    )


def check_live_failures(page, base, tls):
    open_http(page, base + "/previous")
    assert (
        page.eval(
            "const request = new XMLHttpRequest();"
            "request.open('GET', '/previous-only', false); request.send(); request.status"
        )
        == 503
    )
    open_http(page, base + "/")
    assert json.loads(page.call("--json", "failed-requests", "--wait-ms", "150")) == []

    page.call("tabs", "new")
    tabs = json.loads(page.call("--json", "tabs", "list"))
    (other_id,) = [tab["id"] for tab in tabs if not tab["selected"]]
    other = Page([*page.command[:-1], other_id], page.env, page.root)
    open_http(other, base + "/other")

    document = page.eval("[location.href, performance.timeOrigin]")
    start_requests(
        page,
        "/unavailable?private-query=value#private-fragment",
        "/disconnect?private-query=value#private-fragment",
        tls + "/cert?private-query=value#private-fragment",
    )
    # Hidden tabs can suspend timers. Issue the other tab's requests explicitly
    # while capture is running, and verify responses, not resource timing hints.
    with ThreadPoolExecutor(max_workers=1) as executor:
        capture = executor.submit(
            page.run, "--json", "failed-requests", "--wait-ms", "2500"
        )
        for _ in range(4):
            assert (
                other.eval(
                    "(()=>{const r=new XMLHttpRequest();r.open('GET','/other-only',false);r.send();return r.status})()"
                )
                == 503
            )
            if capture.done():
                break
        result = capture.result()
    assert result.returncode == 0 and not result.stderr, result
    rows = json.loads(result.stdout)
    assert isinstance(rows, list) and rows, rows
    assert all(set(row) == {"url", "method", "status", "error"} for row in rows), rows
    assert {
        (row["url"], row["method"], row["status"], row["error"]) for row in rows
    } == {
        (base + "/unavailable", "GET", 503, None),
        (base + "/disconnect", "GET", None, "network"),
        (tls + "/cert", "GET", None, "tls"),
    }, rows
    assert page.eval("[location.href, performance.timeOrigin]") == document
    print(
        "PASS: live HTTP 503, connection and TLS failures, sanitized and isolated to the selected document"
    )


if __name__ == "__main__":
    with (
        loopback_fixture() as base,
        untrusted_origin() as tls,
        private_chromium(sys.argv[1]) as fixture,
    ):
        check_live_failures(Page(*fixture), base, tls)
