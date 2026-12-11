## 改了什么

<!-- 一句话。关联 issue：Closes # -->

## 根因 / 机制

<!-- 修对照失败时：是哪个机制让这一类失败出现，修了它以后同类还有哪些用例变绿。 -->

## 对照结果

| 格子 | 之前 | 之后 |
|---|---|---|
| `文字/特性` | pass/total | pass/total |

## 自查

- [ ] `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test` 通过
- [ ] 没有用特例分支、放宽容差、删用例、改参考答案让对照变绿
- [ ] 通过数上升的格子已 `ratchet bump`
- [ ] 改了公共契约（`crates/fl_tree` / 引擎 API）的，已有 issue 讨论并同步 `extract.mjs`
