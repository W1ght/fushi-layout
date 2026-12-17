# C0-1 查词弹窗与全局查词

Fushi `develop` 的 `9cf9cf280b69aa76a0578b0239db6e789557f00f`，2026-12-15 静态盘点。下文 Dart 位置相对 `fushi/lib/src/`，JS 相对 `fushi/assets/popup/`。H 编号指路线图拟实现的能力。下列回归尚未在设备执行。

## 桥接计数与边界

- 应用内 `pages/implementations/dictionary_popup_webview.dart:3193–4270` 直接注册 42 个名称，其中 41 个字面量和一个 `dictionary_popup_input_bridge.dart:230` 的常量。另在 3180 行挂载 `webview/webview_menu_dismiss_bridge.dart:28–62` 的通用菜单桥。
- 全局 `lookup/global_lookup_controller.dart:2416–2793` 处理 20 个独立消息名，另将 22 个异步请求交给 `lookup/overlay_bridge_handlers.dart:100–254`。这 42 个名称中有 27 个与应用内直接注册重合。两边加通用菜单去重共 58 个。计数不包含资源 URL、Dart 下行 JS 命令和 JS 内部握手。
- 表中「双」指应用内直接注册且全局也有分支，「内」指仅应用内注册，「全」指仅全局。「全」和「双」中带 * 的走异步请求处理器。保留业务语义，不向词典脚本开放制卡或宿主窗口权限。

| 路径 | 名称 | Dart / 原生宿主职责 | fl_host 能力 |
|---|---|---|---|
| 双* | `getDictAsset`、`dictStorage` | 按词典隔离资源、存储与权限，区分远端和本地资源 | H7 请求与结果，S3/S4 限权 |
| 内 | `reportJsError`、`hostInputToken`、`onFushiDismissMenu` | 脱敏报错、输入分发、菜单关闭 | H1a 错误事件，菜单由 Dart 管理 |
| 双 | `tapOutside`、`topPullReleased` | 按当前层关闭或处理顶部下拉 | H2 判断点位，H6 手势 |
| 内 | `popupZoomFont`、`scrolledToBottom`、`popupScrolledUnder`、`popupHostScroll` | 改字号、到底加载、顶栏状态、协调父滚动 | H6/H9 视口、滚动与重排 |
| 内 | `popupSelectionChanged`、`popupContentResized` | 选择菜单与弹窗尺寸 | H2–H4 范围和高亮，H9 内容尺寸 |
| 双 | `popupEntriesFetchFailed`、`popupRendered` | 区分载入失败、首帧可见，按查询代次确认 | H1a 会话错误与帧版本，H6 真正提交帧 |
| 双* | `mineEntry`、`mineFailureUnseen`、`queueOverwrite`、`updateEntry`、`duplicateCheck`、`overwriteTargetNoteId`、`openInAnki` | 组装制卡参数、失败通知、覆盖队列、查重、更新和外部打开 | H3 只提供所选正文，业务仍调现有服务 |
| 双* | `srsTermStatus`、`srsTermStatusBatch`、`srsOpenCard`、`favoriteEntry`、`favoriteCheck` | 批量状态、打开卡片、收藏同步 | 无，Dart 外壳 |
| 内 | `minedCardAction`、`copySentence`、`appendSentence`、`setSentenceContext`、`clearSentenceDraft` | 卡片操作、复制、追加、重置上下文 | H3 选区文本，草稿属宿主 |
| 双 | `openAdvancedMining` | 高级制卡与来源上下文 | H3/H4 取文及回显 |
| 双* | `crossAppAudioAvailable`、`crossAppAudioPreview`、`queryLocalAudio`、`resolveWordAudio`、`listWordAudioSources` | 跨应用音频、音源查询及解析 | H7 词典媒体供给 |
| 内 | `wordAudioPlayed`、`playWordAudioNative` | 播放和通知 | S3 发音意图 |
| 双 | `textSelected`、`onLinkClick`、`openLink` | 嵌套查询、词条内跳转、外链校验 | H2/H3 词与链接命中，H4 高亮，S3 转发 |
| 全* | `findMinedMatches`、`openMinedNote`、`retryQueuedMine` | 成卡匹配、打开笔记、队列重试 | 无，沿用异步业务处理 |
| 全 | `staticSettingsRequired`、`captureReady`、`galFrameDirty` | 重发设置、等待可捕获帧、刷新游戏卡片 | H1a 设置版本与帧代次，H6 上屏 |
| 全 | `windowMoved`、`overlaySize`、`contentHeight`、`nestedWordAnchor` | 实体窗口移动、层叠卡片并集、旧高度协议、子卡定位 | H2/H4 整词范围，H9 尺寸 |
| 全 | `dismiss`、`dismissPopupAt`、`closeChildPopups`、`sideSwipeReleased`、`sourceStripLookup` | 弹窗栈、侧滑、来源条查词 | H6 手势，H2/H3 来源范围 |

