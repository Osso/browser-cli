"""Native action and screenshot cases for the private daemon page fixture."""

import subprocess
import time
from pathlib import Path
from struct import unpack_from
from tempfile import TemporaryDirectory

CAPTURE_X, CAPTURE_Y = 24, 40
CAPTURE_WIDTH, CAPTURE_HEIGHT = 144, 48
GREEN = bytes((40, 112, 72))
BLUE = bytes((64, 80, 160))
WHITE = bytes((255, 255, 255))
OUTLINE = bytes((255, 0, 0))
INK = bytes((0, 0, 0))
# Browser draws daemon labels with font8x8 0.3.1 BASIC_LEGACY glyphs (bit 0 is the
# leftmost pixel). Reference characters only: '@', base-36 digits and '.'.
GLYPHS = {
    "@": "3e637b7b7b031e00",
    ".": "00000000000c0c00",
    "0": "3e63737b6f673e00",
    "1": "0c0e0c0c0c0c3f00",
    "2": "1e33301c06333f00",
    "3": "1e33301c30331e00",
    "4": "383c36337f307800",
    "5": "3f031f3030331e00",
    "6": "1c06031f33331e00",
    "7": "3f3330180c0c0c00",
    "8": "1e33331e33331e00",
    "9": "1e33333e30180e00",
    "a": "00001e303e336e00",
    "b": "0706063e66663b00",
    "c": "00001e3303331e00",
    "d": "3830303e33336e00",
    "e": "00001e333f031e00",
    "f": "1c36060f06060f00",
    "g": "00006e33333e301f",
    "h": "0706366e66666700",
    "i": "0c000e0c0c0c1e00",
    "j": "300030303033331e",
    "k": "070666361e366700",
    "l": "0e0c0c0c0c0c1e00",
    "m": "0000337f7f6b6300",
    "n": "00001f3333333300",
    "o": "00001e3333331e00",
    "p": "00003b66663e060f",
    "q": "00006e33333e3078",
    "r": "00003b6e66060f00",
    "s": "00003e031e301f00",
    "t": "080c3e0c0c2c1800",
    "u": "0000333333336e00",
    "v": "00003333331e0c00",
    "w": "0000636b7f7f3600",
    "x": "000063361c366300",
    "y": "00003333333e301f",
    "z": "00003f190c263f00",
}

NATIVE_PAGE = (
    f"""<!doctype html><title>Native actions</title>
<style>
html {{ background: white; scrollbar-width: none; }}
body {{ margin: 0; width: 4000px; height: 4000px; }}
#capture {{
  appearance: none; position: absolute; box-sizing: border-box;
  left: {CAPTURE_X}px; top: {CAPTURE_Y}px;
  width: {CAPTURE_WIDTH}px; height: {CAPTURE_HEIGHT}px;
  padding: 0; border: 0; border-radius: 0; color: white;
  background: linear-gradient(to right, #287048 0 80%, #4050a0 80% 100%);
}}
main {{ position: absolute; top: 136px; left: 24px; }}
iframe {{ display: block; width: 240px; height: 50px; }}
#scroll {{ position: fixed; bottom: 8px; left: 8px; background: white; }}
</style>
<button id="capture">Capture target</button>
<main>
  <p><label for="country">Country</label>
  <select id="country">
    <option value="none">Choose</option>
    <option value="it-IT-extra">it-IT</option>
    <option value="it-IT">Italian</option>
  </select> <output id="selection">Country: none</output></p>
  <p><label><input id="subscribe" type="checkbox">Subscribe</label>
  <output id="subscription">Subscribe: off</output></p>
  <p><button id="preview">Preview</button> <output id="hover">Preview: idle</output></p>
  <iframe id="frame-tools" title="frame-tools" srcdoc="<button>Apply</button>
    <script>document.querySelector('button').onclick = () => parent.record('frame');</script>
  "></iframe>
  <div id="shadow-tools"></div>
  <output id="actions">Actions: none</output>
  <output id="viewport"></output>
</main>
<output id="scroll"></output>
"""
    + """
<script>
const byId = id => document.getElementById(id);
const show = (id, value) => { byId(id).textContent = value; };
const actions = [];
function record(name) {
    actions.push(name);
    show('actions', 'Actions: ' + actions.join(', '));
}
const shadow = byId('shadow-tools').attachShadow({mode: 'open'});
shadow.innerHTML = '<button>Apply</button>';
shadow.querySelector('button').onclick = () => record('shadow');
byId('country').onchange = ({target}) => show('selection', 'Country: ' + target.value);
byId('subscribe').onchange = ({target}) =>
    show('subscription', 'Subscribe: ' + (target.checked ? 'on' : 'off'));
byId('preview').onpointerenter = () => show('hover', 'Preview: hovered');
byId('preview').onclick = () => show('hover', 'Preview: clicked');
function reportScroll() { show('scroll', `Scroll: ${scrollX},${scrollY}`); }
function reportViewport() { show('viewport', `${innerWidth}x${innerHeight}`); }
addEventListener('scroll', reportScroll);
// Hidden daemon views move but dispatch no scroll events; poll the position instead.
setInterval(reportScroll, 100);
addEventListener('resize', reportViewport);
reportScroll();
reportViewport();
</script>"""
)


