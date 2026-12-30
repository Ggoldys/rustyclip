# rustyclip

[![License](assets/badges/license.svg)](#license)
![Platform](assets/badges/platform.svg)
![Rust](assets/badges/rust.svg)
[![Download](assets/badges/releases.svg)](https://github.com/Ggoldys/rustyclip/releases/latest)

Clipboard history manager for Windows, written in Rust — a faster replacement
for `Win+V`.

![rustyclip demo](docs/readme/demo.gif)

- **Documentation (EN):** [docs/readme/readme.en.md](docs/readme/readme.en.md)
- **Документация (RU):** [docs/readme/readme.ru.md](docs/readme/readme.ru.md)

## Download

Get the latest binaries from
[**Releases**](https://github.com/Ggoldys/rustyclip/releases/latest) — single
portable exes for Windows 10/11 (no installer, no Visual C++ Redistributable
needed):

| File | Platform | Notes |
| --- | --- | --- |
| `rustyclip.exe` | Windows x64 | Standard 64-bit build (OpenGL) |
| `rustyclip-x86.exe` | Windows x86 (32-bit) | For 32-bit Windows (OpenGL) |
| `rustyclip-arm64.exe` | Windows on ARM (ARM64) | Uses DirectX 12 via wgpu; experimental, not yet tested on ARM hardware |

SHA-256 checksums are attached as `SHA256SUMS.txt`.

## Quick start

Put the exe in a permanent folder, run it (SmartScreen: “More info” →
“Run anyway”), and press `Ctrl+Shift+V`. Settings (autostart, language RU/EN)
open from the gear icon in the window; the trash icon next to it clears the
whole history after confirmation.

## rustyclip vs Windows clipboard (`Win+V`)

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

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Copyright (c) 2026 [Ggoldys](https://github.com/Ggoldys)