## 不经上述注册的路径

- `dictionary_popup_webview.dart:2474–2591` 和 `popup.js:11412,11740` 区分换词全量渲染与同词增量更新。Dart 维护条目标识、折叠、选中词典、汉字卡、制卡按钮和焦点。换词重置上下文和词典选择，增量追加保留已有状态。保留 1770–2119 行前后条目导航、首项发音与制卡、按索引制卡、键盘滚动、按词形与读音定位。
- `popup.js:4375–4517,5282–5309`、`definition.js`、`dict-media.js`、`selection.js` 涉及结构化正文、HTML 清理、脚本隔离、资源与选区。H7 覆盖 `image://` 和 `dictmedia://`，S3 区分词条跳转、页内锚点、发音与外链。首方控制逻辑由宿主实现，第三方脚本不得继承首方桥。
- `global_lookup_host.js:203,326,943,3987`、`popup_bridge_adapter.js` 的 `_fushiLockBridge` 握手、分帧回包和异步路由要映射到受信任的会话、卡片和请求身份。保留 `lookup/global_lookup_channel.dart` 的原生窗口能力、`global_lookup_layout.dart` 的锚点布局和 `global_lookup_stack.dart` 的层级。只替换 Flutter 内弹窗无法覆盖桌面独立窗口，须验证窗口预热、首帧显隐、跨屏缩放及捕获路径。

## C0-6 可重复验收

| 场景 | 在旧路径和引擎路径分别操作 | 对照结果 |
|---|---|---|
| 混排 | 同一查询命中两本结构化词典、一个带脚本 HTML 条目和重复词头，随后追加结果 | 比较去变形后的顺序、去重、读音、折叠、汉字卡和选中来源。C1 遇未验收能力整窗交还 WebView，增量才发现也要完整重播，不能拼两套界面或重复制卡 |
| 换词与失败 | 选中来源、追加例句、连续查 A/B，延迟 A 的媒体、查重与成功回包，再模拟 B 载入失败 | B 不继承 A 的选择、草稿、音频或成功状态，失败可见且可恢复 |
| 多层查词 | 对含 ruby 的跨行词拖选，打开子卡再点外部、侧滑、关闭父卡 | 比较基文、整词高亮、子卡首帧位置和栈深，旧 token 不能重定位新卡 |
| 消费内容 | 深浅色、缩放、横竖排、长定义、多栏、图片加载、折叠、键盘导航和滚动到底 | 检查截断、文字可见性、焦点顺序、菜单关闭、内容高度、追加次数与滚动锚点 |
| 脚本与资源 | 同名资源分属两本词典，展开并点击页内、词条、媒体和外部链接，重开词条 | 存储和媒体不串词典，跳转、播放与状态恢复正确，拒绝越权请求，失败有记录 |
| 制卡与音频 | 收藏、预览、指定音源、查重、制卡、覆盖、失败重试、打开笔记与 SRS 卡 | 用隔离测试库比较请求参数和副作用次数，批量状态与单条一致，重试只产生预期结果 |
| 桌面全局 | 冷启动和热启动、跨不同 DPR 屏幕移动、来源条查词、捕获、关闭后晚到回包 | 首帧无空白，根卡不跳，子卡不越界，旧请求不污染新窗口。窗口坐标与 CSS 像素只转换一次 |

记录平台、版本、查询代次、匿名条目标识、帧版本和通过数。真实词条、句子、截图和媒体仅在本机保留，不能用静态 HTML 对照替代交互验收。
