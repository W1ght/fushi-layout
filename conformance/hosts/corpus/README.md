# 本机文档级汇总

复用 [Fushi 弹窗](../../../docs/conformance.md#fushi-宿主对照本机) 和 [阅读器](../reader/README.md) 的 Chromium 与引擎 fl-tree/2 文件。运行前固定输入范围、样本数、文字、方向、格式和组合。真实清单、转储及断点文件保留在仓库外或忽略的 `conformance/local-dict/`，不要提交。

```sh
cargo build -p fl_conformance
node --test conformance/hosts/corpus/report.test.mjs
node conformance/hosts/corpus/report.mjs <manifest.local.json> <fl-conformance 可执行文件>
```

默认只读取仓库的 `conformance/local-dict/` 直属的 `.local.json` 清单。若清单位于子目录或仓库外，先将环境变量 `FL_CORPUS_ROOT` 设为清单所在目录的绝对路径。清单内的 JSON 文件使用相对路径，不允许跨出清单目录。比对器限 Cargo 目标目录的 release 或 debug 下的 fl-conformance，省略时使用 release。自定义目标目录请设置 `CARGO_TARGET_DIR`。报告只含固定枚举与计数。

同一入口支持 `popup`、`reader`、`srs`、`lyrics`、`manga`、`tools`。一类一份清单，分组顺序由清单预先确定，输出只包含组序号、最低数量和计数。下面的 `v` 在实际使用时须替换为完整 variant。每个文档只出现一次，必测组合全过才计通过。缺样本、坏文件和工具错误返回 2，有失败或缺断点返回 1，静态检查全过返回 0。

```json
{"category":"reader","groups":[{"minimum":1,"variants":["v"],"documents":[
  {"id":"d01","samples":{"v":{"reference":"ref/a.json","actual":"out/a.json","breaks":"breaks/a.json"}}}
]}]}
```

可选的独立断点文件需包含同一 `case_id`、`variant`、`reference` 与 `actual`。两端分别提供 `lines` 和 `columns`，按阅读顺序列出每行与每栏首个可见字素的三元组 `[元素路径, 文本节点下标, UTF-16 偏移]`，单栏也需记录起点。检查器验证锚点存在、无重复且次序一致。检查器无法证明外部提供的断点列表没有漏项，验收前还需核实采集端。未提供独立证据时几何候选保持未验证。

`q0Text` 仅比较同构正文中有矩形的文本节点及其字素序列，不含实际绘制、脚本展开、运行时预算、可访问性或截图。无可见文本的参考页不可据此验收。Q0 运行时、Q3、交互与性能保持 null。该命令不作生产切换决定。

## 生成试验表

将上面命令的标准输出保存到本机 JSON，先运行 `node tools/scoreboard.mjs --preview <报告.json> ...`。一类一份，所有要保留的类别必须在同一次调用提供。确认 README 的平台、版本和样本说明与本批对应后，用 `--write` 更新标记之间的表格，`--check` 验证结果。输出只含固定类别、数字和固定状态文案，其他字段不会进入表格。脚本只生成试验表，不自动变更切换进度。
