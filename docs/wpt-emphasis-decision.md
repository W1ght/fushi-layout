# 着重号字号与 WPT 隔离复核

2026-12-12，维护者确认保留 Chromium 着重号的字号舍入行为。原始矩阵中的不一致按失败报告。主题和行高的隔离复核只作诊断，两个结果分开列出。

## 取舍

[测试页](../conformance/corpus/wpt/css-text-decor/text-emphasis-position-property-001.html)用 `text-emphasis` 放置圈点，[参考页](../conformance/corpus/wpt/css-text-decor/reference/text-emphasis-position-property-001-ref.html)用 `ruby` 与 `rt` 模拟。引擎按正文计算字号的一半取整得到着重号字号。`rt` 按正常的百分比级联，保留小数。该规则对所有输入生效。

在 Windows 的 Chrome for Testing 158.0.8127.88 上，两页分别与浏览器同页比对，30 组共 60 张图全部像素一致。两页互比时，浏览器和 Windows Skia 都通过 26/30。以下四个组合中，两端的差异像素数也一致。

| 原始矩阵组合 | 有效正文字号（CSS px） | 着重号字号 | 参考页 rt 字号 | 不一致物理像素 |
|---|---:|---:|---:|---:|
| `w1920-h1080-dpr1-f14-lh2.0-hor-sepia-s1.25` | 17.5 | 9 | 8.75 | 159 |
| `w768-h1024-dpr1.5-f12-lhnormal-vrl-dark-s1.25` | 15 | 8 | 7.5 | 257 |
| `w390-h844-dpr2-f12-lh2.0-hor-light-s1.25` | 15 | 8 | 7.5 | 400 |
| `w360-h640-dpr1-f20-lh1.5-hor-light-s1.25` | 25 | 13 | 12.5 | 270 |

若把两种字号强行统一，可能使同一引擎的两页相等，同时让其中一页偏离真实浏览器。此次决定保留逐页可复现的结果。未放宽容差、改动测试页面或加入通过豁免。该记录仅描述本机实测，不能替代 Linux CI 的已知失败登记。尚无 Chromium 与 WebKit 的成对证据，因此不写入两个参考引擎之间的分歧表。

## 报告口径

- 原始 L3 始终按 `matrix.toml` 的 7 维参数运行全部 WPT 页面对。记录每个组合的实际像素差。
- [隔离复核](../conformance/corpus/wpt/isolate_reftests.md)对同一集合另跑一遍，统一采用浅色主题和 `normal` 行高。其余五维保留，包括 UI 缩放，因而仍会出现非整数的半字号。报告列出原始与实际执行的组合编号，另列去重分母。不能用这一分数抬升原始成绩。
- 复查单页时使用[双端采集](../conformance/corpus/wpt/collect_evidence.md)，将 `--case` 指向 `wpt/css-text-decor/text-emphasis-position-property-001`。两端自比都失败时，还应分别对测试页和参考页的两端 PNG 运行 `fl-conformance pixel-diff --exact`。不能仅凭失败数量相同就断定原因相同。
