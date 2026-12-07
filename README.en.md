<div align="center">

<img src="assets/icon-256.png" width="128" alt="Rove" />

# Rove

A Windows file manager. 

**one executable, no installer — just run it.**

[中文](README.md)

<p>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/built_with-Rust-dea584.svg" alt="Built with Rust"></a>
  <a href="https://slint.dev/"><img src="https://img.shields.io/badge/built_with-Slint-2379F4.svg" alt="Built with Slint"></a>
</p>

</div>

---

<p align="center"><img src="preview.png" alt="preview" /></p>

## Contributing

Rove is maintained by one person in their spare time, so **only pull requests are accepted**: issues are limited to collaborators. If you want something changed, send a PR.

**AI-assisted code is welcome.** Whatever you use — Claude Code, Copilot, anything else — the only requirement is that you understand what the patch does and are willing to stand behind it. Please make sure `cargo build` passes locally before opening the PR.

Build steps, commit-message style and code conventions are in [AGENTS.md](AGENTS.md).

---

## Sponsor

If this project has been useful to you, you can buy the author a coffee ☕️

<details open>
  <summary><b>Click to show the tip QR code (WeChat Pay)</b></summary>
  <br />
  <p align="center">
    <img src=".github/wechat_sponsor.png" width="250" />
    <br />
  </p>
  <p align="center">Thank you for your support! Your name will be recorded in the <a href="https://github.com/cap153/rove/blob/main/.github/SPONSOR.md#-%E6%84%9F%E8%B0%A2%E5%90%8D%E5%8D%95-backers">list of backers</a>.</p>
</details>

---

## Differences from Explorer

| Case                                            | Explorer                        | Rove                                                      |
|-------------------------------------------------|---------------------------------|-----------------------------------------------------------|
| Collapsing the sidebar                          | Not supported                   | Drag it to its narrowest to collapse; drag right to restore |
| Viewing several folders at once                 | Needs extra windows             | Tabs, plus a left/right split                             |
| Finding files                                   | No pinyin for Chinese names     | Pinyin works: `wyyyy` finds `网易云音乐`                   |
| Locating a folder in an Open / Save dialog      | Click through the folder tree   | Search from the docked bar, with recent folders and pinyin |
| Moving files between folders                    | Drag between two windows        | Collect in the staging tray, then copy / move once        |
| Renaming many files                             | Not available                   | Batch rename with highlighting and a live preview         |
| Context menu                                    | Fixed                           | Built-in items can be toggled, shell items hidden by keyword, custom actions added |

## Tabs and split view

- **Vertical tabs**: turn them on from the right-click menu on `This PC` in the sidebar.
- When split, `Ctrl+W` closes the right pane first, and a second press closes the tab.
- The tab bar and the address bar scroll sideways with the mouse wheel.
- The previous tabs are restored by default; **Settings → General → Start with** switches to opening This PC every time.

<p align="center"><img src="preview2.png" alt="preview" /></p>

## Low-memory mode and single instance

- **Low-memory mode** (on by default): closing to the tray releases the whole-disk index mapping and returns the working set to the system, taking the resident footprint from over a hundred MB down to single-digit MB; the price is that the first frame after waking has to be paged back in.
- Single instance: running `rove.exe` again, or using "Open file location" from elsewhere, opens a tab in the window that is already running instead of a second process.

## Taking over Explorer

- Folders opened through the takeover open in a new tab.
- No administrator rights are needed; only the current user's registry (`HKCU`) is written.
- `Win+E` is taken over as well.

## Operations

- Dragging uses the left button: hold `Ctrl` to copy, hold `Shift` to move, or press nothing to move on the same drive and copy across drives. Targets are folders, executables, the breadcrumbs, sidebar entries, and the other pane.
- `Ctrl+Z` / `Ctrl+Y` undo / redo the last file operation (copy, move, rename, new, delete to the Recycle Bin); a batch rename is undone as a whole. Only operations performed by Rove are affected.
- Double-clicking empty space goes up one level.
- Network locations follow Explorer, and can also be added by right-clicking a sidebar header.
- Right-clicking `This PC` in the sidebar customizes the sidebar.

## Whole-disk search

- Type a name into the search box on the This PC page to search the whole-disk index.
- The index is built in the background and saved to a file, so it is reused on the next launch; with administrator rights it reads the NTFS file tables, otherwise it walks directories.
- The first run needs one full scan (tens of seconds to a few minutes, depending on the number of files); Rove stays usable meanwhile and shows progress in the status bar.
- Typing in a normal folder filters the current folder first, then merges in results from its subfolders.

## Docked search bar

- While Rove is resident, a search bar appears next to the system Open / Save dialogs; type a folder name and press Enter or click to jump there.
- It only fills in the path: it does not take over the dialog's own buttons and sends no data anywhere.
- It keeps working after the main window is closed to the tray.
- It only works with the system's own Open / Save dialogs.

