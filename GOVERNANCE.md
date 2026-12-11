# 治理

## 角色

| 角色 | 谁 | 权限 / 职责 |
|---|---|---|
| Maintainer | @hajisensai | 合并 PR、最终裁定、发布、改本文件 |
| Script owner | `conformance/scripts.toml` 里各文字的 `owners` | 审该文字的 PR（CODEOWNERS 自动请求）、分歧初审 |
| Contributor | 任何人 | 认领格子、提 PR、提用例、报对照失败 |

Script owner 由本人在 PR 里自荐、Maintainer 合并即生效；连续 90 天无活动自动移出。

## 合并规则

- `main` 只收 PR，CI 全绿 + 至少一个审查通过才能合并。改到某文字的 PR 需要该文字 owner（有的话）审过。
- 公共契约（`crates/fl_tree` 的格式、引擎对外 API）、容差、矩阵维度、仲裁顺序的变更需要 Maintainer 批准。

## 参考答案的仲裁顺序

参考引擎之间本身就不一致（尤其竖排、ruby、标点挤压）。判定以什么为准：

1. CSS 规范与 WPT 明确规定的，按规范；
2. 规范未定的，以 Chromium 为准；
3. Chromium 与 WebKit 不一致的点记进 `conformance/divergences.toml`（每条：用例、两边表现、规范依据、裁定、裁定人、日期），由 script owner 初审、Maintainer 裁定。裁定一次之后自动沿用，不再逐次讨论。

## 切换门槛

Fushi 里某类内容（查词弹窗 → 歌词 / Anki 模板 → 阅读器）从 WebView 切到 fushi-layout 的条件：它的语料在全部矩阵组合、全部 T0 格子上 L1 / L2 / L3 均 100% 通过。未达到之前不切换，也不做「部分语言走新引擎」的混合模式。切换后 Fushi 删除对应的 WebView 实现，不保留回退。
