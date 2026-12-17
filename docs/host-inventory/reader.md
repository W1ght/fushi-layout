# C0-2 阅读器宿主清单

2026-12-15 只读核对 Fushi `9cf9cf280b69aa76a0578b0239db6e789557f00f`，相关路径无未提交修改。下文路径相对 Fushi 的 `fushi/`。R 指 `lib/src/reader/`，P 指 `lib/src/pages/implementations/reader_fushi/`，J 指 `assets/reader_engine/`。这是迁移需求和待执行的回归清单，未运行设备测试。

## 两个方向分别计数

- J 的 `manifest.json` 有 11 个公共模块、分页 2 个、连续 2 个、VN 1 个、入口 `install` 1 个，共 17 个 JS 文件。另有宿主注入的 `mouseHoldRepeat` 和 `spaceKeyBridge`。迁移时须覆盖 VN 空白点击推进模式。
- 在应用目录执行 `rg -c '\.evaluateJavascript\(' lib/src/pages/implementations/reader_fushi_page.dart lib/src/pages/implementations/reader_fushi lib/src/reader`。匹配行合计 92，页面 16、P 下 75（包括歌词 8）、R 下 router 1。这个口径含歌词、通用执行器和回执，不能当作 92 个独立接口。
- R 的 `reader_js_event.dart` 中 `ReaderJsEvent.specs` 共 42 条，正文独有 27、两端共用 5、歌词独有 10。正文接收 32 条，见 P 的 `webview.part.dart` 中 `_onBodyJsEvent`。歌词独有项交 C0-4。下表逐一列出正文使用的逻辑事件名，不把桥接注册别名重复计数。

## 事件归属与回归

每行的末列同时作为 C0-6 行为对照项。宿主负责 UI 和业务策略，fl_host 提供与文档身份、导航代次和帧版本绑定的批量查询、命令及事件。H 编号见[路线图](../roadmap.md)。

| 现有事件 | 证据 | fl_host 职责 | Dart 职责及回归预期 |
|---|---|---|---|
| `onTextSelected`、`onSelectionMenu`、`onShiftHover`、`onTapEmpty`、`onReaderMouseHoldRepeat`（共用） | J selection.js，P lookup、chrome，R reader_js_router.dart | H2–H4 返回文本、句子与选区矩形 | 查词、菜单、鼠标连发与空白点按。悬停成功、取消或报错均释放发起方的序号，正文和歌词互不解锁 |
| `onSelectionDragStarted`、`onSelectionCleared`、`onTextMapMismatch` | J long_press_drag.js、study_unit.js，R reader_selection_data.dart | H2/H3 返回拖拽范围、方向与文本映射校验，H4 清除叠加层 | 接管手柄与菜单，跨行反向拖选后释放，映射不匹配须报告且不可写错来源 |
| `onRestoreComplete`、`onRestoreFailed`、`onReanchorSettled` | P webview、navigation，R reader_chapter_install.dart | H1a/H9 绑定导航请求与结果，报告实际锚点及失败 | 只有当前恢复请求可结束等待，旧回执不能覆盖新进度；主文档加载失败也要结束等待 |
| `onSeamlessChapterActivated`、`onReaderScroll`、`onBoundarySwipe`、`onEinkScrollPage` | J mode_continuous.js、part_seamless_chapters.js，P seamless | H7/H9 提供相邻章资源、可见文本范围与增删章前后锚点补偿 | 章号、滚动进度、电子墨水刷新和边界翻章。连续向前再向后跨章，卸载邻章不得跳字、重计阅读或重复翻章 |
| `onInternalLink` | J link_interceptor.js，R reader_chapter_path_index.dart，P jump_history | H2 返回链接及目标片段位置 | 宿主校验地址、决定章内跳转或跨章加载，返回历史后恢复原锚点 |
| `onTap`、`onVnBlankTap`、`onSwipe`、`onWheelPaginate`、`onSpaceKey`、`onPageCurlDrag` | J mode_paginated.js、mode_vn.js、wheel_paged.js、part_page_turn.js，P page_curl | H2/H9 返回命中对象、相邻页帧与逻辑方向 | 按输入映射翻页、翻卷或取消，横竖排各测滚轮、空格、轻扫和取消拖拽，单次输入只提交一次导航 |
| `spreadReady`、`onSpreadTapEmpty`、`onSpreadKey` | R reader_page_spread.dart，P webview | H1a/H9 按代次返回对开页就绪及左右页锚点 | 双页切换、键盘与空白点击，迟到的旧对开页不得覆盖新导航 |
| `onImageDetected`、`onImageRevealed`、`onImageTap`、`onImageContextMenu`、`onImageLongPress` | P webview，R image_reveal_key.dart、image_actions_sheet.dart | H2/H7 提供图片命中、包内资源及尺寸 | 遮罩揭示、查看器和右键或长按菜单。图片不能同时触发正文翻页 |
| `onTextLeadsScreenCues`、`onPointerSeek` | P audiobook、webview，R reader_audio_cue_offset_index.dart，J sentence_audio_relocation.js | H3/H4 提供可见句范围、音频偏移转换和高亮 | 点击跳播、文字带动音频、跟读滚动分别验证，重排后仍对应同一句 |

