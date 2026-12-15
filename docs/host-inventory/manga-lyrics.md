# C0-4 漫画、歌词与小工具的宿主交互

核对基准为 Fushi 本地 `develop` 的 `9cf9cf280b69aa76a0578b0239db6e789557f00f`，检查时 `fushi/lib` 无本地修改。下文源码相对 `fushi/lib/src/`，测试相对 `fushi/test/`。本次为源码盘点，表中动作是 C0-6 待执行的双端验收，未取得设备结果。H 编号为[路线图](../roadmap.md)中的拟议能力。

同一输入在旧 WebView 和新路径分别回放。记录文档代号、视口、设备像素比、主题、字号、书写方向、命中位置、回调顺序与最终帧。跨边界按文档或窗口批量提交，帧和事件均携带文档代号，切页、退出后丢弃迟到结果。真实内容与原始截图仅留本机。

## C6 漫画

入口 `media/manga/reader/manga_fushi_page.dart:175,2742–2814`。跨页模式按窗口换文档并平移，条漫用单文档竖滚。页面还拦截图片请求、处理自定义资源和渲染进程退出。桥接清单来自同目录 `page/manga_webview_bridge.dart:137–374`，共 20 个注册点，包含单独注册的选区回调。下表省略事件名开头的 `on`，常量保留原名。

| 事件 | Dart 与 Flutter 职责 | fl_host 职责和回归判据 |
|---|---|---|
| `kMangaDocumentReadyHandler`、`MangaScroll`、`MangaTurn`、`PageCurlDrag` | 管理加载锁、翻页动画、窗口、页图与存档，翻页提交后再确认 | H1a、H9 批量更新可见页与气泡。延迟页图仍可导航，跨窗连翻不重复，条漫返回恢复可见页，旧窗就绪不解新锁 |
| `MangaZoomChanged`、`MangaBubbleZoom`、`MangaBubbleFocus`、`MangaImageTransformUnavailable`、`MangaOcrHitDebug` | 页图与气泡共用缩放、平移、裁剪及双页偏移，记录不可逆变换 | H2、H3 在原图局部坐标命中，H4 返回高亮。横竖气泡在缩放、拖动、换页后仍命中原字，不可逆时不沿用旧坐标 |
| `TextSelected`、`MangaPointerSeek`、`MangaContextMenu`、`MangaPageLongPress` | 保留 ReaderSelectionData、controllerLookup、查词和菜单分发 | H2–H4 提供范围、文本、矩形。拖选松开只派发一次，手柄查词与指针选区一致，长按菜单不触发翻页 |
| `MangaNavigationKey`、`MangaPanKey`、`MangaCommandKey`、`MangaMouseButton` | 与 `page/manga_reader_input.dart:264–385` 对齐，统一键盘、鼠标、手柄焦点及重复策略 | H6 转换视口输入。按住平移键连续移动，单次导航只走一页，失焦后停止 |
| `TapEmpty`、`MangaReaderHide`、`MangaUserActivity` | 工具栏、隐藏和活动计时 | H2 区分空白与文字。点空白只切一次界面，自动滚动不冒充用户操作 |

还需验证 `manga_fushi_page.dart:2087–2107` 的截图路径。Flutter 接管图片后须截取合成结果，分别核对页图、OCR 层、当前缩放及裁剪，不能只导出气泡帧。可复用 `media/manga/manga_window_load_gate_test.dart`、`media/manga/manga_ocr_window_js_test.dart` 和 `pages/manga_selection_dispatch_test.dart` 的场景。

## C2 歌词与有声书

入口 `pages/implementations/reader_fushi/lyrics.part.dart:293–413,1517–1654,1857–2004`，页面生成与手势见 `media/audiobook/lyrics_mode_html.dart:966–1274,1404–1448,1675–1845`。保留播放器为时间来源，布局会话只消费当前窗口及时间快照。

