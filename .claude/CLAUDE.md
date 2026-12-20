# Zane's Utilities

The current desktop app lives in `egui/`. All 14 tools use Rust and egui. See [the README](../README.md), [user guide](../docs/GUIDE.md) and [verification notes](../egui/PARITY.md). Keep personal archives such as `ps.zip` out of source control.

## How the user likes to work

- Rebuild **one tool at a time**. The user says "Rebuild next tool" to move on. Finish each tool with tests, screenshots, docs and a
  short report.
- Work directly. For the egui conversion the user said "dont use the workflow" (the plan-and-build workflow in
  `.claude/workflows/`). Run a small workflow only when the user asks for one or turns ultracode on.
- Commit or push only when asked. On Windows use full refs: a tag named `Main` clashes with the branch `main`, so write
  `git push origin refs/heads/main:refs/heads/main`.
- Never capture the user's screen or desktop. Check windows with the app's own `--screenshot` option, or by listing window titles.
- Write in plain, short sentences. Say what was and was not verified.

## Development

Run `cargo run --release`, `cargo test --locked`, `cargo fmt --check` and `cargo clippy --locked --all-targets -- -D warnings` from the repository root. Cargo outputs builds to `egui/target`. The Windows app requires Rust 1.95 or newer and the MSVC C++ build tools.

Use `.\egui\tests\smoke.ps1 -Release` for isolated app previews. The optional `.\egui\tests\interop.ps1` extracts the reference files from Git history into a temporary folder. It needs Node and npm. The native build has no npm dependencies.

## egui 0.37 notes (checked in the crate source)

- `eframe::App::ui(&mut self, ui, frame)`. Panels: `egui::Panel::left/right/top/bottom(id)` and `CentralPanel`, which nest inside
  any `Ui`.
- `Frame::new()`, `CornerRadius::same(u8)`, `Margin::same(i8)`, `Shadow { offset: [i8;2], blur: u8, spread: u8, color }`.
- `Modal::new(Id::unique(..))` (`Id::new` is deprecated). `TextEdit::load_state/store_state` and `TextEditState::clear_undoer`.
- `ScrollArea::vertical_scroll_offset(f32::MAX)` gives a NaN rect and panics; scroll to the end with `ui.scroll_to_cursor_animation(Some(Align::BOTTOM), ScrollAnimation::none())`
  for a few frames. `scroll_area::State::offset` is private (use `clamped_offset()`, no setter). `Ui::put` moves the cursor; for an
  overlay button use `ui.interact(rect, id, sense)` and paint it. `ui.set_max_width(x)` can exceed the parent: use `available_width().min(x)`.
- Tests use `egui_kittest` 0.37 (`Harness::builder().with_context_setup(theme::install).build_ui_state(..)`, `get_by_label`,
  `get_by_role_and_label`, `key_press_modifiers`). Labels that appear twice (a heading and a button) need the role.
- The vault's scrypt and AES crates are set to `opt-level = 3` in debug builds (Cargo.toml), otherwise the tests take minutes.

## Pitfalls already hit

- In `perl -pi -e 's|...|...|'` a `\|` becomes regex alternation, and once mangled a file's first line. Use the Edit tool for code edits.
- Git Bash heredocs keep backslashes, but PowerShell 5.1 splits native arguments at double quotes: commit with `-F <file>`.
- `.gitignore` ignores `*.log`, so test fixtures are named `.txt`.
- Shared globals break parallel tests. Keep per-window state in the egui context (as `dialog.rs` does) or per test.