## 宿主下行与存档兼容

1. **装载与隔离。** R 的 `reader_engine_bundle.dart`、`reader_engine_config.dart`、`reader_injection_batch.dart` 和 `reader_js_router.dart` 对应 H1/H1a 的装载、主题/字号、模式配置与批量更新。换文档更换 doc，文档内换章只变 gen。丢弃过期文档事件，对恢复和对开就绪再校验 gen。用户输入须来自受信宿主，书内脚本不能获得页面输入及激活权限。H7 保留 R 的 `reader_resource_sanitizer.dart` 资源边界。
2. **查词与步进。** J 的 `caret.js`、`part_ruby_gap.js`、`ruby_metrics.js` 和 R 的 `reader_ruby_snap.dart`、`reader_controller_word_step_scripts.dart` 对应 H2/H3。命中注音、基文及间隙分别检查吸附。返回块内 UTF-16 上下文、游标与两端是否截断，沿用宿主分词，跨块后重新吸附词首。用代理对、组合字符、竖排 ruby 和跨栏句检查正反向步进。
3. **坐标互转。** R 的 `reader_source_locator.dart`、`reader_source_relocation.dart` 与 J 的 `study_unit.js` 区分 DOM UTF-16、章内学习单位及音频匹配偏移。H3 必须同源于清洗后的 ChapterTextMap，排除 rt/rp/rtc，制卡回看优先使用句级 normalized 偏移，再用选区，不能直接存 matchable 偏移。用混合拉丁、数字、全角符号和重复句测试旧来源转换与重复恢复的幂等性。H4 搜索、朗读、选区和制卡叠加互不覆盖状态。
4. **冷启动与退出。** P 的 `navigation.part.dart` 和 R 的 `reader_bookmark_logic.dart`、`reader_exit_flush.dart` 是现有存档口径。精确 charOffset 非负时优先按章内学习单位定位，旧书签无精确值时按 normCharOffset / 10000 的章内分数跳转。当前页匹配只认同章精确值，使用左闭右开区间，缺终点按单点处理，禁止用近似值删除书签。用旧版创建书签、阅读记录和制卡来源，换字体、视口、单双页与横竖排后核对同一文本，退出重开及回退 WebView 再读一次。分页不要求页号相同。
5. **双端比较。** 保存用例 ID、平台、设置、交互顺序、预期事件及章内偏移，分开记录连续、分页和 VN；真实书籍正文与截图只存本机。现有基线见 `test/reader/` 下 `reader_js_router_test.dart`、`reader_js_bridge_guard_test.dart`、`reader_selection_drag_hit_behavior_test.dart`、`reader_ruby_snap_test.dart`、`reader_page_spread_test.dart`、`reader_bookmark_logic_test.dart`、`reader_source_relocation_test.dart` 与 `test/database/reader_positions_test.dart`。这些现有测试不能替代新宿主的跨版本和设备验证。
