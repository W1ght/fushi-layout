# fushi-layout

**A native HTML/CSS layout engine in Rust, built for text in every script, and checked against real browsers automatically.**

It takes HTML and CSS and lays them out: line breaking, shaping, bidi, vertical writing, ruby. It does not paint. The output is a display list of positioned glyph runs and rectangles, and the host app draws it with its own renderer, so it can show rich text without embedding a WebView. This repository ships no painter.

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
- **Real-world dictionary content.** Entries from MDX/MDD, Yomitan, DSL and StarDict dictionaries must render correctly, including their CSS. Scripts that MDX entries ship with, jQuery among them, run on an embedded JS engine with a DOM subset.

## How correctness is measured

Correctness is not judged by eye. Every test page is rendered by reference browsers (headless Chromium, with WebKit as a second opinion) and by this engine, and the results are compared automatically. Each page runs across a matrix of viewport size, pixel density, font size, line height, writing mode and theme.

| Layer | What is compared | Pass condition |
|---|---|---|
| L1 geometry | the rect of every box and every grapheme cluster | within 1/64 px of the reference |
| L2 pixels | the final frame vs a reference screenshot | identical except at glyph edges |
| L3 spec | WPT reftests | pixel-identical |

Fonts are pinned and hash-checked. A test that falls back to a system font fails instead of producing a reference. Each "script × feature" cell has a ratchet, so its pass count can only go up. A content type is considered done only when it passes 100%. Details: [docs/conformance.md](docs/conformance.md).

## Status

**Early prototype.** The pipeline runs end to end: HTML5 parsing (html5ever), style cascade with custom properties, ICU4X segmentation, bidi, HarfBuzz-style shaping (rustybuzz), block and inline layout, ruby, vertical text orientation and hyphenation. It currently passes 216 of the 282 checks tracked in [conformance/ratchet.json](conformance/ratchet.json). The display list only covers rects, borders, glyph runs and text decorations so far, and the layout code still builds the conformance dump (`fl_tree`) itself instead of producing it as a separate export. The script engine for dictionary JS is still in progress. The open issues list what comes next.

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

用 Rust 写的原生 HTML/CSS 排版引擎，目标是覆盖所有主要文字，包括竖排、注音和词典条目，并且全自动地与真实浏览器对照验证。引擎原型已能端到端跑通，对照通过 216 / 282 项检查。欢迎认领文字或特性，中英文 issue / PR 都可以。

---

Built first for [Fushi](https://github.com/hajisensai/Fushi), an immersion language-learning suite, where it replaces the WebViews used for reading and dictionary lookup.
