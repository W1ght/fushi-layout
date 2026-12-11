# WPT Reftest 子集（L3 规范自测基础）

本目录收录自 W3C [web-platform-tests](https://github.com/web-platform-tests/wpt) 的精简 CSS reftest 子集，用作 [docs/conformance.md](../../../docs/conformance.md) 中 **L3 规范自测**（测试页与参考页均由同一渲染端渲染，比较像素完全相等）的基础语料。

## 上游固定版本与许可

- **上游仓库**：`https://github.com/web-platform-tests/wpt`
- **固定提交**：`ad629d27cb65939098a0f994681e44c0c07f28d2`（2026-12-11）
- **许可协议**：测试页与参考页为 3-Clause BSD License，见同目录 [LICENSE](LICENSE)；`Ahem.ttf` 为公有领域（不承认公有领域的法域适用 CC0 1.0，见字体 name 表）

## 覆盖套件

共收录 5 个 CSS 测试套件、33 对正向 `match` reftest，并在 [wpt.toml](wpt.toml) 中登记上游路径、上游原始文件 sha256、改编说明、是否依赖 Ahem 与标注（`features` / `wpt_topics`）：

| 套件 | 数量 | 覆盖特性示例 |
|---|---:|---|
| `css-writing-modes` | 7 | `vertical-rl`、纵中横 `text-combine-upright`、`text-orientation`、`::marker` 方向、正交可用空间、跨书写模式绝对定位 |
| `css-ruby` | 7 | `ruby-align`、空白折叠、`empty-ruby-text-container`、RTL ruby、ruby 与浮动 |
| `css-text` | 7 | `word-break: keep-all`（Latin / CJK）、`text-align: end`（RTL）、`hyphens: none`、`text-transform: capitalize`、`word-break: break-word` 与 `overflow-wrap` |
| `css-text-decor` | 5 | 竖排删除线、`ruby` 下划线、`text-decoration-line`、`text-emphasis-position` / `style` |
| `css-fonts` | 7 | `font-kerning`、`font-size-adjust`（大小两档）、`font-size: 0`（块级行高与浮动宽度贡献）、`@font-face` 的 `unicode-range` 与 `font-weight: auto` |

## 锁定字体与 Ahem 替换策略

为严格遵守仓库「严禁系统字体回退、离线确定性」规则：

1. 测试页与参考页均移除上游 `/fonts/ahem.css` 与 `http(s)://` 外部资源依赖，统一引入仓库锁定样式表 [conformance/fonts/fonts.css](../../fonts/fonts.css)；
2. 上游 Ahem 测试字体已固定为 [conformance/fonts/fonts.json](../../fonts/fonts.json) 中的 `FL Ahem`（`Ahem.ttf`，取自同一次 WPT 提交，校验 sha256），页面内通过 `var(--fl-font-ahem)` 引用并在测试页标注 `<meta name="fl-ahem" content="true">`；
3. 指导文字与其余测试文本使用 `var(--fl-font-latin)`、`var(--fl-font-japanese)` 等锁定字体变量，不写 `serif` / `sans-serif` / `monospace` 等通用字体族；上游依赖 `monospace` + `ch` 的用例改用 Ahem（每个字形 1em 方块，`ch` 与字形宽度一致），保持等宽语义；上游 `support/fonts/` 里的 `@font-face` 字体换成 `conformance/fonts/files/` 里的锁定字体；
4. 上游无 DOCTYPE 的页面（怪异模式）保持无 DOCTYPE。

## 标注

- `features` / `<meta name="fl-features">`：[conformance/scripts.toml](../../scripts.toml) 已登记的 `<文字>/<特性>` 键，计入 T0 格子，只标用例真实测到的文字特性；
- `wpt_topics` / `<meta name="fl-wpt-topics">`：WPT 专用的 CSS 机制标签（如 `css-fonts/font-size-adjust`），**不计入 T0 格子**，只能取自 `wpt.toml` 的 `[topics]` 词表，不得与 `scripts.toml` 的键重名；
- 两者至少一个非空，测试页 meta 与清单必须完全一致（`cargo test` 的 `wpt_tests` 守卫）。

## 上游哈希

每个用例登记 `upstream_test_sha256` / `upstream_reference_sha256`（固定提交下上游原始文件的 sha256）。`cargo test` 离线校验格式与同一上游文件哈希一致；在线比对上游用手动脚本：

```sh
node conformance/corpus/wpt/check_upstream.mjs
```

## 本地验证

```sh
# 1. 拉取并校验全部 8 个锁定字体（含 Ahem.ttf）
node conformance/fonts/fetch_fonts.mjs

# 2. 用无头 Chromium 提取 WPT 语料（字体回退即失败）
node conformance/reference/extract.mjs conformance/corpus/wpt

# 3. 验证所有 (测试页, 参考页) 截图 L3 像素完全相等
node conformance/corpus/wpt/verify_reftests.mjs --dir conformance/out/reference --variant w360-h640-dpr2-f16-lhnormal-hor-light-s1

# 4. 在 WPT 默认 800x600@1x 视口再次验证（CI 两个视口都跑）
node conformance/reference/extract.mjs --viewport 800x600 --dpr 1 conformance/corpus/wpt
node conformance/corpus/wpt/verify_reftests.mjs --dir conformance/out/reference --variant w800-h600-dpr1-f16-lhnormal-hor-light-s1
```

参考答案以 CI（Linux `google-chrome`）为准。`wpt.toml` 里登记了 `reference_known_failure` 的用例在对应 variant 上应当「仍失败」，校验器把它们单独计数；在 Windows / macOS 本地跑时这些用例可能像素全等、被报成「已通过」，这是字体后端差异而非回归，见 [docs/conformance.md](../../../docs/conformance.md#参考端已知失败)。

## 新增 WPT 用例原则

- 必须从上述固定提交（或同步升级 `wpt.toml` 的 `[upstream].commit`）选取上游真实 `rel="match"` 用例；
- 同时在 `wpt.toml` 登记条目（含上游原始文件 sha256）并放入对应 `<suite>/` 与 `<suite>/reference/` 目录；
- 跑通 `cargo test`（含 `crates/fl_conformance/tests/wpt_tests.rs` 守卫）、`extract.mjs` 零字体回退，以及双视口 `verify_reftests.mjs` 通过（像素全等；参考端已知失败须仍失败）。
