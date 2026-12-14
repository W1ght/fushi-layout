# 参与贡献

English contributions are welcome; maintainers reply in the language you write in when they can.

## 1. 先认领，再动手

- 工作单位是 **「文字 × 特性」格子**（如 `arabic/joining`、`japanese/vertical-ruby`），见 [conformance/scripts.toml](conformance/scripts.toml) 和 [docs/scripts.md](docs/scripts.md)。
- 在对应 issue 下留言认领（没有就用「Script / feature support」模板开一个），维护者会 assign 给你。**一个格子同时只有一个认领人**；14 天没有进展的认领会被释放。
- 想长期负责一个文字：在 `scripts.toml` 该文字的 `owners` 里加上自己的 GitHub 账号，并在 `.github/CODEOWNERS` 加上 `conformance/corpus/**/<文字>/` 一行，随 PR 提交。owner 负责审该文字相关 PR、裁定该文字的参考引擎分歧初审。

## 2. 一个 PR 只做一类事

- 修对照失败时，修的是**产生这类失败的机制**，不是只让报上来的那个用例变绿。PR 描述里写清：根因在哪、同类还有哪些用例因此变绿。
- 禁止：为某个用例写特例分支、放宽容差、删用例、改参考答案来让对照变绿。容差与参考答案只能通过 [GOVERNANCE.md](GOVERNANCE.md) 的决策流程改。
- 公共契约（`crates/fl_tree` 的转储格式、引擎对外 API）的修改必须先开 issue 讨论。

## 3. 本地必须通过

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

改了引擎或语料时，再跑对照（见 [docs/conformance.md](docs/conformance.md)），并在 PR 里贴出受影响格子的前后通过数。

PR 在主仓库只跑必需检查；跨平台确定性矩阵与 `webkit-host` 由维护者推到 fork 上跑（`node tools/ci_offload.mjs push|status <PR 号>`）。合并条件是主仓库必需检查通过，且 fork 上同一 SHA 的 `determinism-compare` 与 `webkit-host` 通过，见 [docs/conformance.md](docs/conformance.md#跨平台确定性)。

## 4. 通过率只升不降

`conformance/ratchet.json` 记录每个格子的通过数，CI 里任何格子下降都判红。你的改动让通过数上升时，用

```sh
cargo run -p fl_conformance -- ratchet bump conformance/ratchet.json <本次结果.json>
```

把基线抬上去，和改动在同一个 PR 里提交。

## 5. 语料

- 词典用例放 `conformance/corpus/dict/<格式>/`，只写原创内容；真实词典（受版权保护）只在本机对照，回报通过数并在 `dictionaries.toml` 的 `[[targets]]` 登记词典名。
- 新用例放 `conformance/corpus/<类别>/<文字>/`，只用 `conformance/fonts/fonts.css` 里的锁定字体（用 `var(--fl-font-<文字>)`），不写 `serif` 等通用族——参考端遇到系统字体回退会直接判失败。
- 失败用例先缩到最小再提交（最小复现比整本书有用）。
- 语料必须可以按 MPL-2.0 或与之兼容的更宽松许可再分发；不提交受版权保护的书籍正文。

## 6. 提交

- 提交信息写真实改动；与 Fushi 主仓库一致使用 Conventional Commits 前缀（`feat:` / `fix:` / `test:` / `docs:` / `chore:`）。
- 贡献按 inbound = outbound 原则以 MPL-2.0 授权，不需要另签 CLA。

## 7. AI 代理

AI 代理（Claude / Codex 等）提交的 PR 同样遵守本文件；代理入口规则见 [CLAUDE.md](CLAUDE.md)。
