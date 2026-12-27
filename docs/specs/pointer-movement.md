# Human-like pointer movement

`click` and `hover` move the pointer to the target like a hand does. This is the default on `--browser browser`, `--browser agent` and `--browser chromium` (user decision, 2026-12-27). `--direct` turns it off.

The pointer exists only in the page. The desktop cursor does not move.

## Movement
- [x] A fast curved stroke stops near the target. A smaller, slower correction starts before it ends and finishes the movement. Below 60 px there is no correction.
- [x] Speed is low at the start, high in the middle and low at the end. Distance and target size set the duration. There is one move about every 8 to 14 ms; a slow page gets fewer moves, not a longer movement.
- [x] Each movement is different. The press point is near the center, not exactly on it.
- [x] All points stay in the viewport. A movement has at most 189 moves.
- [x] A movement takes at least 1 s (user decision, 2026-12-27) and at most 1.5 s. Only the extra moves to a target that moved are shorter.

## Click and hover
- [x] Chromium: a movement starts where the last command in this document left the pointer. In a new document it starts at a random point.
- [ ] Daemons: a movement starts at the last CLI pointer position in the tab, or at a random point if there is none in the view.
- [x] Chromium: after the movement the target is checked again. If the pointer does not hit it, the pointer moves again, now to the exact center. After four movements without a hit the command fails and does not press.
- [ ] Daemons: the same check before the press, with at most three movements. Open fault: on a target that always moves, the press can land beside it (Browser `eb16299c`).
- [x] Chromium: the button stays down for 50 to 110 ms.
- [ ] Daemons: the same press duration. A tab that closes, navigates or shows a dialog during the movement ends the command without a press.
- [x] Chromium: `check` and `uncheck` use the same input as `click`. The daemons set a checkbox without pointer input.

## `--direct`
- [x] Chromium `click`, `check`, `uncheck`: press and release at the exact center, without a move. `hover`: one move to the center.
- [ ] Daemons: `click_direct` and `hover_direct` send one move to the exact center; `click_direct` then presses and releases without pauses. They have the permission and signing rules of `click` and `hover`.

## Limits
- A click takes 1 to 1.5 s longer. Use `--direct` for long series of clicks.
- The path crosses other elements, so their hover effects can show. If one of them, such as a menu, stays open over the target, the command fails as covered; use `--direct`.
- If the user moves the mouse over the same tab during the movement, the page gets both pointers.
- This gives pages realistic pointer input. It is not a means to hide automation.
- WPE WebDriver is not changed; it ignores `--direct`.

## Code
- `pointer-path/` — the path generator, shared with the Browser daemon. `cargo run -p pointer-path --example draw` prints sample paths as SVG.
- `src/commands/action/pointer.rs` — Chromium dispatch and target check.
- `tests/pointer_cases.py` — live DOM events: path, variation, moving target, navigation, frame, `--direct`. `tests/chromium_pointer.py` runs them on Chromium, `tests/private_seat.py` on both daemons.
