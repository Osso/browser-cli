((selector, action, text) => {
  let previous;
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
    if (action === "click") {
      return rect ? undefined : "center covered or outside viewport";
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
    const value = action === "type" ? el.value + text : text;
    el.value = value;
    if (el.value !== value) throw new Error("Control rejected value");
    el.dispatchEvent(new Event("input", { bubbles: true }));
    return true;
  }

  return () => {
    const matches = controls.select(selector);
    if (matches.length > 1) {
      throw new Error(`Ambiguous target: ${matches.length} matches`);
    }
    const el = matches[0];
    if (el && action === "click") {
      el.scrollIntoView({
        behavior: "instant",
        block: "nearest",
        inline: "nearest",
      });
    }
    const rect = el && controls.bounds(el, action === "click");
    const reason = el ? blocked(el, rect) : "not found";
    if (reason) {
      previous = undefined;
      return reason;
    }
    if (!stable(el, rect)) {
      previous = { el, rect, type: el.type };
      return "not stable";
    }
    if (action === "click") return JSON.stringify(rect);
    if (el.type === "file" && el.localName === "input") return el;
    return write(el);
  };
});
