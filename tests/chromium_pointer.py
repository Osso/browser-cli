"""Run with python3 -B tests/chromium_pointer.py target/debug/browser-cli."""

import sys

import pointer_cases
from chromium_actions import private_chromium
from chromium_controls import Page, control


class PointerPage(Page):
    def open_pointer(self):
        self.open("pointer.html", pointer_cases.PAGE)

    def frame_button(self):
        return control(self.rows(), "button", "Inner")["ref"]


if __name__ == "__main__":
    with private_chromium(sys.argv[1]) as fixture:
        page = PointerPage(*fixture)
        for name, check in pointer_cases.CASES:
            check(page)
            print("PASS", name)
