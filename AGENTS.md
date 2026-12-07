# AGENTS.md

Rove — a Windows file manager in Rust + Slint (custom-drawn, borderless window).
This file is for AI / automation agents working in this repo: how to build, how to
verify, and which things break when touched carelessly. Human-facing docs live in
`README.md` / `README.en.md`.

## Build & verify

```bash
# Skia renderer (Direct3D 12) — the default recommendation, MSVC target
cargo xwin build --target x86_64-pc-windows-msvc --features skia

# femtovg renderer (OpenGL) — lightweight fallback, GNU target
cargo build --target x86_64-pc-windows-gnu
```

**Debug only during development**: only the two targets above. Leave `--release` and
the release-time `just` recipes (`rel` / `skia` / `all` / `notes`) to the user, who runs
them when publishing.

**Hard requirement**: builds must be **0 errors and 0 warnings** in the same round.

**Tests**: `cargo test --target x86_64-pc-windows-gnu` takes ~35 s. **Do not run it
every round** — run it only when the user explicitly asks for a code check / test run,
or when you changed pure logic that already has unit tests and you are genuinely unsure.
Everyday verification = build + on-machine probe (below).

**Deploying for the user to test by hand**: `Stop-Process` old instances first, then copy
the two exes to `C:\Users\captain\Downloads\rove-dbg-menu105.exe` (femtovg) and
`rove-dbg-skia.exe` (Skia). The app holds a global single-instance mutex: if an old
instance is alive, the new process hands off and exits by itself
(log line `forwarded to running daemon, exiting`).

**git**: the user commits. Reading `git status` / `git diff` is fine; **never**
`commit` / `stash` / `checkout` on your own. Write commit messages only when asked.
Don't touch the README unless the user asks.

**Commit messages**: first line = what the user can notice; body grouped by feature;
no internal names (types, paths, library terms), no jargon. Never mention a defect
that this same change introduced and then fixed — "I nearly broke X, then fixed it"
is noise to the reader. Describe the result, not the road there.

## Code conventions

- **No filesystem work on the UI thread**: directory listing, thumbnails, folder sizes
  and search all run on worker threads; results merge into the 40 ms main poll.
- **Never `if x.borrow() … { x.borrow_mut() }`** (`refcell_guard` rejects that shape).
  If you need read+write, take a single `borrow_mut()`; inside event callbacks use
  `try_borrow_mut()` plus a flag so the re-entrant work is finished by the poll.
- **Slint traps** (all of these have burned us):
  - `Rectangle` has no `has-hover`; wrap it in a `TouchArea` for hover;
  - children inside a layout cannot set `x` / `y`; leave the layout for absolute positioning;
  - `HorizontalLayout { alignment: center }` re-centers when one child hides — use
    absolute positioning instead;
  - a fixed-`width` layout inside a free-position parent gets centered unless `x: 0px`;
  - `wrap: word-wrap` does **not** break CJK text;
  - `in-out property … : other.thing` in both directions creates a binding loop — use an
    empty default property and push values from Rust.
- **Never treat UI getters as geometry truth**: `get_list_height()` / `get_view_width()` /
  `get_scroll_x_out()` return stale values after window resizing, split toggling and
  horizontal scrolling. Always use the numbers Slint passes in callback arguments
  (`view-size-changed` / `column-window-changed`), store them in Rust, compute from those.
  Getters are only a first-frame fallback.
- **One single source per geometry value**: rows-per-column and the column width table are
  computed in Rust and pushed down; Slint only reads them. Two independent computations
  drift by a frame and paint items into the wrong column.
- **i18n**: the ZH and EN arrays in `src/i18n.rs` are index-aligned; add a key to both
  (`dictionaries_are_aligned` fails otherwise). Change display strings only in the
  dictionaries — internal ids (`details` / `list` / `columns` / `icons-*`) are used by
  config, per-path view memory and shortcuts, so they stay.
- **Icons**: user-supplied single-color Lucide silhouettes. At small sizes (16 px) the
  stroke must be 1 px — 2 px smears the glyph. Verify both renderers when adding one.
  - Sources live in `assets/menu-icons/*.svg` (`stroke="currentColor"`, `viewBox 24`).
    Every icon has **two** derived artifacts: the 48×48 `.alpha` mask for native menus and
    the 48×48 tinted `assets/ui/*.png` for Slint. Filenames don't always match the source —
    the mapping table and the colour table are in `assets/menu-icons/README.md`; follow
    them instead of inventing a new name or tint.
  - Generate the Slint PNG by rendering **at 48×48** (`rsvg-convert -w 48 -h 48`, stroke
    colour baked in) or by the README's mask-then-composite order. Never composite a
    192px render onto a 48×48 canvas: ImageMagick crops it to the top-left corner and the
    icon ships as one zoomed fragment while the bbox still looks plausible. Check the
    result with `magick FILE -alpha extract -threshold 20% -format '%@' info:` — a full
    glyph is ~40–44 px inside the 48 px box.
  - Simple geometric glyphs may also be drawn inline in Slint (`Rectangle` + `Path`) —
    fine for a pixel-aligned box, but then it is a second style next to the PNG set, so
    prefer the PNG unless the shape is trivial.
- **PowerShell scripts** (`docs/tools/*.ps1`): when written from WSL they must be
  **UTF-8 with BOM + CRLF**, otherwise Windows PowerShell 5.1 decodes them as ANSI and dies
  with `The string is missing the terminator`. `config.json` is the opposite: **no BOM**.

## Debugging UI problems

- Logging: `logv!` only prints with `ROVE_LOG=2` (`L0` always prints). Layout diagnostics,
  all throttled by value: `[state]` (view / y / x, plus the rename overlay when active),
  `[collay]` (column layout), `[sizer]` (viewport size changes), `[view]` (save / restore
  on view switch). `L0` and `!!` are reserved for real anomalies — don't use them for
  routine diagnostics.
- Probes: `docs/tools/probe-window.ps1` (DPI-aware full-window screenshot + optional wheel
  scroll) together with `docs/tools/probe-geometry.py` (measures content right edge /
  horizontal thumb / vertical thumb from a screenshot). The app exposes
  `ROVE_PROBE_SCROLL_X` / `ROVE_PROBE_SCROLL_Y` / `ROVE_PROBE_SPLIT` env hooks for these;
  they are no-ops in normal runs.
- **Switch to a US keyboard layout before synthesizing input**: with a Chinese IME active,
  `SendKeys` / `keybd_event` are frequently swallowed (typing does nothing, `Alt+Left`
  doesn't fire — you'll see no `[nav] history jump` in the log). Use
  `LoadKeyboardLayout('00000409')` + `WM_INPUTLANGCHANGEREQUEST` +
  `ImmAssociateContextEx(hwnd, NULL, 0)`. Full snippet and the other pitfalls are in
  `docs/tools/README.md`.
- Claims need evidence: state the before/after log lines or the pixel numbers, and say
  explicitly what you did **not** verify.
