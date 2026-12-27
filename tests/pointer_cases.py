"""Pointer cases for every backend that moves the pointer like a hand.

`page` has open_pointer(), call(*args), run(*args) and frame_button(), which returns a
reference to the button in the frame. The cases do not use eval: the Agent does not have it.
"""

import json
import math
import statistics
import time

PAGE = """<!doctype html><title>Pointer</title>
<style>
body { margin: 0; }
button, iframe { position: absolute; border: 0; }
#near { left: 20px; top: 20px; width: 80px; height: 30px; }
#far { left: 640px; top: 400px; width: 90px; height: 30px; }
#reaction { position: absolute; left: 20px; top: 340px; }
#log { position: absolute; left: 0; top: 0; width: 100px; height: 10px; margin: 0;
  overflow: hidden; font-size: 8px; pointer-events: none; }
iframe { left: 300px; top: 200px; width: 200px; height: 100px; }
</style>
<button id="near">Near</button><button id="far">Far</button>
<input id="reaction" aria-label="Reaction"><pre id="log">[]</pre>
<iframe srcdoc="<style>body{margin:0}</style><button id=inner onclick='parent.record([`inner`])'>Inner</button>"></iframe>
<script>
const far = document.getElementById('far');
const reaction = document.getElementById('reaction');
const output = document.getElementById('log');
let log = [];
// The test fills this field to empty the log and to select what the page does next.
reaction.addEventListener('input', () => { log = []; output.textContent = '[]'; });
const reactions = {
  move: () => { if (log.length === 12) { far.style.left = '200px'; far.style.top = '300px'; } },
  flee: () => {
    const [, x, , , id] = log.at(-1);
    if (id === 'far') far.style.left = (x > 400 ? 20 : 640) + 'px';
  },
  navigate: () => { if (log.length === 5) location.search = '?next'; },
};
function record(entry) {
  log.push(entry);
  output.textContent = JSON.stringify(log);
  reactions[reaction.value]?.();
}
for (const type of ['mousemove', 'mousedown', 'mouseup', 'click']) {
  document.addEventListener(type, e =>
    record([type, e.clientX, e.clientY, e.timeStamp, e.target.id, e.isTrusted]));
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
    assert points[-1][2] - points[0][2] >= 900, "Movement took less than about 1 s"
    left, top, width, height = box
    assert left <= down[1] < left + width and top <= down[2] < top + height, down
    assert up[3] - down[3] >= 40, (down, up)
    assert all(entry[5] for entry in log), log
    return points


def read_log(page):
    return json.loads(page.call("get", "text", "#log"))


def start_log(page, reaction="none"):
    """Empty the log and select what the page does during the next movement."""
    page.call("fill", "#reaction", reaction)


def timed(page, *args):
    started = time.monotonic()
    page.call(*args)
    return time.monotonic() - started


def check_path(page):
    paths = []
    for _ in range(3):
        page.open_pointer()
        page.call("click", "--direct", "#near")
        page.call("hover", "#near")
        start_log(page)
        page.call("click", "#far")
        paths.append(check_human_path(read_log(page), FAR))
        # The hover left the pointer on #near, so the movement starts there.
        assert math.dist(paths[-1][0][:2], (60, 35)) < 40, paths[-1][0]
    assert len({tuple(tuple(point[:2]) for point in path) for path in paths}) == 3
    print("  moves per click:", [len(path) for path in paths])


def check_hover(page):
    page.open_pointer()
    page.call("hover", "#far")
    log = read_log(page)
    assert {entry[0] for entry in log} == {"mousemove"} and log[-1][4] == "far", log[
        -3:
    ]


def check_moved_target(page):
    page.open_pointer()
    page.call("hover", "#near")
    start_log(page, "move")
    page.call("click", "#far")
    log = read_log(page)
    assert [e[4] for e in log if e[0] == "click"] == ["far"], log[-3:]
    down = next(e for e in log if e[0] == "mousedown")
    assert 200 <= down[1] < 290 and 300 <= down[2] < 330, down


def check_fleeing_target(page):
    # Repeated, because a press beside the target depends on when the page handles the last move.
    for _ in range(10):
        page.open_pointer()
        start_log(page, "flee")
        result = page.run("click", "#far")
        log = read_log(page)
        assert result.returncode != 0, (result, log[-4:])
        assert {entry[0] for entry in log} == {"mousemove"}, log[-4:]


def check_navigation(page):
    page.open_pointer()
    page.call("hover", "#near")
    start_log(page, "navigate")
    result = page.run("click", "#far")
    page.call("wait", "--load", "complete")
    assert page.call("get", "url").strip().endswith("?next")
    assert result.returncode != 0, result
    kinds = {entry[0] for entry in read_log(page)}
    assert kinds <= {"mousemove"}, kinds


def check_frame(page):
    page.open_pointer()
    page.call("click", page.frame_button())
    assert [entry[0] for entry in read_log(page)].count("inner") == 1


def check_direct(page):
    page.open_pointer()
    human, direct = [], []
    for _ in range(5):
        human += [timed(page, "click", "#far"), timed(page, "click", "#near")]
    start_log(page)
    for _ in range(5):
        direct += [timed(page, "click", "--direct", s) for s in ("#far", "#near")]
    log = read_log(page)
    down = next(e for e in log if e[0] == "mousedown")
    assert down[1:3] == [685, 415], down
    assert len(moves(log)) <= 10, len(moves(log))
    slow, fast = statistics.median(human), statistics.median(direct)
    assert fast < slow, (fast, slow)
    print(f"  median click: direct {fast * 1000:.0f} ms, human {slow * 1000:.0f} ms")


CASES = (
    ("pointer path, kept position and variation", check_path),
    ("pointer hover without a press", check_hover),
    ("pointer follows a target that moved", check_moved_target),
    ("pointer does not press a target that always moves", check_fleeing_target),
    ("pointer does not press after a navigation", check_navigation),
    ("pointer click in a frame", check_frame),
    ("pointer --direct", check_direct),
)
