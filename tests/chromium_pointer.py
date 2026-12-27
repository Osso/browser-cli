"""Run with python3 -B tests/chromium_pointer.py target/debug/browser-cli."""

import math
import statistics
import sys
import time

from chromium_actions import private_chromium
from chromium_controls import Page, control

PAGE = """<!doctype html><title>Pointer</title>
<style>
body { margin: 0; }
button, iframe { position: absolute; border: 0; }
#near { left: 20px; top: 20px; width: 80px; height: 30px; }
#far { left: 640px; top: 400px; width: 90px; height: 30px; }
iframe { left: 300px; top: 200px; width: 200px; height: 100px; }
</style>
<button id="near">Near</button><button id="far">Far</button>
<iframe srcdoc="<style>body{margin:0}</style><button id=inner onclick='parent.log.push([`inner`])'>Inner</button>"></iframe>
<script>
window.log = [];
for (const type of ['mousemove', 'mousedown', 'mouseup', 'click']) {
  document.addEventListener(type, e => {
    log.push([type, e.clientX, e.clientY, e.timeStamp, e.target.id, e.isTrusted]);
    window.onlog?.();
  });
}
</script>"""

FAR = (640, 400, 90, 30)


def moves(log):
    return [entry[1:4] for entry in log if entry[0] == "mousemove"]


def speeds(points):
    return [
        math.dist(a[:2], b[:2]) / max(b[2] - a[2], 1)
        for a, b in zip(points, points[1:])
    ]


def check_human_path(log, box):
    """A long movement: many places, slow at both ends, one trusted click in the target."""
    kinds = [entry[0] for entry in log]
    assert kinds[-3:] == ["mousedown", "mouseup", "click"], kinds[-5:]
    assert set(kinds[:-3]) == {"mousemove"}, kinds
    points = moves(log)
    assert len({tuple(point[:2]) for point in points}) >= 15, points
    speed = speeds(points)
    fastest = max(speed)
    assert statistics.mean(speed[-4:]) < fastest / 3, speed
    assert statistics.mean(speed[:3]) < fastest / 2, speed
    down, up, _ = log[-3:]
    left, top, width, height = box
    assert left <= down[1] < left + width and top <= down[2] < top + height, down
    assert up[3] - down[3] >= 40, (down, up)
    assert all(entry[5] for entry in log), log
    return points


def timed(page, *args):
    started = time.monotonic()
    page.call(*args)
    return time.monotonic() - started


def check_clicks(page):
    paths = []
    for _ in range(3):
        page.open("pointer.html", PAGE)
        page.call("click", "--direct", "#near")
        page.call("hover", "#near")
        page.eval("log.splice(0).length")
        page.call("click", "#far")
        log = page.eval("log.splice(0)")
        paths.append(check_human_path(log, FAR))
        # The hover left the pointer on #near, so the movement starts there.
        assert math.dist(paths[-1][0][:2], (60, 35)) < 40, paths[-1][0]
    assert len({tuple(tuple(point[:2]) for point in path) for path in paths}) == 3
    print("PASS human path, position kept between commands, variation:", [len(p) for p in paths])


def check_hover(page):
    page.open("pointer.html", PAGE)
    page.call("hover", "#far")
    log = page.eval("log")
    assert {entry[0] for entry in log} == {"mousemove"} and log[-1][4] == "far", log[-3:]
    print("PASS hover ends on the target without a press")


def check_moving_target(page):
    page.open("pointer.html", PAGE)
    page.call("hover", "#near")
    page.eval(
        "log.length = 0; window.onlog = () => { if (log.length === 12)"
        " { far.style.left = '200px'; far.style.top = '300px'; } }; true"
    )
    page.call("click", "#far")
    log = page.eval("log.splice(0)")
    assert [e[4] for e in log if e[0] == "click"] == ["far"], log[-3:]
    down = next(e for e in log if e[0] == "mousedown")
    assert 200 <= down[1] < 290 and 300 <= down[2] < 330, down
    print("PASS click follows a target that moved during the path")

    page.eval(
        "window.onlog = () => { const e = log.at(-1); if (e[4] === 'far')"
        " far.style.left = (e[1] > 400 ? 20 : 640) + 'px'; }; far.style.left = '640px'; log.length = 0; true"
    )
    result = page.run("click", "#far")
    assert result.returncode != 0 and "moved away" in result.stderr, result
    kinds = {entry[0] for entry in page.eval("log")}
    assert kinds == {"mousemove"}, kinds
    print("PASS target that always moves away is not pressed")


def check_frame(page):
    page.open("pointer.html", PAGE)
    ref = control(page.rows(), "button", "Inner")["ref"]
    page.call("click", ref)
    assert page.eval("log.filter(e => e[0] === 'inner').length") == 1
    print("PASS click in a frame")


def check_direct(page):
    page.open("pointer.html", PAGE)
    human, direct = [], []
    for _ in range(5):
        human += [timed(page, "click", "#far"), timed(page, "click", "#near")]
    page.eval("log.length = 0; true")
    for _ in range(5):
        direct += [timed(page, "click", "--direct", s) for s in ("#far", "#near")]
    log = page.eval("log")
    down = next(e for e in log if e[0] == "mousedown")
    assert down[1:3] == [685, 415], down
    assert len(moves(log)) <= 10, len(moves(log))
    slow, fast = statistics.median(human), statistics.median(direct)
    assert fast < slow, (fast, slow)
    print(f"PASS direct click at the center: {fast * 1000:.0f} ms, human {slow * 1000:.0f} ms")


if __name__ == "__main__":
    with private_chromium(sys.argv[1]) as fixture:
        page = Page(*fixture)
        check_clicks(page)
        check_hover(page)
        check_moving_target(page)
        check_frame(page)
        check_direct(page)
