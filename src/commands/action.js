((selector, action, text) => {
  let previous;
  const checkbox = action === "check" || action === "uncheck";
  const pointer = action === "click" || action === "hover" || checkbox;
  const point = pointer && text ? JSON.parse(text) : undefined;
  if (point && !globalThis.pointerStarted) {
    throw new Error("The page navigated during the pointer movement");
  }
  if (pointer) globalThis.pointerStarted = true;
  if (point) globalThis.pointerPosition = point;
  const textTypes = [
    "text",
    "search",
    "tel",
    "url",
    "email",
    "password",
    "number",
  ];

  const disabled = ':disabled, [aria-disabled="true" i], [inert]';

  function blocked(el, rect) {
    if (!controls.visible(el)) return "not visible";
    if (el.closest(disabled)) return "disabled";
    if (pointer) return rect ? undefined : "center covered or outside viewport";
    if (action === "select") {
      return el.localName === "select" ? undefined : "not a select control";
    }
    if (el.matches("input[type=file i]") && action !== "type") return;
    if (action === "attach") return "not a file input";
    const editable = el.localName === "textarea" ||
      (el.localName === "input" && textTypes.includes(el.type));
    if (!editable) return "not an editable text control";
    if (el.readOnly || el.matches('[aria-readonly="true" i]')) {
      return "read-only";
    }
  }

  function stable(el, rect) {
    return previous?.el === el && previous.type === el.type &&
      ["x", "y", "width", "height"].every((key) =>
        previous.rect[key] === rect[key]
      );
  }

  function receives(el, rect, { x, y }) {
    const [dx, dy] = [x - rect.x, y - rect.y];
    return dx >= 0 && dy >= 0 && dx < rect.width && dy < rect.height &&
      controls.bounds(el, true, { dx, dy }) !== null;
  }

  function chooseOption(el) {
    const options = [...el.options].filter((o) => o.value === text);
    if (options.length !== 1 || options[0].matches(":disabled")) {
      throw new Error("Expected one enabled option with this value");
    }
    if (el.selectedOptions.length === 1 && options[0].selected) return true;
    el.value = text;
    for (const type of ["input", "change"]) {
      el.dispatchEvent(new Event(type, { bubbles: true }));
    }
    if (!el.isConnected || el.value !== text) {
      throw new Error("Selection did not persist");
    }
    return true;
  }

  function write(el) {
    el.focus({ preventScroll: true });
    const matches = controls.select(selector);
    const rect = controls.bounds(el, false);
    if (
      matches.length !== 1 || matches[0] !== el || !stable(el, rect) ||
      blocked(el, rect)
    ) {
      throw new Error("Target changed during focus");
    }
    const old = el.value;
    const value = action === "type" ? old + text : text;
    el.value = value;
    if (el.value !== value) throw new Error("Control rejected value");
    el.dispatchEvent(new Event("input", { bubbles: true }));
    // Another value is fine: a page can format its input.
    if (value !== old && el.value === old) {
      throw new Error("The page restored the old value");
    }
    return true;
  }

  return () => {
    const matches = controls.select(selector);
    if (matches.length > 1) {
      throw new Error(`Ambiguous target: ${matches.length} matches`);
    }
    const el = matches[0];
    if (el && pointer) {
      el.scrollIntoView({
        behavior: "instant",
        block: "nearest",
        inline: "nearest",
      });
    }
    const rect = el && controls.bounds(el, pointer);
    const reason = el ? blocked(el, rect) : "not found";
    if (reason) {
      previous = undefined;
      return reason;
    }
    if (!stable(el, rect)) {
      previous = { el, rect, type: el.type };
      return "not stable";
    }
    if (action === "select") return chooseOption(el);
    if (checkbox) {
      if (!el.matches("input[type=checkbox i]")) {
        throw new Error("Not a checkbox");
      }
      if (el.checked === (action === "check")) return true;
      rect.ref = controls.reference(el);
    }
    if (pointer) {
      return JSON.stringify({
        ...rect,
        hit: point !== undefined && receives(el, rect, point),
        from: globalThis.pointerPosition,
        view: { x: 0, y: 0, width: innerWidth, height: innerHeight },
      });
    }
    if (el.type === "file" && el.localName === "input") return el;
    return write(el);
  };
});
