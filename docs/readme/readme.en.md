# rustyclip

A clipboard history manager for Windows, written in Rust.
A faster replacement for `Win+V`: an instant compact window next to the cursor,
search across the whole history, inline image previews, copied files, pinned
entries, autostart and two interface languages.

> Русская версия: [readme.ru.md](readme.ru.md)

![rustyclip demo](demo.gif)

## Features

- **Text, images and files.** Unlike `Win+V`, it also keeps files copied in
  File Explorer (`CF_HDROP`). When pasting, it puts `CF_DIBV5`, `CF_DIB` and
  `PNG` on the clipboard at once, so images paste correctly into Paint, Word,
  browsers and messengers.
- **Inline previews:** image thumbnails (320×240), the first line of text, the
  file name; long lines are ellipsized to the actual window width.
- **Instant opening.** A compact vertical window (420×500) is created hidden at
  startup and appears in tens of milliseconds via a global hotkey next to the
  cursor (where you are about to paste), not in the middle of the screen; it
  flips back inside the work area near screen edges.
- **Search across all history** (multiple words, substring) and filters:
  All / Text / Images / Files / Pinned.
- **Keyboard and mouse.** `↑`/`↓` — select, `Enter` — paste into the previously
  active window, `Ctrl+P` — pin/unpin, `Ctrl+Del` — delete, `Esc` — close (in
  settings — go back). Clicking an entry pastes it; the `•••` button in the
  top-right corner of a row or a right click opens the menu: “Paste”,
  “Copy to clipboard” (put the entry back on the clipboard without pasting),
  “Pin/Unpin”, “Delete”.
- **Settings** open from the gear icon `⚙` in the top-right corner of the
  window: a “Start with Windows” checkbox and a language switch `[RU] [EN]`.
  The language changes immediately (tabs, menus, entry types, time, errors,
  tray menu) and is saved to `config.toml`.
- **Clear history.** The trash-can icon next to the gear removes all entries
  (including pinned ones) after confirmation; the confirmation stays open until
  Cancel, Clear or Esc. It also cleans image/thumbnail files and pending
  captures; stale capture jobs are invalidated through the shared history epoch
  so they cannot reappear in the history after clearing. A fading toast in the
  bottom-right corner confirms “History cleared” briefly; errors stay longer.
- **Tray.** Open history, pause/resume capture, autostart, open `config.toml`,
  quit. Left click shows/hides the history. Tooltip and menu are localized.
- **Privacy.** Honors the `ExcludeClipboardContentFromMonitorProcessing` and
  `CanIncludeInClipboardHistory` clipboard markers; there is an excluded process
  list (`excluded_processes`). The app never talks to the network.
- **Storage.** SQLite (`%APPDATA%\rustyclip\history.db`), images as PNG files
  in `images/` and thumbnails in `thumbs/`. Deduplication by SHA-256, automatic
  pruning by count and age (pinned entries are never pruned).
- **Single instance.** Launching it again shows the running instance's window
  and exits.
- **One portable exe.** The release build links the CRT statically (no Visual
  C++ Redistributable needed) and embeds the icon and version info.
  Requirements: Windows 10/11; x64/x86 builds require working OpenGL drivers
  (`eframe/glow`), ARM64 builds use DirectX 12 via `wgpu` (`eframe/wgpu`).

## Comparison with Win+V

| What | Windows (`Win+V`) | rustyclip |
| --- | --- | --- |
| Files from File Explorer | no | **yes** (`CF_HDROP`) |
| Search | partial (text only, last 25 entries) | **yes** (entire history) |
| Type filters / pinned | no | **yes** (All / Text / Images / Files / Pinned) |
| Rich text (HTML) | yes | no, plain text only |
| History size | 25 entries | 500 by default, configurable |
| Survives reboot | no (except pinned) | **yes** (SQLite) |
| Image previews in list | no | **yes** (thumbnails) |
| Invocation / window | `Win+V`, system panel | `Ctrl+Shift+V` (configurable), compact window next to the cursor |
| Tray + autostart | system panel | **yes** |
| UI languages | system UI | RU/EN switchable |
| Cross-device sync | yes (Microsoft account) | no, local only |

*Windows `Win+V` features depend on the Windows version and privacy settings.*

## Quick start

