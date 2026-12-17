# 治理

## 角色

| 角色 | 谁 | 权限 / 职责 |
|---|---|---|
| Maintainer | @hajisensai、@W1ght | 合并 PR、最终裁定、发布、改本文件 |
| Script owner | `conformance/scripts.toml` 里各文字的 `owners` | 审该文字的 PR（CODEOWNERS 自动请求）、分歧初审 |
| Contributor | 任何人 | 认领格子、提 PR、提用例、报对照失败 |

Script owner 由本人在 PR 里自荐、Maintainer 合并即生效；连续 90 天无活动自动移出。

## 合并规则

- `main` 只收 PR，CI 全绿、审查对话全部解决才能合并。
- 任一 Maintainer 可以直接合并，包括自己开的 PR，不要求第二个人审批。审查照常做，但只有阻断项和应修项挡合并；建议项另开 issue / PR 跟进。
- 改到某文字的 PR 会自动请求该文字 owner（有的话）审查，owner 的意见由合并的 Maintainer 处理，不作为硬门槛。
- 公共契约（`crates/fl_tree` 的格式、引擎对外 API）、容差、矩阵维度、仲裁顺序的变更由任一 Maintainer 决定。

## 维护流程

- **不注册公开仓库 self-hosted Actions runner**。`.github/workflows/ci.yml` 的全部 job 均跑在 GitHub 托管 runner 上，避免 fork PR 的工作流修改威胁维护者机器，也避免本机离线拖停全仓 CI。需要本机算力分摊时，通过维护者本机主动运行的 `tools/local_gate.mjs` / `tools/auto_gate.mjs` 经工作单元状态 `fl-unit/*` 与托管 CI 协作（详见 [docs/conformance.md](docs/conformance.md)）。
- **本机自动认领严禁触碰 fork PR**。`tools/auto_gate.mjs` 仅认领本仓库内非草稿且作者在 base 分支 `tools/gate_policy.mjs` 白名单（或由写权限成员打上 `merge-approved` 标签）的 PR；任何 fork PR 在解析、跳过、计划、启动四层均被拒绝（`tools/auto_gate.test.mjs` 守卫）。外部 fork PR 经 Maintainer 审查工作流与代码 diff 并打上 `merge-approved` 标签后，才可由 Maintainer 手动运行 `node tools/local_gate.mjs --pr=<编号>` 或直接等托管 CI 完成。
- **审批 fork PR 的 CI 前先看工作流 diff**。仓库设置要求所有外部贡献者的 fork PR 经 Maintainer 审批才运行 Actions。审批前必须先看这个 PR 是否改了 `.github/`（工作流、composite action、`dependabot.yml`、CODEOWNERS）：改了就逐行审完再批，看不懂或不必要的改动先请作者拆出去。
- dependabot 升级 action 的 PR 合并前同样看 diff：确认新版本的提交 SHA 与发布说明对得上；dependabot 的 PR 一律走托管只读模式，不进入本机门。

## 参考答案的仲裁顺序

参考引擎之间本身就不一致（尤其竖排、ruby、标点挤压）。判定以什么为准：

1. CSS 规范与 WPT 明确规定的，按规范；
2. 规范未定的，以 Chromium 为准；
3. Chromium 与 WebKit 不一致的点记进 `conformance/divergences.toml`（每条：用例、两边表现、规范依据、裁定、裁定人、日期），由 script owner 初审、Maintainer 裁定。裁定一次之后自动沿用，不再逐次讨论。

## 切换门槛

Fushi 里某类内容（查词弹窗 → 歌词 / Anki 模板 → 阅读器）从 WebView 切到 fushi-layout 的条件：它的语料在全部矩阵组合、全部 T0 格子上 L1 / L2 / L3 均 100% 通过。未达到之前不切换，也不做「部分语言走新引擎」的混合模式。切换后 Fushi 删除对应的 WebView 实现，不保留回退。
