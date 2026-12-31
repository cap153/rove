# AGENTS.md

Rove — a Windows file manager in Rust + Slint (custom-drawn, borderless window).

## Build & verify

- **Windows (default)**: use PowerShell and native MSVC (`x86_64-pc-windows-msvc`).
- Run only the checks needed for the change. For **UI-only changes**, check the edited
  files for syntax errors only, unless the user asks for more.
- Do not routinely chain `cargo check`, `cargo clippy --all-targets`, a full `cargo build`
  and `git diff --check`.
- Prefer headless checks. Ask before opening desktop windows, taking focus, switching
  keyboard layouts or sending mouse or keyboard input.
- When a build is needed, use `cargo build --features skia` (`just debug`) for Skia.
- For the femtovg fallback, use `cargo build` (`just debug-femtovg`).
- **Debug only.** Leave `--release`, `just rel`, `just skia`, `just all` and `just notes` to the user.
- Builds must have **0 errors and 0 warnings** in the same round.
- Add focused tests **only for hard-to-diagnose bugs or bugs likely to recur**.
  Remove temporary verification code after use.
- Do not run tests every round. Run them only on an explicit request for a code check
  or tests, or when unsure about a change to pure logic already covered by unit tests.
- On Windows, use `cargo test --features skia` for Skia or `cargo test` for femtovg.

### WSL cross-builds

- Skia: `cargo xwin build --target x86_64-pc-windows-msvc --features skia`.
- femtovg: `cargo build --target x86_64-pc-windows-gnu`.
- Tests, when warranted: `cargo test --target x86_64-pc-windows-gnu`.

### Manual deployment on Windows

- Deploy only on request. Stop old Rove instances before copying the executables.
- Copy `target\debug\rove.exe` after **each** native build, before building the other renderer:
  Skia → `$HOME\Downloads\rove-dbg-skia.exe`; femtovg → `$HOME\Downloads\rove-dbg-menu105.exe`.

## Git

- The user commits. Reading `git status` / `git diff` is fine; never commit, stash, or
  checkout on your own.
- Write commit messages only when asked. First line = what the user can notice; body
  grouped by feature. No internal names, paths, jargon, or development history. Do not
  mention defects introduced and fixed in the same change.
- Do not edit READMEs unless asked.

## Code conventions

- No filesystem work on the UI thread. Run directory listing, thumbnails, folder sizes
  and search on workers; merge results in the 40 ms main poll.
- Never use `if x.borrow() … { x.borrow_mut() }`. Take one `borrow_mut()` for read/write;
  in callbacks use `try_borrow_mut()` and defer re-entrant work to the poll via a flag.
- Slint:
  - Use `TouchArea` for hover, not `Rectangle`.
  - For exact placement, use `x` / `y` outside layouts, not `HorizontalLayout` alignment.
  - Set `x: 0px` on left-aligned fixed-width layouts in free-position parents.
  - Do not rely on `word-wrap` for CJK text.
  - Avoid circular property bindings. Set one default and push values from Rust.
- One source per geometry value. Do not compute the same layout independently in Rust
  and Slint. Compute rows per column and column widths in Rust.
- Cache `view-size-changed` / `column-window-changed` arguments in Rust. Use geometry
  getters only as a first-frame fallback, never after resize, split or horizontal scroll.
- Keep ZH and EN index-aligned in `src/i18n.rs`. Change display strings there only;
  preserve internal IDs (`details`, `list`, `columns`, `icons-*`).
- Save `docs/tools/*.ps1` as UTF-8 with BOM and CRLF for Windows PowerShell 5.1.
  Save `config.json` as UTF-8 **without BOM**.

## Icons

- Use the supplied monochrome Lucide SVGs in `assets/menu-icons/` (`currentColor`,
  24×24 viewBox). Keep strokes at 1 px at 16 px. Use inline Slint only for simple shapes.
- Register outputs and tints in `tools/icons/src/catalog.rs`. Let the build or `just icons`
  generate 48×48 menu masks and UI PNGs. Do not edit generated files by hand.
- Run `just icons-check` and verify both renderers when adding icons.

## Single-line text inputs (hard rule)

- Use `SingleLineEdit` for single-line inputs, never a raw `TextInput` or a local substitute.
  Migrate legacy single-line inputs in the component you touch.
- Bind `mouse-pressed` to the window's winit left-button state; dialogs must forward it.
- Bind writable text with `<=>`; write model-backed edits back via `text-changed`.
- Keep `preferred-width: 0px`, `min-width: 0px`, inner `height: 100%` and inner width
  `max(root.width + root.scroll-x + 2px, root.content-w + 2px)`.
- Keep the focus `TouchArea` below `ContextMenuArea` / `TextInput`, never above.
- When testing input behavior, verify caret tracking, drag-selection from the right margin,
  auto-scroll at both edges, vertical centering and unchanged neighbor positions.

## Debugging UI problems

- Use `ROVE_LOG=2` and `logv!` for routine diagnostics (`[state]`, `[collay]`, `[sizer]`,
  `[view]`). Log only changes. Reserve `L0` and `!!` for real anomalies.
- For approved desktop probes, use `docs/tools/probe-window.ps1` and `docs/tools/probe-geometry.py`.
  Set `ROVE_PROBE_SCROLL_X`, `ROVE_PROBE_SCROLL_Y` or `ROVE_PROBE_SPLIT` only for probes.
  Switch to US layout (`00000409`) before synthesizing input. Follow `docs/tools/README.md`.
- Report before/after log lines or pixel measurements. State what was **not** verified.
