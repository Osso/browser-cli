(() => {
  // The canvas stays detached. Only its transparent label layer goes to the CLI.
  const canvas = document.createElement("canvas");
  canvas.width = Math.round(innerWidth * devicePixelRatio);
  canvas.height = Math.round(innerHeight * devicePixelRatio);
  const ctx = canvas.getContext("2d");
  ctx.scale(devicePixelRatio, devicePixelRatio);
  ctx.font = "bold 12px monospace";
  ctx.strokeStyle = "#ff0055";
  ctx.lineWidth = 2;
  for (const { el } of controls.walk(document)) {
    const { x, y, width, height } = controls.bounds(el, false);
    if (
      x + width < 0 || y + height < 0 || x >= innerWidth || y >= innerHeight
    ) continue;
    const ref = controls.reference(el);
    const span = Math.ceil(ctx.measureText(ref).width) + 6;
    const left = Math.max(0, Math.min(x, innerWidth - span));
    const top = Math.max(0, y - 17);
    ctx.strokeRect(x, y, width, height);
    ctx.fillStyle = "#ff0055";
    ctx.fillRect(left, top, span, 17);
    ctx.fillStyle = "white";
    ctx.fillText(ref, left + 3, top + 13);
  }
  return canvas.toDataURL("image/png").split(",")[1];
})();
