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
    if (
      !el.checkVisibility({
        opacityProperty: true,
        visibilityProperty: true,
      }) || !rect.width || !rect.height
    ) {
      return "not visible";
    }
    if (el.closest(disabled)) return "disabled";
    if (action === "click") {
      const hit = document.elementFromPoint(
        rect.x + rect.width / 2,
        rect.y + rect.height / 2,
      );
      if (!hit || !el.contains(hit)) {
        return "center covered or outside viewport";
      }
      if (hit.closest(disabled)) return "disabled";
      return;
    }
    if (el.matches("input[type=file i]") && action !== "type") return;
    if (action === "attach") return "not a file input";
    const editable = el instanceof HTMLTextAreaElement ||
      (el instanceof HTMLInputElement && textTypes.includes(el.type));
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
    const matches = document.querySelectorAll(selector);
    const rect = el.getBoundingClientRect();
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
    const matches = document.querySelectorAll(selector);
    if (matches.length > 1) {
      throw new Error(`Ambiguous target: ${matches.length} matches`);
    }
    const el = matches[0];
    const rect = el?.getBoundingClientRect();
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
    if (el.type === "file" && el instanceof HTMLInputElement) return el;
    return write(el);
  };
});
