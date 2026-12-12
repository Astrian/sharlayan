# Third-Party Notices / 第三方资产与开源声明

The [UNLICENSE](./UNLICENSE) in this repository applies solely to the original source code authored for **Sharlayan**.
All third-party icons, fonts, and open-source libraries bundled in this repository or its release artifacts remain governed by their respective original licenses below.

本仓库根目录的 [UNLICENSE](./UNLICENSE) 仅适用于 **Sharlayan** 的原创源码。仓库及发行包中包含的第三方图标、字体与开源依赖均各自遵循其原有许可协议：

---

## 图标与字体资产 / Icons & Fonts

### Kenney Input Prompts
- **Author**: Kenney (Kenney.nl)
- **Source**: https://kenney-assets.itch.io/input-prompts
- **License**: Creative Commons Zero v1.0 Universal (CC0 1.0 — Public Domain)
- **Usage**: Gamepad button prompt SVG icons (Steam Deck / Xbox prompt glyphs).

### Remix Icon
- **Copyright**: Copyright (c) Remix Design Studio
- **Source**: https://remixicon.com/ (https://github.com/Remix-Design/RemixIcon)
- **License**: Apache License, Version 2.0 (`Apache-2.0`)
- **Usage**: Native launcher UI icons (`crates/sharlayan-app/assets/icons/`) and LAN Companion Auth mobile UI icons (`web/lan-auth/`).
- **License Text**: http://www.apache.org/licenses/LICENSE-2.0

### Allo
- **Author**: Josh Puckett
- **Source**: https://allo.joshpuckett.me / https://github.com/joshpuckett/allo
- **License**: SIL Open Font License, Version 1.1 (`OFL-1.1`)
- **Usage**: Latin glyphs, tabular numerals, arrows, and GPOS kerning statically instantiated (`ROND=30, opsz=14, ss01/ss03/ss05/tnum`) and merged with Noto Sans SC into the `Sharlayan UI Sans` AppImage bundle.

### Noto Sans SC & Noto Serif SC
- **Copyright**: Copyright Google LLC
- **Source**: https://fonts.google.com/noto
- **License**: SIL Open Font License, Version 1.1 (`OFL-1.1`)
- **Usage**: Embedded display serif bold subset (`NotoSerifSC-Bold-Subset.ttf`), CJK sans-serif glyphs merged into the `Sharlayan UI Sans` static TrueType bundle (`SharlayanUISans-Regular.ttf`, `SharlayanUISans-Bold.ttf`), and the 14°-sheared italic UI subset (`SharlayanSans-Italic-Subset.ttf`, renamed to `Sharlayan Sans` with no Reserved Font Name).

---

## 开源代码依赖 / Open-Source Code Dependencies

- **Rust workspace crates**: Declared in [Cargo.toml](./Cargo.toml) (`iced`, `resvg`, `ureq`, `serde`, `serde_json`, `x25519-dalek`, `chacha20poly1305`, `sha2`, `hkdf`, `ring`, `qrcode`, `image`, `png`, `flate2`, `crc32fast`, `adler2`, `zeroize`, `rand`, `base64`, `libc`, `urlencoding`, etc.), licensed under MIT / Apache-2.0 / BSD-3-Clause / ISC.
- **LAN Companion Auth frontend**: Declared in [web/lan-auth/package.json](./web/lan-auth/package.json) (`webjsx`, `unocss`, `remixicon`, `vite`, `@biomejs/biome`), licensed under MIT / Apache-2.0.