def check_native(page):
    from daemon_page import control

    page.open("native.html")
    rows = page.snapshot()
    country = control(rows, "Country", "combobox")["ref"]
    subscribe = control(rows, "Subscribe", "checkbox")["ref"]
    preview = control(rows, "Preview", "button")["ref"]
    frame = control(rows, "Apply", "button", "frame-tools")["ref"]
    shadow = control(rows, "Apply", "button", "shadow-tools")["ref"]

    page.text("#selection", "Country: none")
    page.call("select", country, "it-IT")
    page.text("#selection", "Country: it-IT")

    page.text("#subscription", "Subscribe: off")
    page.call("check", subscribe)
    page.text("#subscription", "Subscribe: on")
    page.call("uncheck", subscribe)
    page.text("#subscription", "Subscribe: off")

    page.text("#hover", "Preview: idle")
    page.call("hover", preview)
    page.wait("--text", "Preview: hovered")
    page.text("#hover", "Preview: hovered")

    page.text("#actions", "Actions: none")
    page.call("click", frame)
    page.text("#actions", "Actions: frame")
    page.call("click", shadow)
    page.text("#actions", "Actions: frame, shadow")

    # A reference click may scroll its target into view; measure from where it left the page.
    time.sleep(0.3)
    x, y = map(
        int, page.call("get", "text", "#scroll").removeprefix("Scroll: ").split(",")
    )
    for direction, distance, position in (
        ("down", "180", (x, y + 180)),
        ("right", "140", (x + 140, y + 180)),
        ("up", "180", (x + 140, y)),
        ("left", "140", (x, y)),
    ):
        page.call("scroll", direction, distance)
        expected = "Scroll: {},{}".format(*position)
        # Poll for the exact text: `wait --text` matches substrings such as 140,199 for 140,19.
        deadline = time.monotonic() + 2.5
        while (
            page.call("get", "text", "#scroll") != expected
            and time.monotonic() < deadline
        ):
            time.sleep(0.1)
        page.text("#scroll", expected)