Files in [Releases](https://github.com/Ggoldys/rustyclip/releases/latest):

| File | Platform | Notes |
| --- | --- | --- |
| `rustyclip.exe` | Windows x64 | Standard 64-bit build (OpenGL) |
| `rustyclip-x86.exe` | Windows x86 (32-bit) | For 32-bit Windows (OpenGL) |
| `rustyclip-arm64.exe` | Windows on ARM (ARM64) | Uses DirectX 12 via wgpu; experimental, not yet tested on ARM hardware |

SHA-256 checksums are attached as `SHA256SUMS.txt`.

1. Download the matching exe from
   [Releases](https://github.com/Ggoldys/rustyclip/releases/latest) and copy it
   to a permanent folder, e.g. `%LOCALAPPDATA%\Programs\rustyclip\`. Avoid
   running it from an archive or a temporary folder.
2. Run the exe. If Windows SmartScreen warns (the exe is unsigned):
   “More info” → “Run anyway”.
3. The app appears in the tray. Press `Ctrl+Shift+V` to open the history.
4. Use the gear `⚙` in the top-right corner to enable “Start with Windows” and
   pick the language `[RU]` / `[EN]`; the trash-can icon next to it clears the
   whole history after confirmation.

Notes:

- Autostart writes the exe path to
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (value `rustyclip`). If
  you later move the exe, untick and tick the checkbox again (or remove the
  stale value).
- Settings and history live in `%APPDATA%\rustyclip` and are not copied with
  the exe. To keep the same settings on another PC, copy `config.toml` there.
- Administrator rights are not required.

## Controls

| Action | Key / mouse |
| --- | --- |
| Open / hide history | `Ctrl+Shift+V` (configurable in `config.toml`), left click on the tray icon |
| Select an entry | `↑` / `↓`, mouse hover |
| Paste into the previous window | `Enter` or click the entry |
| Copy to clipboard without pasting | row menu `•••` / right click → “Copy to clipboard” |
| Pin / unpin | `Ctrl+P` or the entry menu |
| Delete an entry | `Ctrl+Del` or the entry menu |
| Close the window | `Esc`, click outside the window, press the hotkey again |
| Clear all history | trash icon next to the gear; confirm with “Clear” (`Cancel`/`Esc` keep filter, search and selection) |
| Settings | gear `⚙` in the header; `Esc` goes back |
| Search | type into the “Search history…” field |
| Filters | click the All / Text / Images / Files / Pinned tabs |

## Settings (`config.toml`)

`%APPDATA%\rustyclip\config.toml` is created on first launch:

```toml
hotkey = "Ctrl+Shift+V"          # Ctrl/Alt/Shift/Win + key, F1..F24, etc.
max_items = 500                  # limit of unpinned entries
max_age_days = 30                # 0 — never prune by age
max_text_kb = 1024               # skip text larger than this
max_image_mb = 20                # skip images larger than this
max_files = 200                  # max paths in one copied file set
excluded_processes = ["keepass.exe", "keepassxc.exe", "1password.exe", "bitwarden.exe", "dashlane.exe"]
start_paused = false
language = "ru"                  # "ru" or "en"
```

- The language can be switched immediately from the settings panel (or by
  editing `language` and restarting).
- Other changes (`hotkey`, limits, `excluded_processes`, `start_paused`) take
  effect after a restart: tray menu → “Quit”, then launch again.
- `hotkey` format: modifiers `Ctrl`, `Alt`, `Shift`, `Win` plus a key from
  `A-Z`, `0-9`, `F1-F24`, `Space`, `Tab`, `Enter`, `Insert`, `Delete`, `Home`,
  `End`, `PageUp`, `PageDown`, arrow keys. At least one modifier is required.
  Examples: `Alt+V`, `Ctrl+Shift+V`, `Win+Shift+V`.
- If the hotkey is already taken by another program, registration fails — the
  error goes to `%APPDATA%\rustyclip\rustyclip.log` and the app stays
  accessible from the tray (“Open history”).
- Items larger than the limits (`max_text_kb`, `max_image_mb`) are skipped
  entirely, not truncated.

## Tray menu

- Open history (`Ctrl+Shift+V`)
- Pause capture / Resume capture
- Start with Windows (checkbox)
- Open `config.toml`
- Quit

## Where data is stored

Folder `%APPDATA%\rustyclip`:

- `config.toml` — settings;
- `history.db` (+ `-wal`, `-shm`) — history (SQLite, WAL);
- `images\` — full-size PNG images;
- `thumbs\` — PNG thumbnails (up to 320×240);
- `capture_queue\` — temporary spill files for the bounded capture queue
  (cleared at startup);
- `rustyclip.log` — errors and diagnostics (hotkey, autostart, capture, listener).

To clear the history, use the trash-can icon next to the gear in the window
(confirmation required; pinned entries are removed too; file-cleanup errors are
logged). Manually deleting `history.db`, `images`, `thumbs` and `capture_queue`
while the app is closed also works. The app sends no data over the network.

## Privacy

- The clipboard is snapshotted after a `WM_CLIPBOARDUPDATE` event; the clipboard
  sequence number is checked immediately after opening and again after the read.
- The marker formats `ExcludeClipboardContentFromMonitorProcessing` and
  `CanIncludeInClipboardHistory = 0` prevent an entry from being saved.
- The source app is detected from the clipboard owner process (`GetClipboardOwner`
  window, falling back to the foreground window). Processes in
  `excluded_processes` are not recorded. The source app name is shown in the
  list.
- Entries put on the clipboard by rustyclip itself are not captured again.

## Building from source

Requirements:

- Windows 10/11 (x64, x86 or ARM64);
- Rust stable (tested with 1.101) with the required targets:
  `rustup target add x86_64-pc-windows-msvc i686-pc-windows-msvc aarch64-pc-windows-msvc`;
- Visual Studio Build Tools 2022 with the C++ Build Tools workload (MSVC and
  Windows SDK for `link.exe`, `rc.exe` and building bundled SQLite); for ARM64
  also the “MSVC v143 — C++ ARM64/ARM64EC build tools” component.

```powershell
cargo build --release --locked --target x86_64-pc-windows-msvc   # Windows x64
cargo build --release --locked --target i686-pc-windows-msvc     # Windows x86 (32-bit)
cargo build --release --locked --target aarch64-pc-windows-msvc  # Windows on ARM
```

Outputs: `target\<target>\release\rustyclip.exe`.

- Release builds keep the default unwinding strategy (no `panic = "abort"`), so
  the listener supervisor can catch a panic and recreate the listener window;
  unwind tables make the binaries slightly larger.
- x64 and x86 use `eframe/glow` (OpenGL); ARM64 builds with `eframe/wgpu`
  (DirectX 12) — the renderer is selected per architecture in `Cargo.toml`.
- Static CRT linking is enabled in `.cargo/config.toml`
  (`-C target-feature=+crt-static`) for all three targets, so the exes do not
  depend on `VCRUNTIME140.dll`.
- `build.rs` (the `winresource` crate) embeds the icon `assets\icon.ico` and
  version metadata from `Cargo.toml`; `assets\icon.png` is used as the window
  icon.
- The tray icon is loaded from the exe resources (with a system icon fallback).

### Tests

```powershell
cargo test
```

53 tests pass; 8 are ignored by default:

- live clipboard tests: text/image/files roundtrip, corrupt `CF_DIBV5` fallback
  and failed image preparation;
- `rapid_clipboard_copy_probe` (100×15 ms, 500×5 ms, 1000×1 ms);
- `large_image_capture_probe` (10/50/100 MB DIB);
- `capture_queue_profile` (2300×64 KB jobs, RAM/spool accounting);
- large-history stress tests (20 000 rows in the store and UI row building/search).

The live clipboard tests modify the real Windows clipboard; run them only with
RustyClip stopped and your clipboard saved, preferably serialized:

```powershell
cargo test -- --ignored --test-threads=1
```

`cargo test -- --ignored` runs all eight ignored tests, including the stress
tests. Debugging: `rustyclip.exe --dump` prints the stored history (available in
debug and release builds) and `%APPDATA%\rustyclip\rustyclip.log` contains
errors.

## Architecture

```
src/
  main.rs           entry point, single instance, window icon, --dump
  shared.rs         cross-thread state: Core, capture queue/spool, history epoch,
                    media lock, event/paste channels, flags
  config.rs         config.toml and hotkey parsing
  paths.rs          folders under %APPDATA%\rustyclip (including capture_queue)
  history.rs        item model, hashing, previews
  i18n.rs           RU/EN localization
  store.rs          SQLite storage and Core logic (dedup, limits, pruning,
                    clear-history media cleanup)
  clipboard/win.rs  Win32 clipboard: text, DIB, HDROP, PNG read/write,
                    sequence check and DIB validation before snapshot
  platform.rs       supervised listener (hotkey, tray, show), clipboard capture
                    window (AddClipboardFormatListener), capture worker, paste
                    preparation, autostart
  paste.rs          focus restore and SendInput Ctrl+V
  app.rs            egui window: history, search, settings, clear confirmation,
                    toast, previews
  winutil.rs        Win32 helpers
build.rs            Windows resources (icon, version)
assets/             icon.ico, icon.png
```

Threads:

- **UI (main)** — eframe/egui. When idle the window is hidden
  (`ShowWindow(SW_HIDE)`) and consumes no CPU/GPU. On a `Show` event the
  listener positions the window next to the cursor and shows it, then the UI
  refreshes the list and takes focus. Hiding happens on a “settled” pass (no
  pending repaint events) plus one `WM_PAINT` nudge; otherwise eframe's event
  loop stays on `ControlFlow::Poll` and spins a core at 100%. The search cursor
  does not blink, and clipboard capture does not request repaints while the
  window is hidden.
- **listener** — supervised hidden Win32 window for the global hotkey, tray
  icon and show requests; it does not read the clipboard. If its message loop
  fails or panics, it is recreated after a 500 ms backoff; tray Quit stops the
  supervisor.
- **capture listener** — separate hidden Win32 window registered with
  `AddClipboardFormatListener`. On `WM_CLIPBOARDUPDATE` it snapshots the
  clipboard synchronously (sequence checks around the read; non-blocking timer
  retries when the clipboard is busy) and pushes the raw snapshot into a bounded
  queue (128 MB RAM / 256 MB disk spool).
- **capture worker** — pops snapshots (spilling oldest queued jobs to
  `capture_queue` when RAM is full), decodes DIB to RGBA, encodes PNG and a
  thumbnail, and writes the entry to SQLite. A shared history epoch drops stale
  jobs after clearing and a media lock serializes image writes/deletes.
- **paste preparation** — image read, clipboard format preparation and writing
  run on a worker thread, keeping the UI responsive for large images; the UI
  then hides, restores focus and sends `Ctrl+V`.

On paste, a background thread prepares the clipboard data (text/files, or
`CF_DIBV5` + `CF_DIB` + `PNG` for images) and writes it to the clipboard. The
clipboard owner is the listener window, so the capture listener recognizes the
change as RustyClip's own and skips it. The UI then hides, restores focus to the
target window and sends `Ctrl+V` via `SendInput`.

Clipboard formats read: `CF_HDROP` → files (paths only, not file contents),
first structurally valid `CF_DIBV5` (or `CF_DIB` fallback) → image (16/24/32 bpp,
BI_RGB / BI_BITFIELDS, alpha), otherwise `CF_UNICODETEXT` → text. Written:
`CF_UNICODETEXT`, `CF_HDROP` (`DROPFILES` with wide paths), `CF_DIBV5` +
`CF_DIB` + registered `PNG` format.

## Limitations and known issues

- Windows 10/11: builds for x64, x86 (32-bit) and ARM64 are provided. The
  ARM64 build uses DirectX 12 (`wgpu`) and has not been tested on real ARM
  hardware yet.
- The x64 and x86 builds require working OpenGL drivers (`eframe/glow`). On
  normal PCs with graphics drivers they work; in RDP or a VM with a basic
  display adapter the window may fail to create — the app exits and
  `rustyclip.log` contains `eframe failed`. The ARM64 build uses DirectX 12 via
  `wgpu` (`eframe/wgpu`).
- The exe is unsigned: SmartScreen may warn and antivirus software may flag it
  (global hotkey + clipboard monitoring + `SendInput`).
- A global hotkey conflict with another app: change `hotkey` in `config.toml`.
- Rare palettized DIB images (8 bpp and lower) are skipped.
- Some apps put “lazy”/non-standard DIB data on the clipboard; in that case the
  source app may be reported as the foreground window rather than the clipboard
  owner.
- No cloud sync and no shared history across devices.

## License

Licensed under either of [Apache License, Version 2.0](../../LICENSE-APACHE) or
the [MIT license](../../LICENSE-MIT) at your option.

Copyright (c) 2026 [Ggoldys](https://github.com/Ggoldys)

When distributing a built exe, third-party notices must also accompany it
(MIT/Apache dependencies, OFL fonts, Unicode-3.0, etc.).
