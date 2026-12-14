# fushi-layout Agent Rules

AI 代理（Claude / Codex 等）进入本仓库的硬规则。`AGENTS.md` 指向本文件。

- 始终用中文回复用户；代码注释、文档用中文，标识符用英文。
- 先读 [CONTRIBUTING.md](CONTRIBUTING.md)、[GOVERNANCE.md](GOVERNANCE.md)、[docs/conformance.md](docs/conformance.md)。
- 「完美」只认对照结果：`cargo test` + 受影响格子的对照通过数。不许用特例分支、放宽容差、删用例、改参考答案让对照变绿。
- 按类修：一个对照失败先问「是哪个机制让这一类失败出现」，修机制，并在 PR 里列出同类变绿的用例。
- `crates/fl_tree` 是公共契约：改它要同步 `conformance/reference/extract.mjs`、升 `SCHEMA`，先开 issue。
- 词典格式与能力只在 `conformance/dictionaries.toml` 登记一次（同样要有冒烟用例与格子）；词典语料只写原创内容。
- 语言支持只在 `conformance/scripts.toml` 登记一次；新文字 / 特性必须同时有冒烟用例与 `ratchet.json` 格子，否则覆盖守卫红。
- 函数要有明确类型签名；Rust 禁 `unsafe`（workspace lint `unsafe_code = "deny"`），确需时开 issue 讨论边界。
- 提交前 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`；只 stage 相关文件，不 `git add -A`。
- 合并由任一 Maintainer（@hajisensai 或 @W1ght）决定，可以合并自己的 PR，不需要第二个人审批；代理只在其中一人明确指示后才合并。
