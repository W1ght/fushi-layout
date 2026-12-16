# 路线图第一批验证记录

2026-12-16，Windows x64，Rust 1.97.1，Chrome for Testing 158.0.8127.88，DirectWrite 度量、tiny-skia 绘制，三组核心矩阵。使用引擎修改前的 `b97f50e` 与修改后的 `419c5d3`，两端都使用 `1326f8b` 的同一批锁定字体语料。复用相同参考文件、断字词典和脚本步骤，按层级、类别、用例和组合逐一配对。旧版保留原来的引擎实现，测试输入包含八处锁定字体补充。不要与 README 中 Linux 的旧版数字相减。

| 层级 | 旧引擎 | 新引擎 | 新增通过 | 新增失败 |
|---|---:|---:|---:|---:|
| L1 | 1,614 / 1,728 | 1,635 / 1,728 | 21 | 0 |
| L2 CPU | 94 / 1,728 | 94 / 1,728 | 0 | 0 |
| L3 | 96 / 99 | 96 / 99 | 0 | 0 |

3,555 项已执行完毕，1,730 项不一致，完整对照退出码 1。主语料 753 次中 681 次严格通过、693 次满足 Q1 几何候选条件。其余 L1 项含 84 次交互和 891 次引擎回归。没有完整的独立断行断栏证据，不能把 693 当作 Q1 通过数。CPU 绘制不计入最终 Flutter 验收。

## 提升和缺口

