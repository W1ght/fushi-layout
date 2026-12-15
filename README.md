# fushi-layout

**A native HTML/CSS layout engine in Rust, built for text in every script, and checked against real browsers automatically.**

It takes HTML and CSS and lays them out: line breaking, shaping, bidi, vertical writing, ruby. Hosts can draw the positioned glyphs and rectangles in the display list with their own renderer. The command-line tool also includes CPU renderers for pixel comparisons.

## Why

A WebView is a whole browser. Using one just to show your own HTML costs a lot:

- a heavy process and slow first paint;
- focus and keyboard trouble at the boundary with the host UI;
- rendering that differs from platform to platform;
- layout you cannot inspect or test from the host side.

This engine is for content you control: reader pages, dictionary entries, lyrics, card templates. It is not a general-purpose browser. Arbitrary websites still belong in a real browser engine.

## Goals

- **Every major script.** The first tier is Latin, Cyrillic, Arabic, Thai, Japanese, Simplified Chinese, Traditional Chinese and Korean. Eighteen more follow, including Hebrew, Devanagari, Bengali, Tamil, Khmer, Myanmar, Mongolian and Tibetan.
- **East Asian typography done properly.** This covers `writing-mode: vertical-rl`, ruby, line-breaking rules (kinsoku), punctuation compression and tate-chū-yoko.
- **Real-world dictionary content.** Entries from MDX/MDD, Yomitan, DSL and StarDict dictionaries must render correctly, including their CSS. The offline harness runs trusted MDX test scripts, including jQuery, with an embedded JS engine and a DOM subset. Keep scripting disabled for imported content.

## How correctness is measured

Correctness is not judged by eye. Every test page is rendered by reference browsers (headless Chromium, with WebKit as a second opinion) and by this engine, and the results are compared automatically. Each page runs across a matrix of viewport size, pixel density, font size, line height, writing mode, theme and UI scale.

| Layer | What is compared | Pass condition |
|---|---|---|
| L1 geometry | the rect of every box and every grapheme cluster | within 1/64 px of the reference |
| L2 pixels | the final frame vs a reference screenshot | identical except at glyph edges |
| L3 spec | WPT reftests | pixel-identical |

Fonts are pinned and hash-checked. A test that falls back to a system font fails instead of producing a reference. Each "script × feature" cell has a ratchet, so its pass count can only go up. A content type is considered done only when it passes 100%. Details: [docs/conformance.md](docs/conformance.md).

## Status

HTML parsing, style, shaping, layout and CPU painting run end to end. The [versioned display frame](docs/display.md) and the `fl-tree/2` conformance export share a layout pass. The offline dictionary harness can run scripts in [fl_script](crates/fl_script/README.md). See [engine verification](crates/fl_engine/README.md) for the full matrix, optional Windows renderer and remaining limitations. [WPT diagnostic runs](conformance/corpus/wpt/isolate_reftests.md) are reported separately.

## Quick start

Requires Rust 1.85+, Node 22+, and Chrome or Edge.

```sh
cargo test                                         # engine and harness tests, coverage guards
node conformance/fonts/fetch_fonts.mjs             # download pinned fonts (sha256-checked)
node conformance/reference/extract.mjs             # build reference dumps with local Chrome/Edge
cargo run -p fl_engine -- page.html --out actual.json
cargo run -p fl_conformance -- diff reference.json actual.json
```

`fl-conformance batch` runs the whole corpus across the matrix; run `fl-conformance --help` for every subcommand.

## Documentation

- [docs/architecture.md](docs/architecture.md): engine design and crate layout
- [docs/conformance.md](docs/conformance.md): comparison rules, matrix, arbitration between browsers
- [docs/scripts.md](docs/scripts.md): script tiers and per-feature progress
- [docs/dictionaries.md](docs/dictionaries.md): dictionary formats and capabilities
- [docs/matrix-injection.md](docs/matrix-injection.md), [docs/interaction-steps.md](docs/interaction-steps.md): how test variants and scripted interactions are defined

## Contributing

Pick a script or a feature, claim the issue, and fix things one class at a time. See [CONTRIBUTING.md](CONTRIBUTING.md) and [GOVERNANCE.md](GOVERNANCE.md). Issues and PRs in English or Chinese are both welcome.

## License

fushi-layout's own code is MPL-2.0. See [LICENSE](LICENSE).

Third-party code and data keep their original licenses:

