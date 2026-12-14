# 文字与特性

唯一登记源是 [conformance/scripts.toml](../conformance/scripts.toml)，本页只是说明；进度以 `conformance/ratchet.json` 为准。

## T0：Fushi 界面语言（切换前必须 100%）

| 文字 id | 界面语言 | 关键特性 |
|---|---|---|
| `latin` | en de es fr id it nl pt-BR tr vi | 断行、连字符、越南语叠加声调、土耳其语大小写、两端对齐、OpenType 特性（连字 / 小型大写 / 数字样式） |
| `cyrillic` | ru | 断行、连字符、组合符 |
| `arabic` | ar | bidi、连写整形、元音符号、两端对齐、阿拉伯-印度数字 |
| `thai` | th | 字典断词、上下元音与声调叠放 |
| `japanese` | ja | 横排、竖排、ruby、竖排 ruby、禁则、标点挤压、纵中横、着重号、东亚字形变体（font-variant-east-asian） |
| `han-simplified` | zh-CN | 横排、竖排、ruby（拼音）、禁则、标点挤压 |
| `han-traditional` | zh-HK | 横排、竖排、标点居中、ruby（粤拼）、禁则 |
| `hangul` | ko | 横排、竖排、keep-all、断行 |

## T1：其余主要文字（「绝大多数语言」）

希伯来、波斯 / 乌尔都（含 Nastaliq）、天城、孟加拉、泰米尔、泰卢固、古吉拉特、僧伽罗、高棉、老挝、缅甸、藏、蒙古（竖排）、希腊、亚美尼亚、格鲁吉亚、埃塞俄比亚、Emoji。

T1 文字同样走只升不降守卫；要把它提到 T0（例如 Fushi 新增了界面语言），在 `scripts.toml` 改 `tier = 0`，补冒烟用例和守卫格子。

## 认领

在 `scripts.toml` 里给文字加 `owners = ["你的账号"]`，并在 `.github/CODEOWNERS` 加对应语料目录，随 PR 提交。
