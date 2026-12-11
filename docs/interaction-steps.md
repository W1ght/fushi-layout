# 脚本用例交互步骤声明规范

> **状态：定稿（2026-12-11 由 W1ght 裁定）。** 本格式与 `meta.variant` 的 `-step<k>` 步号后缀属于公共契约（Issue #19，`contract` 标签）；之后的修改按 [GOVERNANCE.md](../GOVERNANCE.md) 合并规则走公共契约变更流程。参考端已按本文实现，引擎侧按本文对接。

本文件定义带脚本用例（如词典条目中的译文开关、折叠面板、标签切换）的交互步骤声明与逐步 L1/L2 导出格式。参考端由 `conformance/reference/extract.mjs` 逐步执行（解析与执行逻辑在 `steps.mjs`），引擎侧按同一顺序执行。

本规范不改变 `fl-tree/1` 的字段结构，只约定 `meta.variant` 的步号后缀（已写进 `crates/fl_tree` 的 `DumpMeta::variant` 文档），因此不升 `SCHEMA`。

## 声明格式

在用例 HTML 的 `<head>` 或 `<body>` 中放置 `type="application/fl-steps"` 的 `<script>`（浏览器不会把它当 JS 执行；`fl-tree/1` 本来就不导出 `<script>` 内的文本）：

```html
<script type="application/fl-steps">
[
  { "click": "#t1" },
  { "click": "#t1" }
]
</script>
```

- 内容是 JSON 数组，按数组顺序执行。
- 有多个 `fl-steps` 块时按文档顺序拼接成一个序列；空块忽略。
- 步骤从解析后的 DOM 里读取（与引擎侧一致），不是在源码上做文本扫描。

### 支持的步骤动作

每个数组元素必须是一个对象，包含且仅包含以下动作之一（`set_value` 另带 `value`），其他字段一律判非法：

| 动作 | 字段 | 语义 |
|---|---|---|
| 点击 | `{"click": "<selector>"}` | 对首个匹配元素调用 `click()`（派发 `click` 事件并执行默认行为） |
| 聚焦 | `{"focus": "<selector>"}` | 对首个匹配元素调用 `focus()` |
| 切换折叠 | `{"toggle_details": "<selector>"}` | 匹配元素必须是 `<details>`，否则判失败。只取反 `open`，由浏览器异步派发**一次**原生 `toggle` 事件，等该事件送达后才算本步完成（不手动派发事件） |
| 设值 | `{"set_value": "<selector>", "value": "<text>"}` | 匹配元素必须是 `<input>` / `<textarea>` / `<select>`，否则判失败。设置 `value` 后依次派发冒泡的 `input`、`change` 事件 |

- 选择器找不到任何元素时，该用例直接判失败（不静默跳过）。
- 为保持确定性，**禁止**睡眠（`sleep`）或依赖系统时钟的动作。

## 逐步导出与命名约定

每个状态导出前都做同样的稳定等待：`document.fonts.ready`，再等两帧（两次 `requestAnimationFrame`），然后**重新执行锁定字体守卫**（防止新显露的内容回退到系统字体）与外网请求检查。

1. **初始状态（`load` 后）**：等 `load` 事件与上述稳定等待后导出 `<out>/<case>/<variant>.json`（`meta.variant = "<variant>"`）与 `.png`。初始态与没有声明步骤的用例走完全相同的路径，文件名、内容一致。
2. **第 `k` 步（`k = 1, 2, …`）**：执行第 `k` 个步骤，稳定等待后导出 `<out>/<case>/<variant>-step<k>.json`（`meta.variant = "<variant>-step<k>"`）与 `.png`。

任何一步失败（步骤非法、元素不存在或类型不符、字体回退、外网请求），该用例判失败且不写出任何状态的参考答案。参考端与引擎侧按完全相同的步骤顺序逐步导出，再用 `fl-conformance diff` 逐一比对。
