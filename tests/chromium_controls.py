"""Run with python3 -B tests/chromium_controls.py target/debug/browser-cli."""

import json
import re
import subprocess
import sys

from chromium_actions import private_chromium

BASELINE_BYTES = 24_394
ITEM_CONTEXT = re.compile(r"\bItem \d{3}\b")
CONTROLS = {
    "Name": "textbox",
    "Notes": "textbox",
    "Country": "combobox",
    "Subscribe": "checkbox",
    "Save": "button",
    "Help": "link",
}
CONTROLS_PAGE = """<!doctype html><title>Controls</title>
<form id="form">
  <label for="name">Name</label><input id="name">
  <label for="notes">Notes</label><textarea id="notes" readonly>Draft</textarea>
  <label for="country">Country</label><select id="country" disabled>
    <option selected>Italy</option><option>France</option>
  </select>
  <label><input type="checkbox" checked>Subscribe</label>
  <button type="button">Save</button><a href="#help">Help</a>
</form>
<label><input type="radio" checked>Courier</label>
<div role="switch" tabindex="0" aria-checked="true" aria-label="Tracking">On</div>
<div id="shadow"></div>
<iframe title="Tools" srcdoc="<button>Frame action</button>
<script>document.querySelector('button').onclick = () => parent.actions.push('frame');</script>"></iframe>
<script>
window.actions = [];
document.querySelector('#form').addEventListener('click', event => {
  if (event.target.matches('button')) {
    actions.push('save:' + document.querySelector('#name').value);
    event.target.textContent = 'Saved';
  }
});
const shadow = document.querySelector('#shadow').attachShadow({mode:'open'});
shadow.innerHTML = '<button>Shadow action</button>';
shadow.querySelector('button').onclick = () => actions.push('shadow');
</script>"""


class Page:
    def __init__(self, command, env, root):
        self.command = command
        self.env = env
        self.root = root
        self.calls = 0

    def run(self, *args):
        self.calls += 1
        return subprocess.run(
            [*self.command, *args],
            check=False,
            env=self.env,
            capture_output=True,
            encoding="utf-8",
            timeout=10,
        )

    def call(self, *args):
        result = self.run(*args)
        assert result.returncode == 0, result
        return result.stdout

    def open(self, filename, html):
        path = self.root / filename
        path.write_text(html, encoding="utf-8")
        self.call("open", path.as_uri())
        self.call("wait", "--load", "complete")
        return path.as_uri()

    def eval(self, expression):
        return json.loads(self.call("eval", expression))

    def rows(self, *args):
        rows = json.loads(self.call("--json", "snapshot", "-ic", *args))
        assert isinstance(rows, list), rows
        refs = [row["ref"] for row in rows]
        assert all(ref.startswith("@") and len(ref) > 1 for ref in refs), rows
        assert len(set(refs)) == len(rows), refs
        return rows


def control(rows, role, label, context=None):
    matches = [
        row
        for row in rows
        if row["role"] == role
        and row["label"] == label
        and (context is None or context in row.get("context", ""))
    ]
    assert len(matches) == 1, (role, label, context, matches)
    return matches[0]


def check_controls(page):
    page.open("controls.html", CONTROLS_PAGE)
    scoped = page.rows("--scope", "#form")
    for label, role in CONTROLS.items():
        control(scoped, role, label)
    assert {"Shadow action", "Frame action"}.isdisjoint(
        row["label"] for row in scoped
    ), scoped

    rows = page.rows()
    found = {label: control(rows, role, label) for label, role in CONTROLS.items()}
    assert found["Notes"]["readonly"] is True, found["Notes"]
    assert found["Country"]["disabled"] is True, found["Country"]
    assert found["Country"]["selected"] == "Italy", found["Country"]
    assert control(rows, "radio", "Courier")["checked"] is True
    assert control(rows, "switch", "Tracking")["checked"] is True
    assert found["Subscribe"]["checked"] is True, found["Subscribe"]
    for label in ("Shadow action", "Frame action"):
        page.call("click", control(rows, "button", label)["ref"])
    page.call("fill", found["Name"]["ref"], "Sample")
    baseline = page.call("snapshot", "-ic")
    assert "Save" in baseline and "Saved" not in baseline, baseline
    unchanged = page.call("snapshot", "-ic", "--diff")
    assert unchanged.strip().lower().strip(" .()[]") in {
        "",
        "no change",
        "no changes",
    }, unchanged
    page.call("click", "role=button[name=Save]")
    changed = page.call("snapshot", "-ic", "--diff")
    assert "Saved" in changed and "Notes" not in changed, changed
    assert page.eval("window.actions") == ["shadow", "frame", "save:Sample"]
    print("  found 6/6 labeled controls and 2/2 nested buttons")


