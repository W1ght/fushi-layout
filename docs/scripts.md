# 文字与特性

唯一登记源是 [conformance/scripts.toml](../conformance/scripts.toml)，本页只是说明；进度以 `conformance/ratchet.json` 为准。

## T0：Fushi 界面语言（切换前必须 100%）

| 文字 id | 界面语言 | 关键特性 |
|---|---|---|
| `latin` | en de es fr id it nl pt-BR tr vi | 断行、连字符、越南语叠加声调、土耳其语大小写、两端对齐、OpenType 特性（连字 / 小型大写 / 数字样式） |
| `cyrillic` | ru | 断行、连字符、组合符 |
| `arabic` | ar | bidi、unicode-bidi 各取值、连写整形、元音符号、两端对齐、阿拉伯-印度数字 |
| `thai` | th | 字典断词、上下元音与声调叠放 |
| `japanese` | ja | 横排、竖排、text-orientation、sideways-rl / sideways-lr、ruby、竖排 ruby、禁则、标点挤压（含行首 / 行末）、纵中横、着重号、东亚字形变体（font-variant-east-asian）、中西文自动间距、两端对齐字间扩展 |
| `han-simplified` | zh-CN | 横排、竖排、ruby（拼音）、禁则、标点挤压（含行首 / 行末）、中西文自动间距、两端对齐字间扩展 |
| `han-traditional` | zh-HK | 横排、竖排、标点居中、ruby（粤拼）、禁则、行首 / 行末挤压、中西文自动间距、两端对齐字间扩展 |
| `hangul` | ko | 横排、竖排、keep-all、断行 |

## T1：其余主要文字（「绝大多数语言」）

希伯来、波斯 / 乌尔都（含 Nastaliq）、天城、孟加拉、泰米尔、泰卢固、古吉拉特、僧伽罗、高棉、老挝、缅甸、藏、蒙古（竖排）、希腊、亚美尼亚、格鲁吉亚、埃塞俄比亚、Emoji。

T1 文字同样走只升不降守卫；要把它提到 T0（例如 Fushi 新增了界面语言），在 `scripts.toml` 改 `tier = 0`，补冒烟用例和守卫格子。

## 认领

在 `scripts.toml` 里给文字加 `owners = ["你的账号"]`，并在 `.github/CODEOWNERS` 加对应语料目录，随 PR 提交。

## 中日文间距属性（Chrome 158）

按 Blink 机制实现，代码在 `crates/fl_engine/src/text/cjk_spacing.rs`（字符分类）与
`crates/fl_engine/src/cjk_spacing_layout.rs`（行内布局接线）：

- `text-spacing-trim`：`normal` / `space-all` / `space-first` / `trim-start`。相邻标点挤压（`halt` / `vhal`）
  在 `space-all` 以外都做，并默认开启字体的 `chws` / `vchw`；字体带 `chws` 时段内交给字体，只补段首尾边界。
  段首开标点只有 `trim-start` 挤压，折行行首开标点 `space-first` 与 `trim-start` 挤压（Blink 的 `normal`
  不挤压折行行首）；行末闭标点放不下时挤压（`space-all` 以外），横排竖排都做。
- `text-autospace`：Blink 只认 `no-autospace`（初始值）与 `normal`。UTR #59 Wide 与 Narrow 相邻处在前一字后加
  主字体「水」字宽的 1/8；Conditional（ASCII 句读等）在中文（`zh` 宏语言，按块容器 `lang`）里按 Narrow。
  行末的间距随断行去掉；`text-orientation: upright` 下 Blink 关闭（引擎尚不支持 upright）。
- `text-justify`：`auto` / `none` / `inter-word` / `inter-character`（`distribute` 解析为 `inter-character`）。
  扩展机会按 Blink `JustificationContext`：`auto` 时空白与 CJK 表意文字 / 符号前后都有机会，行末机会去掉，
  16.16 定点均分、最后一处领取余数。横排与竖排都做。
- `hanging-punctuation` 与 `text-spacing` 简写在 Blink 仍是 test 状态的运行时开关，Chrome 158 不支持，
  引擎同样不解析，`@supports` 也返回假。
