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

HTML parsing, style, shaping, layout and CPU painting run end to end. The [versioned display frame](docs/display.md) and the `fl-tree/1` conformance export share a layout pass. The offline dictionary harness can run scripts in [fl_script](crates/fl_script/README.md). See [engine verification](crates/fl_engine/README.md) for the full matrix, optional Windows renderer and remaining limitations. [WPT diagnostic runs](conformance/corpus/wpt/isolate_reftests.md) are reported separately.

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

MPL-2.0. See [LICENSE](LICENSE). The test fonts are under OFL-1.1; they are downloaded by script and not stored in the repo.

## 中文简介

用 Rust 写的原生 HTML/CSS 排版引擎，目标是覆盖所有主要文字，包括竖排、注音和词典条目，并且全自动地与真实浏览器对照验证。引擎已接入七维布局、绘制和 WPT 对照，宿主切换仍需通过所有验收项。欢迎认领文字或特性，中英文 issue / PR 都可以。

---

Built first for [Fushi](https://github.com/hajisensai/Fushi), an immersion language-learning suite, with the goal of replacing the WebViews used for reading and dictionary lookup once conformance is verified.
