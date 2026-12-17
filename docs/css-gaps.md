# CSS 用量与缺口初测

2026-12-16，Windows x64，Fushi 代码基准 `9cf9cf280b`。使用本机数据库的只读副本。卡面以一张卡的一面计一次，快照和原创语料各自按字节去重。不同组的样本规模和来源不同，按组报告，不能相加当作全库比例。

## 样本边界

| 内容 | 已测 | 工具失败 | 引用外链样式表 | 属性类别 | 属性与取值类别组合 | 选择器类别 | at 规则类别 |
|---|---:|---:|---:|---:|---:|---:|---:|
| 复习卡面，3 种在用模板、5,356 张可见卡 | 10,712 | 0 | 3,141 | 112 | 245 | 18 | 2 |
| 本机词典弹窗快照，另去重 2 份 | 14 | 0 | 14 | 140 | 316 | 19 | 3 |
| 仓库原创 MDX 词典页 | 59 | 0 | 59 | 91 | 152 | 12 | 5 |

只分析当前文档内的样式、style 属性和内嵌 data 样式表。外链不从磁盘或网络读取，@import 单独登记，未完整展开导入树。原始页面脚本不执行。固定视口 360 × 640 只做一次静态级联，不测脚本交互后的样式或容器多轮收敛。快照可能含宿主公共样式。真实 EPUB、漫画、歌词、小工具和原生 MDX/MDD 仍缺分组样本，不能据此作生产切换判断。

## 诊断排序

表内数字为 G3 报告涉及的文档数，按卡面、弹窗、原创 MDX 依次降序。相同文档可能同时使用前缀和标准拼法。属性名未被通用探针识别、属性值未获接受、规则无法解析要分别定位。`other` 合并未登记名称，不对应单一功能。

| 诊断 | 复习卡面 | 弹窗 | 原创 MDX |
|---|---:|---:|---:|
| 属性 `user-select` | 6,983 | 12 | 0 |
| 属性 `-webkit-tap-highlight-color` | 6,974 | 14 | 0 |
| 属性 `-webkit-text-size-adjust` | 6,974 | 0 | 0 |
| 属性 `text-size-adjust` | 6,974 | 0 | 0 |
| 属性 `content` | 6,970 | 12 | 3 |
| 属性 `-webkit-user-select` | 5,498 | 14 | 0 |
| 属性 `cursor` | 4,987 | 12 | 2 |
| 属性 `transition` | 3,855 | 12 | 3 |
| 属性 `outline` | 2,752 | 12 | 1 |
| 取值 `border-image` | 2,604 | 0 | 0 |
| 属性 `other` | 1,921 | 14 | 1 |
| 取值 `width` | 1,500 | 5 | 0 |
| 属性 `-webkit-font-smoothing` | 736 | 0 | 0 |
| 取值 `table-layout` | 194 | 2 | 0 |
| 属性 `-webkit-overflow-scrolling` | 99 | 5 | 0 |
| 属性 `animation-delay` | 0 | 14 | 0 |
| 属性 `animation-duration` | 0 | 14 | 0 |
| 属性 `animation-iteration-count` | 0 | 14 | 0 |
| 属性 `touch-action` | 0 | 14 | 0 |
| 属性 `transition-delay` | 0 | 14 | 0 |
| 属性 `transition-duration` | 0 | 14 | 0 |
| 属性 `pointer-events` | 0 | 12 | 0 |
| 属性 `zoom` | 0 | 12 | 0 |
| 取值 `min-width` | 0 | 3 | 0 |
| 取值 `max-width` | 0 | 2 | 0 |
| 属性 `animation` | 0 | 0 | 1 |
| 属性 `font` | 0 | 0 | 1 |
| 属性 `mask` | 0 | 0 | 1 |
| 属性 `outline-style` | 0 | 0 | 1 |

`content` 在生成内容阶段处理，动画和过渡还有专门的级联与脚本通路。通用探针会把这些声明列为未知，不能直接把命中数解释成渲染失败数。字号调整和触摸高亮需要设备侧复核。边框图片与宽度需继续区分非法值、探针误判和实际渲染缺失。

## 统计方式与复跑

```sh
cargo build --locked --release -p fl_engine --example css_usage
cargo test --locked -p fl_engine --example css_usage
node --test tools/css_usage.test.mjs
node tools/css_usage.mjs --mdx
```

本机 HTML 使用环境变量 `FL_CORPUS_ROOT` 指定语料目录绝对路径，再运行 `node tools/css_usage.mjs popup`。目录类别还支持 reader、srs、lyrics、manga、tools。真实复习卡面使用[只读适配器](../conformance/hosts/srs/README.md)，将根目录改为含 srs4.db 的支持目录，执行 `node tools/css_usage.mjs --srs 0`。非零参数限制每个集合每种模板抽取的卡数。

- usage 统计原始声明和选择器组成，字体简写在展开前只计一次。取值只输出固定关键字、单位、函数和类型。属性名受 [清单](../crates/fl_engine/examples/css_properties.txt) 限制，类名、ID、选择器原文、私有属性名、资源地址和正文均不输出。
- gaps 使用引擎对实际匹配声明的诊断，每份文档内按不同属性和值组合去重。at 规则按解析次数计。选择器失败按解析失败的规则列表计。每行的 documents 是涉及文档数，occurrences 为组内累计出现次数，先按文档数再按次数排序。
- 空集、解码或探针失败、输入过大返回 2。成功生成诊断返回 0，即使仍有缺口。命令不执行上线判定。

## 首批修复后复测

上表保留修复前的排序。本次优先验证有明确用户交互结果的两组声明。输入文件和采样顺序相同，三组的 usage 汇总在改动前后逐项相等。

| 诊断涉及的文档数 | 复习卡面 | 本机弹窗 | 原创 MDX |
|---|---:|---:|---:|
| user-select | 6,983 → 0 | 12 → 0 | 0 → 0 |
| -webkit-user-select | 5,498 → 0 | 14 → 0 | 0 → 0 |
| pointer-events | 0 → 0 | 12 → 0 | 0 → 0 |

静态声明与匹配诊断有明显区别。9,976 个卡面里共有 37,856 条 user-select:none，实际匹配后 6,983 面报告缺口。6,974 个卡面含 pointer-events，当前视口下只有规则出现记录，没有对应的未识别诊断。14 份弹窗快照共有 84 条 pointer-events:none 和 14 条 auto。缺口数下降不代表这些页面已全部通过交互验收。

在 [遮罩用例](../crates/fl_host/tests/pointer_layers.html) 中，修复前 Chrome 在 (3,3) 命中下层链接，引擎命中隐藏层。修复后 240 个位置的元素路径全部一致，显式恢复命中的子元素可点击。另在 [选择用例](../crates/fl_host/tests/selection_policy.html) 中对比 Chrome 的可选文本和宿主高亮的字素范围，验证禁止选择、嵌套恢复、整组选择以及搜索保留。两份原创用例的 Q1 几何和 Q2 均为 2/2，布局转储字节未变。未声称 Q1 新增通过或实际设备回归完成。

```sh
cargo test --locked -p fl_host --test events
cargo test --locked -p fl_host --test browser_caret -- --ignored
```

第二条需设置 FL_CHROME 并准备锁定字体。两份用例可用 conformance/reference/extract.mjs 指定 --case-root crates/fl_host/tests 提取参考，再用 fl-engine 指定相同 case_id 与平台度量，最后运行 fl-conformance diff 的 --quality 模式。
