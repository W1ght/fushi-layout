# fl_script

脚本引擎来自 [W1ght（Git 作者 shishamo）的 PR #33](https://github.com/hajisensai/fushi-layout/pull/33)，以主线 [bd9d649](https://github.com/hajisensai/fushi-layout/commit/bd9d649) 为准，沿用仓库 MPL-2.0。见[选型与实测记录](../../docs/script-engine.md)。本地增加了内存资源表和按语料声明回放交互的功能。rquickjs 和 QuickJS-ng 使用 MIT 许可，jQuery 的许可见 [vendor/LICENSE.txt](../../conformance/corpus/dict/mdx/vendor/LICENSE.txt)。

**仅用于受信任的离线对照语料。** 本次整合的 [PR #33](https://github.com/hajisensai/fushi-layout/pull/33) 版本缺少 [PR #78](https://github.com/hajisensai/fushi-layout/pull/78) 的脚本隔离与中断加固。已知问题包括宿主进程异常退出、内存耗尽与长时间无法中断。请勿用该版本执行用户导入的词典脚本。路径校验、内存脚本表和墙钟预算无法消除这些风险。

## 接入与复测

从仓库根目录运行。需 Rust 与目标平台 C 编译器。对照用的 jQuery 在仓库中锁定。

~~~sh
cargo test --locked -p fl_script
cargo test --locked -p fl_engine --bin fl-engine scripted
node conformance/fonts/fetch_fonts.mjs
cargo run --locked -p fl_engine -- conformance/corpus/dict/mdx/jquery-entry.html --scripts --step-count
cargo run --locked -p fl_engine -- conformance/corpus/dict/mdx/jquery-entry.html --scripts --step 2 --out conformance/out/jquery-step2.json
~~~

- 每个页面建一个 ScriptSession。run_document_scripts 处理脚本、DOMContentLoaded、load、任务队列和虚拟定时器，调用者要检查返回的 errors。未捕获异常、无效声明、未命中选择器、类型错误、非法步号均会使脚本对照失败。
- step_count 在加载后的 DOM 中读取[交互步骤](../../docs/interaction-steps.md)。run_steps(k) 从当前会话按顺序回放前 k 步。CLI 为每个状态创建独立会话，所以不会累积上次的点击。单块声明上限 256 KiB，合计最多 1024 步。仅支持 click、focus、toggle_details、set_value。宿主调度代码通过私有函数传参，不拼接脚本源码。
- --scripts 仅用于仓库 conformance/corpus/dict 下的 HTML。路径逐级排除符号链接与 Windows 重解析点，脚本执行前核对原文。script_sources 精确匹配已预载脚本，打开时完全禁用本地目录回退。CLI 只提供固定的 jQuery，允许锁定字体样式表与内嵌图片。内联 @font-face 可为清单里的字体指定别名与码位范围，每个 url() 都必须直接指向 ../../../fonts/files/ 下锁定的文件。该模式假设本地仓库受信且在运行中保持不变。
- 用户显式点击调用 click。只有这条路径可以产生 entry:// 或 sound:// 动作，脚本自行派发事件、语料步骤回放都没有此权限。动作只进入宿主待处理队列。

## 限制

会话采用线程内的 QuickJS-ng 运行时。原生中断轮询可能晚于宿主等待期限，尤其是较大的单次 BigInt 运算。超时会作废会话并请求取消。脚本可观察的样式、尺寸、焦点、表单和事件只实现了词典需要的子集。序列化 DOM 再解析可能丢失 HTML 语法无法表达的动态嵌套结构。脚本状态自测只检查 DOM 和行为，布局与像素仍由各自的严格对照决定。此接入未验证移动端绑定或真实词典宿主。
