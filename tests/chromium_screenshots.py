"""Run with python3 -B tests/chromium_screenshots.py target/debug/browser-cli."""

import base64
import io
import json
import sys

from PIL import Image, ImageChops

from chromium_controls import Page, control, private_chromium

WHITE = (255, 255, 255)
GREEN = (40, 112, 72)
PINK = (255, 0, 85)
BLUE = (64, 80, 160)

SCREENSHOT_PAGE = """<!doctype html><title>Screenshot modes</title>
<style>
html { background: white; scrollbar-width: none; }
body { display: flow-root; margin: 0; width: 1440px; height: 1200px; }
button {
  appearance: none; display: block; box-sizing: border-box;
  width: 160px; height: 48px; margin: 32px 0 0 40px;
  border: 0; border-radius: 0; background: #287048; color: white;
}
#capture { margin-top: 64px; }
#other { background: #4050a0; }
#offscreen {
  position: absolute; left: 1420px; top: 1180px;
  width: 20px; height: 20px; background: #4050a0;
}
</style>
<button id="capture">Capture target</button>
<button id="other">Other target</button>
<div id="offscreen"></div>
<script>
let mutations = 0;
const observer = new MutationObserver(records => { mutations += records.length; });
window.startWatching = () => {
  observer.observe(document, {
    subtree: true, childList: true, attributes: true, characterData: true,
  });
  return window.pageState();
};
window.pageState = () => [mutations, document.documentElement.outerHTML, scrollX, scrollY];
window.expectedBadge = ref => {
  const canvas = document.createElement('canvas');
  canvas.height = 17;
  const ctx = canvas.getContext('2d');
  const font = 'bold 12px monospace';
  ctx.font = font;
  canvas.width = Math.ceil(ctx.measureText(ref).width) + 6;
  ctx.font = font;
  ctx.fillStyle = '#ff0055';
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  ctx.fillStyle = 'white';
  ctx.fillText(ref, 3, 13);
  return canvas.toDataURL('image/png').split(',')[1];
};
</script>"""


def capture_png(page, filename, *flags):
    path = page.root / filename
    page.call("screenshot", "--format", "png", *flags, str(path))
    with Image.open(path) as image:
        assert image.format == "PNG", (path, image.format)
        return image.convert("RGB")


def check_element(page, ref):
    image = capture_png(page, "element.png", "--element", ref)
    assert image.size == (160, 48), image.size
    assert image.getpixel((8, 8)) == GREEN, image.getpixel((8, 8))

    path = page.root / "ambiguous.png"
    result = page.run("screenshot", "--format", "png", "--element", "button", str(path))
    assert result.returncode > 0 and not path.exists(), result


def check_annotation(page, ref, viewport):
    plain = capture_png(page, "plain-before.png")
    annotated = capture_png(page, "annotated.png", "--annotate")
    assert plain.size == annotated.size == viewport, (
        plain.size,
        annotated.size,
        viewport,
    )

    edge = (40, 88)
    assert plain.getpixel(edge) == GREEN, plain.getpixel(edge)
    assert annotated.getpixel(edge) == PINK, annotated.getpixel(edge)

    # Compare glyph pixels with the same browser's font rasterization of the exact ref.
    encoded = page.eval(f"expectedBadge({json.dumps(ref)})")
    with Image.open(io.BytesIO(base64.b64decode(encoded))) as expected:
        box = (40, 64 - expected.height, 40 + expected.width, 64)
        assert plain.crop(box).getextrema() == tuple((c, c) for c in WHITE), box
        difference = ImageChops.difference(annotated.crop(box), expected.convert("RGB"))
        assert difference.getbbox() is None, (ref, difference.getbbox())
        assert annotated.getpixel((box[2], box[1] + 2)) == WHITE, ref

    for repeat in (1, 2):
        after = capture_png(page, f"plain-after-{repeat}.png")
        assert after.size == plain.size, (repeat, after.size)
        assert ImageChops.difference(plain, after).getbbox() is None, repeat


def check_jpeg_and_full(page, viewport):
    path = page.root / "quality-90.jpg"
    page.call("screenshot", "--quality", "90", str(path))
    # Compare against the standard quality-90 luminance quantization table.
    standard = io.BytesIO()
    Image.new("RGB", (8, 8)).save(standard, format="JPEG", quality=90)
    standard.seek(0)
    with Image.open(path) as image, Image.open(standard) as expected:
        assert image.format == "JPEG" and image.size == viewport, (
            image.format,
            image.size,
        )
        assert image.quantization[0] == expected.quantization[0], image.quantization[0]
        image.load()

    full = capture_png(page, "full.png", "--full")
    assert full.size == (1440, 1200), full.size
    assert full.getpixel((1430, 1190)) == BLUE, full.getpixel((1430, 1190))


def check_screenshots(page):
    page.open("screenshots.html", SCREENSHOT_PAGE)
    ref = control(page.rows(), "button", "Capture target")["ref"]
    width, height, scale = page.eval("[innerWidth, innerHeight, devicePixelRatio]")
    assert scale == 1 and 200 < width < 1440 and 200 < height < 1200, (
        width,
        height,
        scale,
    )
    viewport = (width, height)
    original = page.eval("startWatching()")

    check_element(page, ref)
    check_annotation(page, ref, viewport)
    check_jpeg_and_full(page, viewport)

    mutations, markup, x, y = page.eval("pageState()")
    assert mutations == 0, mutations
    assert [markup, x, y] == original[1:], (
        "Screenshot changed the document or scroll position"
    )


if __name__ == "__main__":
    with private_chromium(sys.argv[1]) as fixture:
        check_screenshots(Page(*fixture))
        print("PASS element, annotated, plain, JPEG quality 90, and full screenshots")