- The crates vendored under `third_party/*` keep their upstream licenses; the `LICENSE*` files and `Cargo.toml` in each directory are authoritative. kurbo, resvg, svgtypes and usvg are MIT OR Apache-2.0; pxfm is BSD-3-Clause OR Apache-2.0; tiny-skia and tiny-skia-path are BSD-3-Clause; rquickjs-sys is MIT.
- rquickjs-sys bundles QuickJS-ng (MIT, `third_party/rquickjs-sys/quickjs/LICENSE`). Its `src/det_math.rs` ports math code from V8's `src/base/ieee754.cc` (V8 BSD-3-Clause, plus the Sun fdlibm notice that file carries). Its `src/glibc_tanh.rs` ports fdlibm `s_tanh.c` / `s_expm1.c` as shipped in glibc 2.43, under the Sun fdlibm notice, including Naohiko Shimizu's 1997 modification.
- Dictionary data embedded in the engine is covered by the `LICENSE` / `LICENSE.*` files in each `crates/fl_engine/data/*` directory. The word-break dictionaries `thai`, `lao`, `burmese` and `khmer` are Unicode-3.0 (ICU). The hyphenation dictionaries compiled in by default (`crates/fl_engine/data/hyphenation`, taken from Chromium) are per language MIT (de-1996, es, fr, it), Unicode-DFS-2015 (en-gb), FSFAP (en-us), BSD-3-Clause OR CC-BY-3.0 (nl) and BSD-3-Clause (pt). The Russian hyphenation dictionary (`crates/fl_engine/data/hyphenation-ru`) is LGPL-2.1 and is only compiled in with the `hyphenation-lgpl` cargo feature (off by default); without it the same file can be supplied at run time with `--hyphen-data`.
- Code ported from upstream projects keeps the upstream notices, and the crate `license` fields say so. `crates/fl_blur` ports Skia's blur code (BSD-3-Clause, `crates/fl_blur/LICENSE-SKIA`); its `glibc_mathf.rs` ports single-precision `powf` / `sinf` / `cosf` / `expf` / `log2f` from Arm optimized-routines (MIT OR Apache-2.0 WITH LLVM-exception, used under MIT, `crates/fl_blur/LICENSE-ARM-OPTIMIZED-ROUTINES`). `crates/fl_aaa` ports Skia's path rasterizer, stroker and dasher (BSD-3-Clause, `crates/fl_aaa/LICENSE-SKIA`). `crates/fl_engine` ports color, easing, image sampling, bitmap drawing, border and gradient code from Chromium / Blink 158 (Chromium BSD-3-Clause, `crates/fl_engine/LICENSE-CHROMIUM`; a few Blink files carry Apple / Adobe BSD-2-Clause or Google BSD-3-Clause headers, reproduced in `crates/fl_engine/LICENSE-BLINK-FILE-HEADERS`) and from Skia (`crates/fl_engine/LICENSE-SKIA`). Its JPEG decoder ports libjpeg-turbo (IJG license, `crates/fl_engine/LICENSE-IJG`; this software is based in part on the work of the Independent JPEG Group) and its WebP decoder ports libwebp (BSD-3-Clause, `crates/fl_engine/LICENSE-LIBWEBP`). `crates/fl_script/src/dom_shim.js` ports QuickJS-ng's `js_Date_parse` (MIT). The ported files and upstream revisions are listed in section 4 of THIRD_PARTY_NOTICES.

[THIRD_PARTY_NOTICES](THIRD_PARTY_NOTICES) lists every crate linked into the engine binary, including the extra crates of the optional `windows-skia` feature, with its version, SPDX license, copyright lines and full license text. Regenerate it with `node tools/third_party_notices.mjs` after dependency changes. The test fonts are under OFL-1.1. They are downloaded by script, are not stored in the repo, and are not part of the binary.

## 中文简介

用 Rust 写的原生 HTML/CSS 排版引擎，目标是覆盖所有主要文字，包括竖排、注音和词典条目，并且全自动地与真实浏览器对照验证。引擎已接入七维布局、绘制和 WPT 对照，宿主切换仍需通过所有验收项。欢迎认领文字或特性，中英文 issue / PR 都可以。本项目代码以 MPL-2.0 发布；`third_party/*` 下内置的 crate（含 QuickJS-ng 及移植自 V8 / fdlibm 的数学代码）、`crates/fl_blur` / `crates/fl_aaa` / `crates/fl_engine` 里移植自 Skia、Chromium / Blink 与 Arm optimized-routines 的代码，以及 `crates/fl_engine/data/*` 下的词典数据各自保留原许可（默认编入的断字词典为 MIT / Unicode-DFS-2015 / FSFAP / BSD-3-Clause 等，LGPL-2.1 的俄语断字词典只在开启 `hyphenation-lgpl` feature 时编入），汇总见 [THIRD_PARTY_NOTICES](THIRD_PARTY_NOTICES)。

---

Built first for [Fushi](https://github.com/hajisensai/Fushi), an immersion language-learning suite, with the goal of replacing the WebViews used for reading and dictionary lookup once conformance is verified.
