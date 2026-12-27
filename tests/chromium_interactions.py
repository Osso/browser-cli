"""Run with python3 -B tests/chromium_interactions.py target/debug/browser-cli."""

import sys
import time

from chromium_actions import private_chromium
from chromium_controls import Page, control

CONTROLS = """<!doctype html><title>Native controls</title>
<p><label for="country">Country</label><select id="country" class="country">
  <option value="none">Choose a country</option>
  <option value="it-IT-extra">it-IT</option>
  <option value="it-IT">Italian</option>
</select></p>
<p><select id="other-country" class="country" aria-label="Other country">
  <option value="none">Choose a country</option><option value="it-IT">Italian</option>
</select></p>
<p><select id="disabled-country" aria-label="Disabled country" disabled>
  <option value="none">Choose a country</option><option value="it-IT">Italian</option>
</select></p>
<p><label><input id="subscribe" class="subscription" type="checkbox">Subscribe</label></p>
<p><label><input id="other" class="subscription" type="checkbox" checked>Other</label></p>
<p><input id="disabled-off" aria-label="Disabled off" type="checkbox" disabled>
   <input id="disabled-on" aria-label="Disabled on" type="checkbox" disabled checked></p>
<p><button id="preview" class="preview">Preview</button>
   <button id="other-preview" class="preview">Other preview</button></p>
<script>
const events = [], clicks = [], hovered = [];
const valueOf = el => el.matches('select') ? el.value : el.checked;
window.readControls = () => ({
  values: Object.fromEntries(Array.from(document.querySelectorAll('select, input'),
    el => [el.id, valueOf(el)])),
  events, clicks, hovered
});
for (const type of ['input', 'change']) {
  document.addEventListener(type, ({target}) => {
    events.push([target.id, type, valueOf(target)]);
  });
}
document.addEventListener('click', ({target}) => clicks.push(target.id));
for (const button of document.querySelectorAll('button')) {
  button.addEventListener('pointerenter', () => hovered.push(button.id));
}
</script>"""

SCROLL_PAGE = """<!doctype html><title>Two-axis scrolling</title>
<style>body { margin: 0; width: 4000px; height: 4000px; }</style>
<script>
window.lastScrollStop = null;
document.addEventListener('scrollend', () => { window.lastScrollStop = [scrollX, scrollY]; });
</script>"""


def check_failures(page):
    before = page.eval("readControls()")
    for args, reason in (
        (("select", ".country", "it-IT"), "ambiguous"),
        (("check", ".subscription"), "ambiguous"),
        (("uncheck", ".subscription"), "ambiguous"),
        (("hover", ".preview"), "ambiguous"),
        (("select", "#country", "Italian"), "option"),
        (("select", "#disabled-country", "it-IT"), "disabled"),
        (("check", "#disabled-off"), "disabled"),
        (("uncheck", "#disabled-on"), "disabled"),
    ):
        result = page.run(*args)
        assert result.returncode > 0 and reason in result.stderr.lower(), (args, result)
        after = page.eval("readControls()")
        assert after == before, (args, before, after)


def change_once(page, command, target, control_id, value, *args):
    before = page.eval("readControls()")
    page.call(command, target, *args)
    after = page.eval("readControls()")
    assert after["values"] == before["values"] | {control_id: value}, after
    assert after["events"] == before["events"] + [
        [control_id, "input", value],
        [control_id, "change", value],
    ], after

    css = f"#{control_id}"
    page.call(command, css, *args)
    repeated = page.eval("readControls()")
    assert repeated == after, (command, css, after, repeated)


def check_controls(page):
    page.open("native-controls.html", CONTROLS)
    check_failures(page)
    rows = page.rows()
    country = control(rows, "combobox", "Country")["ref"]
    subscribe = control(rows, "checkbox", "Subscribe")["ref"]
    preview = control(rows, "button", "Preview")["ref"]
    change_once(page, "select", country, "country", "it-IT", "it-IT")
    change_once(page, "check", subscribe, "subscribe", True)
    change_once(page, "uncheck", "#subscribe", "subscribe", False)

    before = page.eval("readControls()")
    page.call("hover", "--direct", preview)
    after = page.eval("readControls()")
    assert after == before | {"hovered": before["hovered"] + ["preview"]}, after
    assert page.eval("document.querySelector('#preview').matches(':hover')") is True


def check_scroll(page):
    page.open("native-scroll.html", SCROLL_PAGE)
    assert page.eval("[scrollX, scrollY]") == [0, 0]
    for direction, pixels, position in (
        ("down", "180", [0, 180]),
        ("right", "140", [140, 180]),
        ("up", "70", [140, 110]),
        ("left", "60", [80, 110]),
    ):
        page.call("scroll", direction, pixels)
        deadline = time.monotonic() + 2
        while (stopped_at := page.eval("lastScrollStop")) != position:
            assert time.monotonic() < deadline, (direction, stopped_at, position)
            time.sleep(0.05)
        actual = page.eval("[scrollX, scrollY]")
        assert actual == position, (direction, actual, position)


if __name__ == "__main__":
    with private_chromium(sys.argv[1]) as fixture:
        page = Page(*fixture)
        check_controls(page)
        print("PASS select, check, uncheck, hover, and rejected actions")
        check_scroll(page)
        print("PASS scroll in all four directions")