## Staging tray

- **Add to staging tray** on a selection collects files from different folders into the tray in the sidebar; **Copy** or **Move** once, from the destination.
- Collecting across tabs is supported.

## Batch rename

- **Batch rename** on a selection does plain-text or regular-expression replacement, on file names only, extensions only, or both.
- Every resulting name is previewed live on the right, with the entries that would fail marked (name clash, invalid characters, reserved names, name too long).
- Nothing is renamed until you confirm, and entries that fail validation are left untouched.

## Config and data

| What                                                  | Where                                   |
|-------------------------------------------------------|-----------------------------------------|
| Settings, network locations                           | `%APPDATA%\Rove\config.json`            |
| Context-menu actions (hand-editable, comments kept)   | `%APPDATA%\Rove\actions.toml`           |
| Search index                                          | `%LOCALAPPDATA%\Rove\index.bin`         |
| The memory kept when "Per-folder view and sort" is on | `%APPDATA%\Rove\views.json`             |
| Registry backup taken before Explorer takeover        | `%APPDATA%\Rove\shell_integration.json` |
| Found update, kept until you upgrade                  | `%APPDATA%\Rove\update.json`            |

Deleting these files resets Rove to a fresh state. Turning off Explorer takeover or autostart deletes the corresponding registry values automatically.

## Building

Requires a Rust toolchain.

```bash
# on Windows
cargo build --release
```

The result is a single `rove.exe` that runs from anywhere.

The repo ships a `justfile`, so with [just](https://github.com/casey/just) installed you don't have to remember the long commands:

```bash
just        # no arguments = list the available recipes
just rel    # release build with femtovg (OpenGL)
just skia   # release build with Skia (Direct3D 12)
just all    # build both renderer releases
```

`just skia` cross-compiles the msvc target from Linux/WSL:

```bash
sudo pacman -S --needed clang lld llvm   # use your distro's package names
rustup target add x86_64-pc-windows-msvc
cargo install cargo-xwin --locked
```

## Startup failure / no window

Rove falls back to CPU software rendering by itself when hardware rendering fails to initialize; if that is still not enough, set it by hand:

```bat
set SLINT_BACKEND=winit-software
rove.exe
```

To force the GPU instead, use `set SLINT_BACKEND=winit-femtovg`.

## Known limitations

- Only tested on Windows 10, 64-bit.
- Global search matches **file and folder names** only, not file contents.
- Dragging files to copy them onto the desktop blocks the UI; for large files use `Ctrl+C` / `Ctrl+V` instead.
- By default, indexing covers only local solid-state drives (HDDs can be included by enabling them in the settings); network drives and removable drives are not indexed.
- Explorer takeover only changes the current user's settings, so it may fight with other tools of the same kind.
- If the window was maximized when you last closed Rove, a brief white flash appears on startup or when waking from the tray.

## License

GPL-3.0-only — the full text is in [LICENSE](LICENSE).

Rove builds its interface with [Slint](https://slint.dev/), which is dual-licensed under
`GPL-3.0-only` or a commercial license. This project takes the GPL-3.0 option, so
**distributing a compiled Rove means shipping the source along with it** (also under
GPL-3.0). If the GPL does not work for you, buy a commercial Slint license and relicense.

Bundled third-party components:

| Component | License |
|---|---|
| [Slint](https://slint.dev/) | GPL-3.0-only / commercial |
| [Lucide](https://lucide.dev/) icons | ISC (partly derived from Feather, MIT), see `assets/menu-icons/LICENSE.txt` |
| [windows-rs](https://github.com/microsoft/windows-rs) | MIT / Apache-2.0 |

## References & Credits

Ideas for the interface and interactions were borrowed from these projects — thanks to their authors:

| Project | What was referenced |
| --- | --- |
| [PowerToys](https://github.com/microsoft/PowerToys) | Layout and interaction of the batch-rename window (PowerRename) |
| [pulse](https://github.com/jimmgreen/pulse) | Taking over Explorer via `IShellWindows` self-registration, the docked dialog search bar, and the sidebar drive-capacity display |
| [zsdesk](https://github.com/qiu7824/zsdesk) | System context menu, and research into a multi-tab Win32/COM implementation (Rove does not use its DLL-injection Explorer takeover) |
| [sigma-file-manager](https://github.com/aleksey-hoffman/sigma-file-manager) | Interface organisation, how information is presented, and the search index |
| [disktree](https://github.com/tobi/disktree) | Ideas for visualising disk capacity |
| [stools](https://github.com/cap153/stools) | A launcher by the same author; practical experience with pinyin search, Slint windows and shortcut handling |