def check_descriptions(page):
    page.open(
        "descriptions.html",
        """<!doctype html><ul><li>Item A
        <div contenteditable=true aria-label="Notes">synthetic-edit</div>
        <select aria-label="Option"><option>synthetic-choice</option></select>
        <button>Save</button></li></ul>
        <label id="code">Code <textarea>synthetic-body</textarea></label>
        <input aria-labelledby="code">""",
    )
    rows = page.rows()
    control(rows, "textbox", "Notes", "Item A")
    control(rows, "textbox", "Code")
    control(rows, "button", "Save", "Item A")
    assert control(rows, "combobox", "Option")["selected"] == "synthetic-choice"
    for row in rows:
        assert "synthetic-" not in row["label"] + row.get("context", ""), row


def table_page(items):
    rows = "".join(
        f"<tr><td>Item {item}</td><td><button>Edit</button></td></tr>" for item in items
    )
    return f"""<!doctype html><title>Edit items</title>
<main><div><table><tbody>{rows}</tbody></table></div></main>
<script>
window.actions = [];
document.querySelector('tbody').addEventListener('click', event => {{
  if (event.target.matches('button')) {{
    actions.push(event.target.closest('tr').cells[0].textContent);
  }}
}});
</script>"""


def check_prepend(page):
    page.open("prepend.html", table_page(["A", "B"]))
    rows = page.rows()
    control(rows, "button", "Edit", "Item A")
    b = control(rows, "button", "Edit", "Item B")["ref"]
    page.eval(
        "document.querySelector('tbody').insertAdjacentHTML('afterbegin', "
        "'<tr><td>Item New</td><td><button>Edit</button></td></tr>')"
    )
    prior = page.run("click", b)
    assert page.eval("window.actions") == ([] if prior.returncode else ["Item B"]), (
        prior
    )
    if prior.returncode:
        assert prior.returncode > 0, prior
        current_b = control(page.rows(), "button", "Edit", "Item B")["ref"]
        page.call("click", current_b)
        assert page.eval("window.actions") == ["Item B"]
    print(
        "  old B reference: "
        + ("rejected; new reference clicked B" if prior.returncode else "clicked B")
    )


def check_stale(page):
    page.open("original.html", CONTROLS_PAGE)
    old = control(page.rows(), "button", "Save")["ref"]
    page.eval(
        "document.querySelector('#form button').replaceWith("
        "document.querySelector('#form button').cloneNode(true))"
    )
    detached = page.run("click", old)
    assert detached.returncode > 0, detached
    assert page.eval("window.actions") == []

    previous = control(page.rows(), "button", "Save")["ref"]
    url = page.open("replacement.html", CONTROLS_PAGE)
    current = control(page.rows(), "button", "Save")["ref"]
    stale = page.run("click", previous)
    assert stale.returncode > 0, stale
    assert page.eval("[location.href, window.actions]") == [url, []]
    page.call("click", current)
    assert page.eval("window.actions") == ["save:"]


def check_dense_table(page):
    items = [f"{index:03}" for index in range(1, 101)]
    page.open("dense.html", table_page(items))
    expected = {f"Item {item}" for item in items}
    contexts = [
        ITEM_CONTEXT.findall(row.get("context", ""))
        for row in page.rows()
        if row["role"] == "button" and row["label"] == "Edit"
    ]
    assert len(contexts) == len(items) and all(len(c) == 1 for c in contexts), contexts
    assert {item for (item,) in contexts} == expected, contexts

    start = page.calls
    compact = page.call("snapshot", "-ic")
    refs = {}
    for line in compact.splitlines():
        item = ITEM_CONTEXT.search(line)
        if item is None or "Edit" not in line:
            continue
        ref = re.search(r"@[^\s\[\](){},\"']+", line)
        assert ref is not None and item[0] not in refs, line
        refs[item[0]] = ref[0]
    assert refs.keys() == expected, refs
    assert len(set(refs.values())) == len(items), refs
    page.call("click", refs["Item 073"])
    workflow_calls = page.calls - start
    assert page.eval("window.actions") == ["Item 073"]
    size = len(compact.encode("utf-8"))
    print(
        f"  100/100 row identities; compact snapshot {size:,} bytes vs "
        f"{BASELINE_BYTES:,} baseline ({size - BASELINE_BYTES:+,} bytes); "
        f"find and click: {workflow_calls} commands before effect check"
    )


if __name__ == "__main__":
    with private_chromium(sys.argv[1]) as fixture:
        page = Page(*fixture)
        for check in (
            check_controls,
            check_descriptions,
            check_prepend,
            check_stale,
            check_dense_table,
        ):
            start = page.calls
            check(page)
            print(
                f"PASS {check.__name__}: {page.calls - start} commands with setup and checks"
            )