- 日文、简中、繁中的 `text-autospace` 各 3/6 → 6/6，`text-align-justify` 各 4/6 → 6/6。日文 `orthogonal-max-inline-size` 0/3 → 3/3、`vertical-ruby` 9/12 → 12/12、`vertical` 18/27 → 21/27。同一用例可覆盖多个格子，不累加格子通过数。
- 和仓库原有 ratchet 相比仍有 8 个格子未达标。MDX 的 block-inline、box-decoration、custom-properties、media-queries、scripts 共同受 `media-queries-match-media.html` 影响。Windows 参考能悬停，现行引擎对齐无输入设备的 Linux 参考。Emoji 的 font-fallback、variation-selectors 和 zwj-sequences 仍有几何差异。旧引擎相同输入下也有这些失败。未下调基线。
- L3 剩余为 `css-writing-modes/available-size-001` 两个组合和 `css-text-decor/text-emphasis-position-property-001` 一个组合。
- 在 Chrome 159 的另一次横竖排检查中，跨行内元素的侧转拉丁字母字距与未切分文本不同。CSS Text 3 [§7.3](https://www.w3.org/TR/css-text-3/#boundary-shaping) 规定仅装饰变化不能打断整形。该项保留失败，须按治理流程复核，不应用禁用整段字偶距来消除差异。
- 128 层嵌套样式回归已通过。Windows Chrome 159 的三份本机查词静态快照，原调试版均在样式级联栈溢出，改用显式栈后 3/3 通过 L1。未核验真实脚本交互、混排与最终画面。

## 复跑

准备同版本带 hyphen-data 的 chrome-headless-shell。下列命令输出到本机忽略目录，失败结果也要保留。比较旧版时在隔离检出中使用同一份测试输入和字体，并传入新参考目录，禁止跨版本或不同输入复用。

```powershell
node conformance/fonts/fetch_fonts.mjs
node crates/fl_engine/scripts/conformance.mjs --chrome $chrome --concurrency 2 --jobs 3 --output-dir conformance/out/roadmap-core3 --results conformance/out/roadmap-core3/results.json
cargo run -p fl_conformance -- ratchet check conformance/ratchet.json conformance/out/roadmap-core3/results.json
```

## 交付状态

未切换任何产品入口。已有[旧宿主基线](host-inventory/baseline.md)、[静态会话](host-api.md)、[离屏渲染](display.md)、[性能记录](performance.md)和[分组汇总](../conformance/hosts/corpus/README.md)。D1–D7、[#144](https://github.com/hajisensai/fushi-layout/issues/144)、[#145](https://github.com/hajisensai/fushi-layout/issues/145) 尚待评审。下一阶段按[工作包依赖](roadmap.md#6-工作包)推进。尚未取得移动端 ABI、真实设备最终画面、性能、独立审查或发布周期证据。

## 第二批验证（Windows Skia）

与第一批相同的 Chrome for Testing 158、DirectWrite、核心三组合。Windows Skia 和 tiny-skia 是不同的绘制路径，L2 各自记录。复用参考时同时传 `--chrome` 和 `--reference`，让比对工具载入同一份 hyphen-data。省略该路径会缺少参考端自带的断字词典。

| 阶段 | L1 | L2 Windows Skia | L3 |
|---|---:|---:|---:|
| 宿主查询和覆盖层接入后 | 1,635 / 1,728 | 1,242 / 1,728 | 96 / 99 |
| 空断字符与均衡换行修复后 | 1,647 / 1,728 | 1,245 / 1,728 | 96 / 99 |

第二批完整输出 3,555 项中仍有 567 项不一致，工具错误 0 项。逐例比较第一批和本批 L1，新增 12 项通过、无新增失败。拉丁文和西里尔文的断字格子分别从 15/18、6/9 到 18/18、9/9。日文和拉丁文的均衡换行各从 3/6 到 6/6。日文横排从 18/21 到 21/21，日文竖排从 21/27 到 24/27。拉丁文 line-break 的 Windows 实测从 24/33 到 27/33，旧引擎已高于 Linux 基线，须在同平台确认后再同步该混合格子。原来的八个跨环境差异仍在，未下调任何基线。

用 `cargo test -p fl_host --test browser_caret -- --ignored` 单独运行 [Chrome 插入点测试](host-api.md)，在 27 个字素上核对范围和 54 个插入点。Flutter 位图宿主及其示例的 6 项测试均通过，包含横竖排金图和语义。未连接 Android 或 iOS 真机。以上数据不代表产品切换。

## 第三批验证（实时桌面预览）

绘制端从命令行共用到库后，对比移动前后 11,556 个 Windows 确定性摘要及 3,555 条 Windows Skia 对照记录，未发生变化。Windows 原生绘制与字体轴测试同时覆盖库和命令行，另行执行两项依赖字体的 Skia 测试。完整对照仍有第二批所列差异。

[实时示例](../bindings/flutter/README.md)用运行时输入生成新文档，复用解析树重排，支持搜索、句子高亮与横竖向滚动。Windows release 包解压至中文且包含空格的目录后，检查可执行文件、运行库、字体和许可。Flutter 组件 5 项、静态示例 1 项、实际随包进程与动态界面联调 2 项通过。另见[开发桥性能](performance.md)。未直接操作原生桌面窗口，不计入设备 Q3。正式 FFI、宿主资源回调、脚本沙箱和产品入口仍待验收。

## 第四批验证（保留排版与滚动补片）

横排、右起竖排、左起竖排在两个不同偏移处和回到原点时，比对保留排版与重新布局的布局树、片段、文本范围、语义边界、命中网格、显示列表、帧和 PNG。固定定位、粘性定位、自动内容可见性和带变换的页面另测完整布局路径。阴影、图像和分层等未获平移资格的绘制内容不走补片。

使用 #170 的独立程序作为整帧端，解压后以随包程序为补片端。260 × 310 CSS px，DPR 2，三种方向各 14 帧，覆盖首次滚动、往返复用、跨屏、字号和主题变化，42 帧逐像素一致。滚轮连续输入由示例合并至最新目标。Flutter 组件、静态示例和随包联调合计 9 项通过。另对比 #170 的 Windows-x86_64 确定性转储，11,556 个文件逐一相同。

[性能记录](performance.md)把命中已有视口和首次进入新区域分开统计。首次布局仍生成全篇几何和绘制指令，滚动会复制快照，图像缓存上限不包括整篇布局占用。未验证混合内容的设备内存、手势时延及实际应用滚动帧率。

## 第五批验证（文档资源回调）

[资源会话](host-api.md)在 360 和 250 CSS px 宽度分别用目录和包回调读取同一原创文档。嵌套导入、字体、背景候选、边框图片、正文图片和 iframe 均有回调记录。只归一化由会话分配的 case_id，布局 JSON、帧与 PNG 一致。切换到缺图的包后像素发生变化，旧版媒体请求失效。音频和脚本只核对原始字节。另验包根越界、远程路径和提供方返回超限数据。

从 Windows 预览压缩包解压到含中文和空格的目录，用随包进程与 Dart 回调对比 RGBA，覆盖中文路径、带空格的图片名、字体二进制、缺文件和协议异常。组件 5 项、静态示例 1 项和进程联调 5 项通过。未使用真实词典、书籍或卡片，没有测量真机延时和解压峰值。

## 第六批验证（宿主交互与卡面）

[卡面记录](dom-gaps.md)单列原始定义、严格填充模板、真实卡片的脚本报告和抽样绘制。卡面复测使用包级后备字体。样本文字包含日文、中文、阿拉伯文和混排，检查字形编号、正文及 PNG。无系统字体枚举或移动设备覆盖。

[原创 MDX 词条](../conformance/corpus/dict/mdx/styled-entry.html)的 CN 浮动控件原先点击会落到外层容器。按块背景绘制阶段登记命中区域，保留上层定位元素的优先级。用 Chrome 对照浮动、普通块和定位元素重叠处的 240 个视口点，目标元素路径逐一相同。复跑方式如下。

```powershell
$env:FL_CHROME = '<chrome-headless-shell 绝对路径>'
cargo test --locked -p fl_host --test browser_caret -- --ignored
```

Windows 预览包解压至含中文和空格的目录，复核随包宿主与原始 HTML，运行组件 5 项、静态示例 1 项、随包联调 7 项。译文初始可见，点 CN 收起，再点展开。lamp 和 UK audio 分别产生词条与发音回调。另测脚本超限后的旧帧保留和新会话恢复。没有播放录音，未在手机或 Fushi 应用上复核，不能计作 Q3 或生产切换。

## 第七批验证（提交输入、滚动与卡面回调）

Chrome 命中对照新增 210 个表单与伪元素坐标，覆盖输入框、下拉框、多行控件与被裁剪的链接伪元素。连同浮动元素的 240 个点，450 个位置逐点一致。锁定字体的插入点与范围另行验证。

[交互回归](../crates/fl_host/tests/events.rs)覆盖提交值按字面传递、事件顺序、拒绝过期请求和只读输入、重排后视口尺寸、滚动到边界、右起竖排负偏移与卡片命令授权。预览包解压后通过组件 5 项、静态示例 1 项和随包联调 9 项。实际点击输入框后提交读音，脚本反馈更新，显示答案只产生一次白名单请求，背面滚动 36 CSS px 与脚本读数相同。

以上覆盖 Windows 开发桥与原创练习卡。仍需真机输入法、真实 Anki 模板交互、音频输出、复习业务状态和完整 WebView 对照。

## 第八批验证（实时时钟）

定时器在 100 ms 启动线性宽度过渡，核对 0、99、100、150、200、250、300、301 ms 共 8 帧。每张 PNG 与独立静态宽度参考完全相同。CSS 与脚本关键帧的起点、中点、终点也分别对照静态帧。另验取消、暂停、重复时间、过期版本、连续定时器预算和宿主权限。

解压 Windows 预览后通过 5 项组件测试、1 项静态示例和 10 项进程与界面联调。模拟显示节拍推进到 1800 ms，暂停 5 秒不换帧，恢复后至终点停止，重播首帧像素与起始帧相同。真实单调时钟下的往返开销另见[性能记录](performance.md)。

## 第九批验证（X3 容错首帧）

Windows 桌面包经 Flutter [词典首帧回归](../bindings/flutter/example/tool/diagnostics_test.dart)测试。固定 410 × 580 CSS px、DPR 1、字号 16、横排、浅色，资源表仅提供三份锁定字体、相应字体样式和 jQuery。比较 PNG 字节与语义节点。

- 仓库 59 页原创 MDX 均生成首帧。53 页与严格交互加载一致。严格交互加载失败的 6 页均与原始静态文档一致，包括 iframe-frames-access、iframe-post-message-removed、iframe-post-message、iframe-sandbox-tokens、script-clock-cap 和 script-clock-order。
- 49 页有语义节点。回退页中前 3 页各有 1 个节点，后 3 页没有。静态结果不能证明子框架交互、动态脚本或无障碍已达标。
- [端点测试](../crates/fl_host/tests/endpoint.rs)另验未知元素与无效样式仍保留正文、拒绝越权开启脚本、错误后丢弃脚本变更和事件、损坏的 SVG 和 PNG 不阻断首帧。Flutter 验证了错误计数、诊断弹窗与静态加载的未测标记。

此次比较只检验同一宿主的加载策略。真实 Fushi 的开发模式、真机与 WebView 对照待验收。

## 第十批验证（动态外链脚本）

以第九批相同资源表和视口复跑，宿主在每份文档的候选清单中登记随库 jQuery。59 页全部生成首帧，严格交互加载成功从 53 页升到 55 页。仍有 49 页产生语义节点。两页恢复的是色块和按钮行为。剩余 4 页静态回退涉及 iframe-frames-access、iframe-post-message-removed、iframe-post-message 和 iframe-sandbox-tokens，尚缺宿主的子框架加载、来源隔离和跨窗口消息联调。

另用 Chrome 重新提取 360 × 640 CSS px、DPR 2 的 [三帧参考图](../bindings/flutter/README.md)。script-clock-order 的五个色块依次宽 6、12、18、24、30 px。script-clock-cap 初始蓝条高 256 px，点击后为 512 px，外链执行后的灰条宽 120 px。每帧解码为 720 × 1280 RGBA，Flutter 随包宿主与 Chrome 的不同像素均为 0。

用例注释里 257 px 的推算没有计入 jQuery 初始化占用的一次计时器回调。在宿主端把同一地址的源码临时换成空操作，实测才是 257 和 513 px。未改语料、时钟预算或对照阈值。

## 第十一批验证（交互子文档与朗读）

Windows x64 桌面桥，Chrome 158.0.8127.88。沿用第十批三个锁定字体和 jQuery，登记四个包内子文档并将样例中的字体目录前缀映射到包根。按每页文件名传入 frameDocument。复跑入口见 [Flutter 宿主](../bindings/flutter/README.md)。

- 410 × 580、DPR 1，59 页原创 MDX 全部通过严格交互加载，容错入口无静态回退。两个入口的首帧 PNG 与语义节点相同。50 页有主文档语义节点。无资源失败、权限拒绝或脚本错误，这些计数只覆盖本次加载范围。
- 360 × 640、DPR 2，59 页中与命令行引擎逐像素一致的有 48 页，与 Chrome 一致的有 6 页。主文档中有高度、无子元素、有非空可见文本的 p 元素共 54 个，逐路径比较时语义文本与 Chrome 字素拼接结果全部相等。此项没有验证其他元素、子文档语义或全部断行几何。
- 当时的 11 个差异页涉及同步布局、计算样式、滚动、动画和媒体查询。只统计首帧。清单防止新增差异页，未把当前差异视为已修复，未改矩阵或门槛。

### 子框架对照

重新提取下列 7 页，使用 Chrome 前一帧按钮矩形内的坐标驱动宿主点击。12 个状态的主文档段落均与 Chrome 相同。逐帧另与 fl-engine --scripts 的 portable 绘制结果比较，12 张均相同。表内为宿主与 Chrome 每张 720 × 1280 图的不同像素数，按首帧、后续点击顺序排列。

| MDX 用例 | 不同像素 |
|---|---|
| iframe-content-script | 5,200 / 5,200 |
| iframe-content-self | 14,394 |
| iframe-event-handler-attributes | 7,749 / 10,558 / 11,772 / 14,045 |
| iframe-frames-access | 14,271 |
| iframe-sandbox-tokens | 14,346 |
| iframe-post-message | 7,642 / 11,764 |
| iframe-post-message-removed | 2,611 |

事件属性用例在折行处原本丢失一个零宽空格。修复后横排和竖排的普通正文、链接均保留词边界，未新增零面积语义节点。自引用用例将顶层包键计入祖先，两个兄弟各读一次，子代不再重复读取。带片段的地址遵守相同规则。

### 字体传输

按 128 MiB 桌面桥预算复测 iframe-sandbox-tokens，已传入顶层包键。新增单次绘制缓存前请求字体 15 次，共传输 128,573,183 字节资源并有一次读取失败。缓存后请求 3 次，传输 29,347,915 字节，无失败。另一项回归在相同会话连续两次加载含四个子文档的页面，每次各触发一次相同字体的读取。以上不代表已测量峰值内存、手机性能或真实 MDD。

## 第十二批验证（主文档脚本同步排版）

以 dddc6a5 的第十一批为基线。复跑 [MDX 对照](../bindings/flutter/README.md)，Windows x64 release 随包进程，Chrome 158.0.8127.88 的 360 × 640 CSS px、DPR 2、16 px、横排浅色。比较解码后的 720 × 1280 RGBA 全帧。

- 仅接入同步布局，保持原三份字体时，宿主与 portable 命令行的首帧一致数从 48/59 升到 58/59。剩余 dom-api-scroll-origin 有 2,288 个不同像素。该页面使用希伯来文。增加相同版本的 Noto Sans Hebrew 和 OFL 后达到 59/59。
- [回归测试](../bindings/flutter/example/tool/mdx_comparison.dart)移除差异页清单，要求首帧和点击后的命令行差异均为零。按上一步 Chrome 按钮位置点击 dom-api-client-rects、dom-api-geometry、dom-api-layout-batch、dom-api-scroll-events、dom-api-scroll-origin、dom-api-shorthand 各一次、dom-api-scroll 两次。8 帧均匹配对应的命令行步骤。
- 与 Chrome 直接比较，54 个符合第十一批筛选条件的纯文本段落全部匹配，逐像素一致的首帧仍是 6/59。未将本轮结果折算为 Q1、Q3 或应用切换验收。
- 另在 410 × 580、DPR 1 下复核 59 页严格加载与容错加载，首帧和语义相同，50 页含语义节点，没有静态回退、资源读取失败或拒绝。子文档脚本同步测量仍待接入。

### 缓存与资源

[事件测试](../crates/fl_host/tests/events.rs)覆盖嵌套百分比尺寸、外链 CSS、同一任务改写后再读、视口宽度 300 → 400、DPR 1 → 2 以及复用原先创建的媒体查询对象。默认脚本会话的两项 P14 GC 时机及内存阈值测试保持原期望。动态像素比入口按宿主配置安装。

相同 4 份字体和 128 MiB 传输上限，比较先接入同步布局的中间构建与共用缓存的最终构建。每个进程先预热一次，再交替顺序测三轮，取资源传输字节数中位数。10 个有同步排版的差异页，字体读取从每页 8 次降为 4 次。dom-api-layout-batch 总传输从 58,823,142 降至 29,461,110 字节。只读媒体查询的 media-queries-match-media 两版均为 4 次、29,451,874 字节。未测移动端延迟和峰值内存。

最终 Windows 确定性清单 11,556 项和 Windows Skia 三组矩阵 3,555 项逐项与 dddc6a5 一致。预检未取得 main 的 Windows 摘要，不能据此确认跨平台或相对 main 一致。

## 第十三批验证（视口变化事件）

Windows x64，Chrome 158。见 [Rust 端点测试](../crates/fl_host/tests/viewport.rs)、[Flutter 媒体查询](../bindings/flutter/example/tool/media_change_test.dart)与[复跑步骤](../bindings/flutter/README.md)。

- 在同一页面依次提交 8 个视图状态，比较 Chrome 经过两个动画帧后的事件日志和 Rust 端点返回的文本。首次加载、宽高变化、重复提交、监听器顺序、单次监听和移除均符合预期。只改变 DPR 且不跨阈值时没有额外通知。
- 单独将 DPR 从 1 改到 2 再恢复、宽高不变。宿主立即派发对应的分辨率查询变化。Chrome 设备模拟在单独改变 DPR 时可读到新值，但本机测试未立即收到相同通知。此项只验证宿主行为，未计作事件顺序一致。
- 从原创 media-queries-match-media 页面读取 57 条查询，在 7 个视图下逐步比较。以 Chrome 前后两次查询值是否改变为依据，宿主的 48 次变化逐项匹配。Windows Chrome 能看到鼠标，默认引擎沿用无指针对照环境。5 条查询各有 7 个不同结果，涉及 hover、hover: hover、any-hover: none、pointer: fine 和 pointer: none。其余 364 项一致。此项没有比较 Chrome 实际派发的事件数量。
- 在监听器中替换、撤销、创建监听器，并验证被移除的查询可回收。实时会话在重排后 25 ms 触发计时器，旧版本被拒绝。窗口事件不能产生导航动作。脚本异常时原帧逐字节保留。

设置 FL_TEST_MDX_REFERENCE 后，[59 页视口往返](../bindings/flutter/example/tool/diagnostics_test.dart)依次重复初始 360 × 640、DPR 2 设置，切换至 420 × 520、DPR 1.25，再恢复初始视图。重复设置未改变版本和像素，两个有效重排各增加一次修订，未产生用户动作。恢复后的语义节点与初始帧相同，57 页 PNG 与原图相同。另两页持续运行计时器。script-clock-cap 的蓝条高度在两次结算后为 768 px，script-clock-timers 的间隔计数为 60、延时色块高度为 50 px。两页分别与手写静态终态逐字节相同。

覆盖主文档与 Windows 开发桥。尚未验证移动端旋转、子框架视口通知和真实输入设备能力。

## 第十四批验证（指针精度与悬停能力）

在 492a3de 的第十三批基础上，保留相同语料和视口序列。Windows Chrome 158 使用桌面输入或通过 CDP 开启触控模拟。宿主分别预设可悬停的精细指针、不可悬停的粗略指针。测试按已选设备配置运行，不根据浏览器查询结果修改输入。

| 设置 | 查询值与 Chrome 一致 | 相邻状态推算的变化次数 | 宿主逐项核对 |
|---|---|---|---|
| Windows 桌面鼠标 | 399 / 399 | 48 | 通过 |
| 触控模拟 | 399 / 399 | 48 | 通过 |

每组 57 条查询 × 7 个视图。原 5 条查询的差异在设备设置相符时消失。[Flutter 对照](../bindings/flutter/example/tool/media_change_test.dart)移除原有的差异名单。[Rust 端点测试](../crates/fl_host/tests/viewport.rs)覆盖同尺寸热切换、主设备换序、混合设备、精度与悬停独立变化、非法输入、子框架 CSS 及响应式图片。Flutter 组件测试在折叠译文后添加、移除鼠标指针，文档号不变，修订号各增加一次，译文仍折叠。

### 与默认对照的区别

在 360 × 640、DPR 2 下重新提取 media-queries-match-media 页面。与 Chrome 比较，原始无指针配置的 57 行中 52 行相同，传入 fine_hover 后 57 行相同。720 × 1280 画面不同像素从 90,654 降至 89,391，文字结果相同仍不能代替像素验收。

省略设备信息的固定矩阵继续保持宿主与命令行首帧 59/59、点击 8/8 一致。显式传入鼠标配置后，59 页中只有上述媒体查询页与无指针命令行画面不同。两组与 Chrome 逐像素相同的首帧均为 6/59。

实测为 Windows 预览包、Flutter 模拟指针和 Chrome 触控模拟。未验证移动端触屏、手写笔、真实混合设备或生产应用的输入枚举。

## 第十五批验证（C0-6 EPUB 阅读位置）

Fushi 本地检出 `9cf9cf280b69aa76a0578b0239db6e789557f00f`，导出涉及的源码路径干净。通过 Fushi 本机调度器运行定向 Flutter 测试 1 项，使用该检出的原生库检查机制，未指定动态库覆盖。引擎基线 `62c65f4`，Windows x64、Chrome 158.0.8127.88。复跑见[阅读位置回归](../conformance/hosts/reader/README.md)。

两本原创书各两章。短章为普通中文与 ruby，长章各 48 段，含重复句、拉丁词内撇号、组合重音、数字、日文与振假名。原生计数依次为 12、6、1,296、912。每章最多取 64 个学习单位。桌面 1280 × 720、DPR 1，手机模拟 412 × 915、DPR 2.625。每个视口分别验证连续横排、连续竖排、随书深色和分页参考。

| 指标 | 结果 |
|---|---|
| Fushi 章节导出与 Chromium 渲染 | 32/32 |
| 连续阅读主对照严格 L1 | 24/24 |
| 分页脚本定格前后保真 | 8/8 |
| 引擎对分页定格页严格 L1 | 6/8 |
| 初始恢复回执与总数、边界核验 | 32/32 |
| 原生首码点、阅读器 DOM 定位和引擎字素一致 | 1,168/1,168 |
| 阅读器恢复至抽样位置后目标可见 | 128/128 |

分页两处差异都在长 ruby 章。桌面第 13、25、37 段和手机第 10、19、28、37、46 段位于新栏开头，首段高度少 3 CSS px，其余同栏段落整体上移 3 CSS px。桌面有 144 个盒和 936 个字素矩形差异，手机有 157 个盒和 1,014 个字素矩形差异。保留失败记录，没有改变容差或主对照分母。

位置抽样使用 Fushi 原生计算、Chromium 内的 Fushi 阅读器和 fl-engine 的布局转储。没有在 fl_host 实例中实际恢复旧数据库存档，也未覆盖真实用户书籍、设备 WebView、跨章、VN、朗读和制卡。不能据此宣布 C0-6 或阅读器切换验收完成。
