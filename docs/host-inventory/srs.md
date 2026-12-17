# C0-3 · SRS 卡面宿主清单

2026-12-15 静态核对 Fushi 本地 `develop` 的 `9cf9cf280b69aa76a0578b0239db6e789557f00f`。以下行号指向该提交。本文为 [路线图](../roadmap.md) H1 输入，接口列描述所需能力，尚未接入或真机验收。

## 边界和复核方法

Fushi 仓库根目录下，入口为 `fushi/lib/src/pages/implementations/srs/srs_card_face.dart`（下称卡面文件）。仅盘点 `SrsWebCardFace`。已有纯文本与原生卡面保留原路由。用以下命令核实注册点和动态命名数，分别为 **16 和 6**。

```powershell
$p = 'fushi/lib/src/pages/implementations/srs/srs_card_face.dart'
rg -c 'controller\.addJavaScriptHandler\(' $p
rg -c 'handlerName: _capability\.handlerName\(' $p
rg -n 'handlerName:|const String .*Handler =' $p
```

下表使用逻辑名。★ 表示原实现用能力凭据生成注册名。卡面文件 978–1017 的网关规定，复习键来自可信键盘事件，来源与外链每次用户激活仅放行一次，点图、编辑和手势须有近期真实输入。新路径应由宿主验证输入来源，禁止把特权回调直接暴露给模板。未标 ★ 的行为也需检查卡面归属、参数及资源策略。此处没有独立注册通用 `pycmd`，S3 应单列兼容性实测。

## JS → Dart 注册表与迁移分工

| 行 | 逻辑名 | fl_host / fl_script 所需输出 | Dart 责任与回归断言 |
|---|---|---|---|
| 3207 | ★ `onSrsReviewKey` | 聚焦、可编辑状态及按键消费结果 | 按当前 bridgeKeys 分发 token，模板合成按键不得触发复习快捷键 |
| 3215 | `onSrsTypeAnswer` | 输入值和提交意图，支持组合输入 | 按 cardId 暂存。仅问题面已绑定 Enter 时交卷，答案面填入比对结果 |
| 3222 | `onSrsKeyDiag` | 未处理按键的诊断类别 | 现有上限为每实例 5 次，不记录答案正文 |
| 3236 | `onSrsContentHeight` | 排版后 CSS 内容高度 | 回传 onContentHeight，图片与字体加载后更新，不触发重复布局循环 |
| 3246 | `onSrsPageOffset` | 布局及视觉视口偏移 | 结合 Flutter 视图尺寸作诊断，换卡两种偏移都复位 |
| 3261 | `onSrsWheel` | 滚动事件消费状态与纵向增量 | 交父层 onWheel，同一次滚轮不能内外重复滚动 |
| 3271 | `onSrsZoomWheel` | 缩放意图与增量 | 分发 onZoomWheel，和普通滚动互斥 |
| 3281 | ★ `onSrsSourceLink` | 命中链接 href | CardSourceLink.tryParse 成功后跳来源，无效来源无动作 |
| 3292 | ★ `onSrsEditSelection` | 选中文本、出现序号 occ、可选 speech | 过滤空选区；只有整页为释义字段时才把文档序号作字段序号 |
| 3300 | ★ `onSrsImageTap` | 命中图片的实际资源标识 | 归一化回环地址后预览，不与链接点击重复触发 |
| 3314 | `onTextSelected` | 基文、句子、ruby、选区矩形、悬停来源及高亮接口 | 将完整矩形变换到全局；查词命中后按匹配长度高亮 |
| 3324 | ★ `onSrsGesture` | 命中目标、事件消费、局部坐标 | 按视图变换和指针轨迹校正，区分空白点按、双击、长按、滑动 |
| 3333 | `onSrsPlaySound` | 本地媒体名 | 复习页走统一播放队列，新播放打断旧播放；无宿主队列时单独播放 |
| 3355 | `onSrsFetchRemoteAudio` | 结构化音频请求和异步结果 | 宿主按网络策略代理并校验音频，返回媒体或明确错误。模板无通用联网能力 |
| 3374 | `onSrsVisibleSounds` | 当前卡面 token 和布局后可见的发音键列表 | 校验 cardId 与正反面，丢弃旧面结果，过滤空名，驱动自动播放与重播 |
| 3381 | ★ `onSrsCardLink` | 链接分类、查询词及锚点矩形 | 词典交叉引用就地查词，预览无作用域时忽略；外链仅交系统打开 http(s) |

