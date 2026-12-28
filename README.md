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
open from the gear icon in the window.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Copyright (c) 2026 [Ggoldys](https://github.com/Ggoldys)