| 现有行为 | Dart 与 Flutter 职责 | fl_host 职责和回归判据 |
|---|---|---|
| LyricsReady、LyricsVisible | 就绪幂等，恢复前台时重发播放快照 | H1a、H7 加载文档及资源，H9 重排。切书时迟到事件无效，字体完成或横竖排切换后保持当前句 |
| LyricsEdge、LyricsBrowse、LyricsFollowResume、LyricsBrowseDiag | 手动滚动退出跟随，以窗口起始索引加可见相对索引锚定浏览位置。恢复时按全书播放句定位，诊断限频 | H2、H9 返回可见范围与锚点。正反向滑窗不跳句，首尾无下一窗也解除等待，播放越窗后可一键回到当前句 |
| LyricsCueTap、LyricsPointerSeek、LyricsKey | 处理点句跳播、拖动、快捷键、倍速、延迟、重播、插图同步、字幕导出 | H2–H4 将点映射到句和字素，按播放进度更新高亮。变速、偏移、遮罩和跳播后高亮与声音对齐，越界索引不得触发跳转 |
| ReaderTextSelected、ReaderSelectionMenu、ReaderShiftHover、ReaderMouseHoldRepeat、ReaderTapEmpty、LyricsTapEmpty | 处理查词、菜单、空白点击、悬停和重复输入 | H2–H4、H6 提供选区及输入。横竖排点选同一句获得相同正文，侧栏优先关闭，不误触跳播 |

可复用 `media/audiobook/lyrics_cue_window_slide_test.dart`、`media/audiobook/lyrics_background_resync_js_test.dart`、`reader/reader_lyrics_caret_wiring_test.dart`。用同一音轨时间点核对滚动与高亮，另测读屏朗读顺序和焦点恢复（H12）。

## C7 四个独立入口

| 源码与现状 | Dart 与 Flutter 职责 | fl_host 职责和回归判据 |
|---|---|---|
| `pages/implementations/dict_style_preview.dart:93–241,275–399` 样式预览 | 隔离已保存 CSS，注入草稿和主题，保留电子墨水模式。仅 `fushiStylePickPart` 用于选部件，原空回调清单不能变成真实业务操作 | H1a、H2、H4 更新样式并返回命中路径。悬停描边、点击选对部件，切主题不串旧样式，关闭后迟到回调无效 |
| `anki/anki_field_value_view.dart:25–42,95–146` 字段预览 | 按内容高度折叠至最多 220 逻辑像素，换值重测，禁止外跳及新窗口 | H1a、H7、H9 返回尺寸与资源状态。短字段不留大块空白，长字段可展开，换字段后高度重置，导入内容不能越权。涉及脚本时另验 S4 |
| `anki/anki_video_template_page.dart:179–191,357–364,413–447` 视频模板 | 校验音频占位符唯一性，按图片锚点或播放器容器放置示例并移除标记 | H1a、H7 渲染静态卡面，禁脚本、仅内联样式和 data 图片。分别测试有锚、无锚、无容器，样例仅出现一次，不播放真实媒体 |
| `media/audiobook/audiobook_clip_webview_render.dart:257–427` 剪辑与静态卡 | 控制输出尺寸、高亮索引序列、取消、失败上报和编码，静态卡只取首帧 | H4、H7、H9 需补独立离屏取帧能力，以帧就绪信号交付对应索引的 PNG。核对尺寸、振假名、背景、高亮顺序及静态首帧。模拟资源失败、超时、回调返回 false，验证可终止且释放会话 |

可复用 `pages/dict_style_preview_handler_coverage_test.dart`、`dictionary/dict_style_preview_eink_guard_test.dart`、`anki/anki_video_template_page_test.dart`、`media/audiobook/audiobook_clip_webview_runtime_test.dart`。旧链路的加载与单帧截图各有 8 秒超时，迁移测试需分别覆盖。离屏导出与屏上预览分开验收。