def read_png(path):
    with path.open("rb") as stream:
        header = stream.read(33)
    if len(header) != 33 or not header.startswith(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"):
        raise ValueError(f"{path.name}: missing PNG header")
    width, height = unpack_from(">II", header, 16)
    try:
        rgb = subprocess.run(
            ["/usr/bin/magick", str(path), "-depth", "8", "rgb:-"],
            check=True,
            stdout=subprocess.PIPE,
            timeout=10,
        ).stdout
    except subprocess.CalledProcessError as error:
        raise ValueError(f"{path.name}: ImageMagick failed: {error}") from error
    stride = width * 3
    if len(rgb) != height * stride:
        raise ValueError(f"{path.name}: wrong RGB data size for {width}x{height}")
    return (width, height), [rgb[i : i + stride] for i in range(0, len(rgb), stride)]


def capture_png(page, directory, name, *flags):
    path = directory / f"{name}.png"
    page.call("screenshot", "--format", "png", *flags, str(path))
    return read_png(path)


def pixel(rows, x, y):
    return rows[y][3 * x : 3 * x + 3]


def annotate(rows, ref):
    """Draw the expected outline and reference label of the capture button."""
    rows = [bytearray(row) for row in rows]

    def put(x, y, color):
        rows[y][3 * x : 3 * x + 3] = color

    right, bottom = CAPTURE_X + CAPTURE_WIDTH - 1, CAPTURE_Y + CAPTURE_HEIGHT - 1
    for x in range(CAPTURE_X, right + 1):
        put(x, CAPTURE_Y, OUTLINE)
        put(x, bottom, OUTLINE)
    for y in range(CAPTURE_Y, bottom + 1):
        put(CAPTURE_X, y, OUTLINE)
        put(right, y, OUTLINE)
    top = CAPTURE_Y - 12
    for y in range(top, CAPTURE_Y):
        for x in range(CAPTURE_X, CAPTURE_X + 9 * len(ref) + 3):
            put(x, y, WHITE)
    for index, char in enumerate(ref):
        for row, bits in enumerate(bytes.fromhex(GLYPHS[char])):
            for bit in range(8):
                if bits >> bit & 1:
                    put(CAPTURE_X + 2 + 9 * index + bit, top + 2 + row, INK)
    return rows


def check_viewport(page):
    from daemon_page import require

    page.open("viewport.html")
    viewport = page.call("get", "text", "#viewport")
    with TemporaryDirectory(prefix="browser-viewport-") as tmp:
        directory = Path(tmp)
        size, plain = capture_png(page, directory, "plain")
        require(f"{size[0]}x{size[1]}" == viewport, (size, viewport))
        require(pixel(plain, 8, 8) == WHITE, "Wrong viewport origin")
        require(
            pixel(plain, CAPTURE_X + 8, CAPTURE_Y + 8) == GREEN,
            "Wrong viewport content",
        )
        for quality, flags in ((15, ()), (90, ("--quality", "90"))):
            path = directory / f"quality-{quality}.jpg"
            page.call("screenshot", *flags, str(path))
            details = subprocess.check_output(
                ["/usr/bin/magick", "identify", "-format", "%m %wx%h %Q", str(path)],
                text=True,
                timeout=10,
            )
            require(details == f"JPEG {viewport} {quality}", details)
    print(f"  {viewport} viewport, PNG pixels, JPEG quality 15 and 90")


def check_screenshots(page):
    from daemon_page import control, require

    page.open("captures.html")
    ref = control(page.snapshot(), "Capture target", "button")["ref"]
    viewport = tuple(map(int, page.call("get", "text", "#viewport").split("x")))
    with TemporaryDirectory(prefix="browser-daemon-native-") as tmp:
        directory = Path(tmp)
        element_size, element = capture_png(
            page, directory, "element", "--element", ref
        )
        require(element_size == (CAPTURE_WIDTH, CAPTURE_HEIGHT), (ref, element_size))
        require(pixel(element, 8, 8) == GREEN, "Element crop missed its left edge")
        require(
            pixel(element, CAPTURE_WIDTH - 8, 8) == BLUE,
            "Element crop missed its right edge",
        )

        plain_size, plain = capture_png(page, directory, "plain")
        crop = slice(3 * CAPTURE_X, 3 * (CAPTURE_X + CAPTURE_WIDTH))
        require(
            element == [row[crop] for row in plain[CAPTURE_Y:][:CAPTURE_HEIGHT]],
            "Element crop differs from its viewport pixels",
        )
        annotated_size, annotated = capture_png(
            page, directory, "annotated", "--annotate"
        )
        require(
            plain_size == annotated_size == viewport,
            (plain_size, annotated_size, viewport),
        )
        # The capture button is the only control in this part of the viewport.
        right = 3 * (CAPTURE_X + CAPTURE_WIDTH + 32)
        bottom = CAPTURE_Y + CAPTURE_HEIGHT + 16
        expected = annotate(plain, ref)
        require(
            all(expected[y][:right] == annotated[y][:right] for y in range(bottom)),
            f"Annotation near the capture button is not the outline and label {ref}",
        )

        after_size, after = capture_png(page, directory, "after")
        require(
            after_size == plain_size and after == plain,
            "Annotation changed the next plain capture",
        )
        page.text("#scroll", "Scroll: 0,0")
