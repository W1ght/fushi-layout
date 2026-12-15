# DOM 与 Web API 缺口初测

2026-12-16，Windows x86_64，Node 24，Fushi 本机代码基准 `9cf9cf280b`。本次测量用于 G3、S1 的缺口定位。样本未按 G4 分层锁定，不用于切换验收。

## 样本和结果

每列是涉及该特性的文档数。每组按原始 HTML 字节去重，组间可能重叠，不能加总。卡片正反面分开计算。错误列按报出至少一条脚本错误的文档计数。

| 样本 | 文档 | 有 script | MathJax | canvas | localStorage | 音频 | 完成测量 | 有错误 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 仓库原创 MDX 全集 | 59 | 37 | 0 | 0 | 1 | 4 | 59 | 0 |
| 本机词典对照 HTML 快照，去重 2 份 | 14 | 14 | 0 | 4 | 0 | 2 | 14 | 0 |
| 本机 SRS 当前 17 个模板定义 | 34 | 9 | 0 | 2 | 2 | 2 | 34 | 3 |
| Fushi 源码内置卡片模板 | 2 | 2 | 0 | 0 | 0 | 0 | 2 | 0 |

快照另有 2 份选择范围相关信号。快照可能包含宿主代码，无法由此反推原生 MDX 使用比例。尚缺经过授权抽样的原生 MDX 与 MDD 脚本包。SRS 取的是模板定义，未替换字段、条件区块或注入宿主。三份错误中两份为 ReferenceError，一份为 SyntaxError。需要用生成后的卡面再定位。

## 按影响文档数排查

1. 本机快照中 4 份触发了脚本线程退出。CSS 声明解析检查优先级时从 UTF-8 字符内部截断。修复后 14/14 份完成，修复前为 10/14。原创回归覆盖 [优先级](../crates/fl_script/src/dom.rs) 与 [getComputedStyle](../crates/fl_script/tests/web_api_tests.rs)。
2. 本机 SRS 3 份原始模板有脚本错误，未归因为缺失 API。应先复测已渲染模板。
3. 四组的顶层未捕获异常均未命中固定调用表。另用三份原创探针验证排序，getContext 影响两份、Audio 影响一份，localStorage 写入不计为失败。探针不进入上表。

静态信号来自 HTML5 元素、事件属性、脚本文本、脚本地址和类型。音频还包括 sound:// 链接。关键词可能命中注释或未执行的分支。运行时按 QuickJS 报错位置、源码调用和固定名称表归类，只计能定位到当前顶层的直接调用。脚本可改写接收者或抛出自定义异常，结果只作线索。异常被捕获、间接调用、定时器、监听器及后续交互均可能漏记。不能据此认定 canvas 或 MathJax 已实现，也不足以决定 S5 的技术路线。

## 复跑

```sh
cargo build --locked --release -p fl_script --example dom_usage
cargo build --locked --release -p fl_engine --bin fl-engine
cargo test --locked -p fl_script --example dom_usage
node --test tools/dom_usage.test.mjs
node tools/dom_usage.mjs --mdx --runtime
```

`--mdx` 只读取仓库原创词典页，启用运行时后由 fl-engine 的对照协调器管理子框架、虚拟时钟和锁定脚本。该模式不能指定外部目录。

本机输入由操作者设置绝对路径环境变量 `FL_CORPUS_ROOT`。目录模式递归读取 .html 和 .htm，遇链接停止。SRS 模式指向含 srs4.db 的支持目录，以只读方式查询 gen4 当前模板定义，不读取卡片字段或复习记录。只支持已验证的 UUID 模板键与存储格式，未知格式中止。模板正文经标准输入传递，工具只输出计数和固定 API 名。不得提交原始输入、异常栈、转储或本机路径。

```sh
node tools/dom_usage.mjs
node tools/dom_usage.mjs --srs
```

默认只做静态扫描，runtime 为 null。追加 `--runtime` 后，每份本机输入在单独的受限进程里运行，脚本源映射为空，不能读取外部脚本。保留默认墙钟、指令和内存预算。每份输入上限 4 MiB。没有宿主事件、完整页面协调或真实媒体库。退出码 2 表示空集、工具错误或未测完，1 表示运行时发现错误、候选缺口或未供给的外链，0 只表示所选检查没有报告问题。