外部常量在 `fushi/lib/src/srs/` 下的 `srs_review_gestures.dart:578`、`srs_card_media.dart:34`、`srs_card_remote_audio.dart:38`、`srs_card_autoplay.dart:542`。事件解析见卡面文件 755–790、1394–1436、2531–2542、2842–2967、3015–3065。

## Dart → 会话及资源契约

1. **装载与更新（H1a、H9、S2、S3）**。卡面文件 1182–1391、1651–1855、2300–2373。Dart 提交整面正文、CSS 引用、类名、语言、主题及卡面标识。保留 `#qa` 直接子节点关系，清除旧样式和钩子，重放模板脚本，再按顺序执行 `onUpdateHook`、`onShownHook`。宿主处理外观、翻译模糊和排版钩子。区分主题更新和换卡，避免仅换主题就重复执行模板。Fushi 自定义字体和配色只供 Fushi 卡，导入卡另有可选设计皮肤。
2. **输入与坐标（H2–H4、H6、H12）**。卡面文件 334–347、1394–1436、2728–2755、2801–3030。支持设置页面窗口、输入焦点、组合态、选择范围、命中链接及无障碍操作。输入框组合态或键码 229 不交卷。换卡或答案面回题面清空旧输入。查询、拖选和悬停需共享同一份变换。
3. **媒体及资源（H7、H10、S4）**。卡面文件 2574–2683、3045–3065。按当前会话解析媒体别名、Range、字体白名单及 KanjiVG，拒供 Service Worker 脚本。翻面时停止根内外音视频，废弃旧异步结果。远程音频须由受限宿主请求完成；若策略不允许，记录能力缺口，不得宣称通过。
4. **生命周期（H1a、H5、S4）**。卡面文件 1808–1855、2756–2768、3032–3044、3390 起。复用视图与文档状态分离，换卡递增代次，销毁解除窗口与回调。导航、加载错误、脚本中止须显式报告，恢复当前面且不重复答题或播放。禁止模板把整个卡面导航到其他站点。

## C0-6 / C5 回归清单

在相同设备、模板、媒体、主题和缩放下先录 WebView，再跑引擎。逐步比较最终帧、焦点、事件顺序和次数、选区坐标、音频列表及错误。用原创测试卡保存可复现输入，真实卡只保留脱敏结果。下列为 Fushi `fushi/test/srs/` 既有测试入口，尚未在新引擎路径运行。

| 场景 | 必查结果 | 测试入口 |
|---|---|---|
| 快速题面 → 答案 → 下一卡，延迟脚本和媒体回调，切换主题 | 只剩新卡样式、钩子和可见发音键；不串卡、不重复播放 | `srs_card_face_shell_test.dart`、`srs_card_anki_dom_contract_test.dart`、`srs_card_visible_sounds_entrance_test.dart` |
| 日文输入法候选确认、真实 Enter、预览、重答 | 组合确认不翻面，提交只一次，比对结果不跨卡 | `srs_card_face_type_answer_test.dart`、`srs_review_undo_reentry_test.dart` |
| 放大界面后悬停 ruby、长按重复释义、拖选、点图、滑动 | 锚点不盖住目标，编辑位置正确，单次手势不重复分发 | `srs_card_lookup_test.dart`、`srs_card_edit_selection_script_test.dart`、`srs_review_card_gestures_test.dart` |
| 来源、交叉引用、外链、模拟点击、错误导航 | 只处理一次授权动作，合成事件不得触发特权操作，错误可恢复 | `srs_review_source_jump_test.dart`、`srs_card_origin_test.dart`，另补 S4 负例 |
| 本地媒体别名、分段请求、远程失败、手动打断与翻面 | 媒体内容正确，错误可见，旧音频停止，无越权访问 | `srs_card_media_test.dart`、`srs_card_remote_audio_test.dart`、`srs_card_autoplay_gate_test.dart` |
| 长卡滚动、缩放、横竖屏、切短卡、销毁重建 | 内容高度和窗口正确，偏移复位，旧控制器失效 | `srs_card_visual_viewport_pin_test.dart`、`srs_card_page_offset_probe_test.dart`、`srs_web_card_face_platform_view_reuse_test.dart` |
