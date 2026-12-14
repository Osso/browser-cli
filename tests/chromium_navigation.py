"""Check both background tab creation and existing-tab navigation on loopback."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import sys
from threading import Thread
from time import sleep

from chromium_actions import private_chromium
from chromium_controls import Page


class Delayed(BaseHTTPRequestHandler):
    def do_GET(self):
        sleep(0.65)
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(f"<title>{self.path}</title>".encode())

    def log_message(self, *_args):
        pass


def exercise(command, env, root):
    # private_chromium checked the private profile, port and page before yielding.
    def session(name):
        return Page([*command[: command.index("--tab")], "--session", name], env, root)

    page = session("navigation")
    with ThreadingHTTPServer(("127.0.0.1", 0), Delayed) as server:
        origin = f"http://127.0.0.1:{server.server_port}"
        worker = Thread(target=server.serve_forever)
        worker.start()
        try:
            for path in ("/first", "/second"):
                url = origin + path
                result = json.loads(page.call("--json", "open", url))
                assert result == {"title": path, "url": url}, result
        finally:
            server.shutdown()
            worker.join()
    for target in (page, session("new-tab")):
        result = target.run("open", origin + "/offline")
        assert (
            result.returncode
            and not result.stdout
            and "Navigation failed" in result.stderr
        ), result
    print("PASS: delayed documents and unreachable origins on new and existing tabs")


if __name__ == "__main__":
    with private_chromium(sys.argv[1]) as fixture:
        exercise(*fixture)
