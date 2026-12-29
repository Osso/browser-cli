// Evaluated in a named, document-local Chromium world shared by CLI invocations.
(() => {
  const key = Symbol.for("browser-cli-controls");
  if (globalThis[key]) return globalThis[key];
  const ids = new WeakMap();
  const entries = new Map();
  const prefix = "@" +
    crypto.getRandomValues(new Uint32Array(1))[0].toString(36) + "-";
  let next = 1;
  let last;
  const clean = (text) =>
    (text || "").trim().replace(/\s+/g, " ").slice(0, 240);
  const native = {
    a: "link",
    button: "button",
    textarea: "textbox",
    summary: "button",
    select: "combobox",
    input: "textbox",
  };
  const inputs = {
    checkbox: "checkbox",
    radio: "radio",
    submit: "button",
    reset: "button",
    button: "button",
    file: "button",
    search: "searchbox",
    range: "slider",
    number: "spinbutton",
  };
  const interactive = new Set(
    "link button textbox checkbox radio combobox listbox menuitem menuitemcheckbox menuitemradio option searchbox slider spinbutton switch tab treeitem"
      .split(" "),
  );

  const editingHost =
    '[contenteditable=""],[contenteditable=true i],[contenteditable=plaintext-only i]';

  function roleOf(el) {
    const explicit = el.getAttribute("role");
    if (interactive.has(explicit)) return explicit;
    if (el.localName === "a" && !el.hasAttribute("href")) return;
    if (el.localName === "input") return inputs[el.type] || "textbox";
    if (el.localName === "select" && el.multiple) return "listbox";
    if (el.matches(editingHost)) return "textbox";
    return native[el.localName];
  }

  const fields =
    "input,textarea,select,[contenteditable]:not([contenteditable=false i]),[role=textbox],[role=searchbox]";

  // Labels and row descriptions can reach the ranker. Never use a field's
  // contents as surrounding text, even when a label wraps the field.
  function descriptionText(el, includeHidden = false) {
    if (!el || el.closest(fields)) return "";
    if (!includeHidden && !el.checkVisibility({ visibilityProperty: true })) {
      return "";
    }
    if (!el.querySelector(fields)) {
      return includeHidden ? el.textContent : el.innerText;
    }
    return Array.from(el.childNodes, (node) => {
      if (node.nodeType === Node.TEXT_NODE) return node.data;
      if (node.nodeType !== Node.ELEMENT_NODE) return "";
      return descriptionText(node, includeHidden);
    }).join(" ");
  }

  function nameOf(el) {
    const refs = clean(el.getAttribute("aria-labelledby"));
    if (refs) {
      const root = el.getRootNode();
      const label = clean(
        refs.split(" ").map((id) =>
          descriptionText(root.getElementById(id), true)
        ).join(" "),
      );
      if (label) return label;
    }
    const aria = clean(el.getAttribute("aria-label"));
    if (aria) return aria;
    const labels = Array.from(
      el.labels || [],
      (label) => descriptionText(label, true),
    );
    const caption =
      el.matches("input[type=button],input[type=submit],input[type=reset]")
        ? el.value
        : "";
    const text = descriptionText(el);
    return clean(labels.join(" ")) ||
      clean(caption || text || el.title || el.placeholder || el.name);
  }

  function reference(el) {
    if (!ids.has(el)) {
      const ref = prefix + (next++).toString(36);
      ids.set(el, ref);
      entries.set(ref, new WeakRef(el));
    }
    return ids.get(el);
  }

  function frameOf(doc) {
    const frame = doc.defaultView?.frameElement;
    if (!frame?.isConnected || frame.contentDocument !== doc) {
      throw new Error("Stale frame reference");
    }
    return frame;
  }

  function resolve(ref) {
    const el = entries.get(ref)?.deref();
    if (!el?.isConnected) {
      throw new Error("Stale element reference; take another snapshot");
    }
    let doc = el.ownerDocument;
    while (doc !== document) doc = frameOf(doc).ownerDocument;
    return el;
  }

  function visible(el) {
    return el.checkVisibility({
      opacityProperty: true,
      visibilityProperty: true,
    }) &&
      [...el.getClientRects()].some((r) => r.width > 0 && r.height > 0);
  }

  function* walk(root, parent = "") {
    const own = root.nodeType === Node.ELEMENT_NODE ? [root] : [];
    for (const el of [...own, ...root.querySelectorAll("*")]) {
      const role = roleOf(el);
      if (role && visible(el)) yield { el, role, parent };
      if (el.shadowRoot) {
        yield* walk(el.shadowRoot, `shadow ${el.id || el.localName}`);
      }
      if (el.localName === "iframe" && el.contentDocument && visible(el)) {
        yield* walk(
          el.contentDocument,
          `frame ${el.title || el.name || el.id || el.localName}`,
        );
      }
    }
  }

  function select(selector) {
    if (selector.startsWith("@")) return [resolve(selector)];
    const match = /^role=([\w-]+)\[name=(.*)\]$/.exec(selector);
    if (!match) return document.querySelectorAll(selector);
    return [...walk(document)].filter(({ el, role }) =>
      role === match[1] && nameOf(el) === match[2]
    ).map(({ el }) => el);
  }

  function rowContext(el) {
    const row = el.closest("tr,li,[role=row],[role=listitem]");
    if (!row) return "";
    const cell = row.querySelector("th,td,[role=rowheader]");
    return clean(descriptionText(cell || row));
  }

  function describe({ el, role, parent }) {
    const item = { ref: reference(el), role, label: nameOf(el) };
    const context = [parent, rowContext(el)].filter(Boolean).join(" / ");
    if (context) item.context = clean(context);
    const disabled = ":disabled,[aria-disabled=true i],[inert]";
    if (el.closest(disabled)) item.disabled = true;
    if (el.readOnly || el.getAttribute("aria-readonly") === "true") {
      item.readonly = true;
    }
    if (el.matches("input[type=checkbox],input[type=radio]")) {
      item.checked = el.indeterminate ? "mixed" : el.checked;
    }
    if (el.localName === "select") {
      item.selected = [...el.selectedOptions].map((o) => clean(o.label)).join(
        ", ",
      );
    }
    for (const state of ["checked", "selected"]) {
      const value = el.getAttribute("aria-" + state);
      if (value !== null) {
        item[state] = value === "mixed" ? value : value === "true";
      }
    }
    return item;
  }

  function scopeRoot(scope) {
    if (!scope) return document;
    const matches = select(scope);
    if (matches.length !== 1) {
      throw new Error("Snapshot scope must match one element");
    }
    return matches[0];
  }

  const rowsIn = (root) => [...walk(root)].map(describe);

  function snapshot(scope, diff) {
    const root = scopeRoot(scope);
    if (diff && last?.root !== root) {
      throw new Error(
        "Snapshot diff requires a baseline in this document and scope",
      );
    }
    const rows = rowsIn(root);
    const current = new Map(rows.map((row) => [row.ref, row]));
    const previous = last?.rows;
    last = { root, rows: current };
    for (const [ref, weak] of entries) if (!weak.deref()) entries.delete(ref);
    if (!diff) return rows;
    const changes = [];
    for (const [ref, row] of current) {
      const old = previous.get(ref);
      if (JSON.stringify(row) !== JSON.stringify(old)) {
        changes.push({ ...row, change: old ? "~" : "+" });
      }
    }
    for (const [ref, row] of previous) {
      if (!current.has(ref)) changes.push({ ...row, change: "-" });
    }
    return changes;
  }

  // Hit-test through the element's own shadow tree, then its ancestors and frames.
  function hit(el, x, y) {
    const root = el.getRootNode();
    const target = root.elementFromPoint(x, y);
    if (
      !target || !el.contains(target) ||
      target.closest(":disabled,[aria-disabled=true i],[inert]")
    ) return false;
    return !root.host || hit(root.host, x, y);
  }

  // `aim` is the place in the target that must receive the pointer; default: its center.
  function bounds(el, pointer, aim) {
    const rect = el.getBoundingClientRect();
    let { x, y, width, height } = rect;
    let node = el;
    while (true) {
      const { dx, dy } = aim ?? { dx: width / 2, dy: height / 2 };
      if (pointer && !hit(node, x + dx, y + dy)) return null;
      if (node.ownerDocument === document) return { x, y, width, height };
      node = frameOf(node.ownerDocument);
      const frame = node.getBoundingClientRect();
      if (
        frame.width !== node.offsetWidth || frame.height !== node.offsetHeight
      ) throw new Error("Unsupported scaled frame");
      x += frame.left + node.clientLeft;
      y += frame.top + node.clientTop;
    }
  }

  function clip(selector) {
    const matches = select(selector);
    if (matches.length !== 1) throw new Error("Screenshot requires one target");
    if (!visible(matches[0])) {
      throw new Error("Screenshot target is not visible");
    }
    const rect = bounds(matches[0], false);
    return { ...rect, x: rect.x + scrollX, y: rect.y + scrollY, scale: 1 };
  }

  return globalThis[key] = {
    select,
    snapshot,
    // For `find`: does not replace the baseline of the next snapshot diff.
    rows: () => rowsIn(document),
    bounds,
    visible,
    reference,
    walk,
    clip,
  };
})();
