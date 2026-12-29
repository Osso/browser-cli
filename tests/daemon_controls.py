"""Synthetic control cases for daemon_page's private-seat fixture."""

import json
import os
import re

BASELINE_BYTES = 24_394
ITEMS = tuple(f"Item {index:03}" for index in range(1, 101))
ITEM_CONTEXT = re.compile(r"\bItem \d{3}\b")
TABLE_ROWS = "".join(
    f"<tr><td>{item}</td><td><button>Edit</button></td></tr>" for item in ITEMS
)
SNAPSHOT = ("snapshot", "-ic")
PRIVATE_ROW = "Fixture item 204"
NOTES_VALUE = "synthetic-private-notes"
DRAFT_VALUE = "synthetic-private-draft"
SELECTED_LABEL = "synthetic-private-choice"
SELECTED_VALUE = "synthetic-private-option-value"

PAGES = {
    "dense.html": f"""<!doctype html><title>Dense edit table</title>
<output id="edits">Edits: none</output>
<main><div><table><tbody>{TABLE_ROWS}</tbody></table></div></main>
<script>
const edits = [];
document.querySelector('tbody').addEventListener('click', event => {{
    if (!event.target.matches('button')) return;
    edits.push(event.target.closest('tr').cells[0].textContent);
    document.querySelector('#edits').textContent = 'Edits: ' + edits.join(',');
}});
</script>""",
    "scope.html": """<!doctype html><title>Scoped controls</title>
<button>Save draft</button>
<label><input type="radio" checked>Courier</label>
<div role="switch" tabindex="0" aria-checked="true" aria-label="Tracking">On</div>
<section id="controls"><button id="save">Save</button><button>Preview</button></section>
<output id="scope-result">Clicked: none</output>
<script>
const clicks = [];
document.addEventListener('click', event => {
    const button = event.target;
    if (!button.matches('button')) return;
    clicks.push(button.textContent);
    document.querySelector('#scope-result').textContent = 'Clicked: ' + clicks.join(',');
    if (button.id === 'save') button.textContent = 'Saved';
});
</script>""",
    "private-fields.html": f"""<!doctype html><title>Private field descriptions</title>
<div id="edit-label">Edit<textarea aria-label="Draft">{DRAFT_VALUE}</textarea></div>
<ul><li>
  <span>{PRIVATE_ROW}</span>
  <div contenteditable="true" aria-label="Notes">{NOTES_VALUE}</div>
  <select aria-label="Delivery method">
    <option>Default delivery</option>
    <option value="{SELECTED_VALUE}" selected>{SELECTED_LABEL}</option>
  </select>
  <button aria-labelledby="edit-label">Edit</button>
</li></ul>""",
    "shipping.html": """<!doctype html><title>Synthetic checkout</title>
<label>Invoice number<input></label>
<label>Delivery destination<input></label>
<button>Place order</button>
<output id="find-result">Actions: none</output>
<script>
const actions = [];
for (const name of ['focusin', 'click', 'input', 'change']) {
    document.addEventListener(name, event => {
        actions.push(event.type);
        document.querySelector('#find-result').textContent = 'Actions: ' + actions.join(',');
    });
}
</script>""",
}


def require(condition, detail):
    if not condition:
        raise AssertionError(detail)


def control_ref(row):
    ref = row.get("ref")
    require(isinstance(ref, str) and ref.startswith("@") and len(ref) > 1, row)
    return ref


def dense_refs(rows):
    refs = {}
    for row in rows:
        require(row["role"] == "button" and row["label"] == "Edit", row)
        items = ITEM_CONTEXT.findall(row.get("context", ""))
        require(len(items) == 1 and items[0] not in refs, row)
        refs[items[0]] = control_ref(row)
    require(refs.keys() == set(ITEMS), f"Wrong row identities: {refs.keys()}")
    require(len(set(refs.values())) == len(ITEMS), "Edit references are not unique")
    return refs


def check_dense(page):
    page.open("dense.html")
    start = page.calls
    result = page.run("--json", *SNAPSHOT)
    require(result.returncode == 0, result)
    refs = dense_refs(json.loads(result.stdout))
    page.call("click", refs["Item 073"])
    workflow_calls = page.calls - start
    page.text("#edits", "Edits: Item 073")
    size = len(result.stdout.encode("utf-8"))
    print(
        f"  100/100 Edit identities; compact JSON {size:,} bytes vs "
        f"{BASELINE_BYTES:,} survey bytes ({size - BASELINE_BYTES:+,}); "
        f"{workflow_calls} commands to snapshot and click, "
        f"{page.calls - start} with visible proof"
    )


def require_no_baseline(page, *snapshot):
    result = page.run("--json", *snapshot, "--diff")
    require(result.returncode != 0 and not result.stdout, result)


def check_scope(page, second):
    page.open("scope.html")
    states = {
        (row["role"], row["label"]): row.get("checked") for row in page.snapshot()
    }
    require(states.get(("radio", "Courier")) is True, states)
    require(states.get(("switch", "Tracking")) is True, states)
    snapshot = (*SNAPSHOT, "--scope", "#controls")
    rows = page.array(*snapshot)
    buttons = {(row["role"], row["label"]): control_ref(row) for row in rows}
    save = ("button", "Save")
    require(len(rows) == 2 and buttons.keys() == {save, ("button", "Preview")}, rows)
    diff = (*snapshot, "--diff")
    unchanged = page.array(*diff)
    require(unchanged == [], unchanged)
    page.call("click", "role=button[name=Save]")
    page.text("#scope-result", "Clicked: Save")
    # Without a proxy key the ranking fails, after the page was read.
    search = page.run("find", "Save")
    require("proxy.key" in search.stderr, search)
    changed = page.array(*diff)
    require(len(changed) == 1, changed)
    row = changed[0]
    require(
        (row["ref"], row["role"], row["label"]) == (buttons[save], "button", "Saved"),
        row,
    )
    second.open("scope.html")
    require_no_baseline(second, *snapshot)
    page.open("private-fields.html")
    require_no_baseline(page, *SNAPSHOT)
    check_private_descriptions(page.snapshot())


def check_private_descriptions(rows):
    private_texts = (NOTES_VALUE, DRAFT_VALUE, SELECTED_LABEL, SELECTED_VALUE)
    for row in rows:
        for field in ("label", "context"):
            text = row.get(field, "")
            require(not any(value in text for value in private_texts), (field, row))

    controls = {(row["role"], row["label"]): row for row in rows}
    edit = controls[("button", "Edit")]
    require(PRIVATE_ROW in edit.get("context", ""), edit)
    select = controls[("combobox", "Delivery method")]
    require(select.get("selected") == SELECTED_LABEL, select)


def check_find(page, config_home):
    """Rank only the synthetic checkout, with an explicit opt-in config path."""
    if not config_home or not os.path.isabs(config_home):
        raise ValueError("Semantic find requires an explicit absolute config home")
    page.open("shipping.html")
    before = page.array(*SNAPSHOT)
    candidates = {(row["role"], row["label"]): row for row in before}
    delivery = ("textbox", "Delivery destination")
    expected = {delivery, ("textbox", "Invoice number"), ("button", "Place order")}
    require(len(before) == 3 and candidates.keys() == expected, before)
    control_ref(candidates[delivery])

    result = page.run("--json", "find", "Shipping address", config_home=config_home)
    require(result.returncode == 0, result.stderr)
    matches = json.loads(result.stdout)
    require(
        isinstance(matches, list) and matches and matches[0] == candidates[delivery],
        matches,
    )
    require(all(row in before for row in matches), matches)
    page.text("#find-result", "Actions: none")
