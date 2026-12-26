(controls, target) => {
  const found = [...controls.select(target)];
  if (found.length !== 1) {
    throw new Error(`Expected one element, found ${found.length}`);
  }
  const [element] = found;
  if (element.matches("input[type=password]")) throw new Error("denied");
  return element.matches("input, textarea, select")
    ? element.value
    : element.innerText;
}
