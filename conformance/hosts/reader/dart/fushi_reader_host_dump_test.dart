// fushi-layout 阅读器宿主还原：直接调用 Fushi（codehibiki/fushi）自己的生成函数，
// 把阅读器对章节文档做的事落盘，供 conformance/hosts/reader/host.mjs 在 Chromium 里原样复现。
//
// 不手抄任何 CSS / JS：
// - EPUB 解包与章节表：`EpubParser.parseSyncFromPath`（阅读器打开书时用的同一个解析器）；
// - 章节 HTML：`ReaderResourceSanitizer.buildChapterHtmlBytes`（原生 sanitize 链），
//   headStart = FOUC cloak、headEnd = viewport meta + `<style id="fushi-reader-style">`，
//   与 `webview.part.dart` 的 `_buildSanitizedChapterHtmlBytes` 同参；
// - 正文 CSS：`ReaderContentStyles.css`，参数按 `reader_fushi_page.dart` `_currentReaderCss`；
// - 样式表：`ReaderResourceSanitizer.sanitizeCssBytes`；书自带字体：竖排基线标志修正；
// - 引擎：`readerFushiEngineSourceUncompacted` 经 `ReaderScriptCompactor.compact`（即注入物），
//   boot = `readerFushiEngineBoot(ReaderEngineConfig)`，config 按 `_buildReaderEngineConfig`。
//
// 本文件由 host.mjs 临时复制进 codehibiki/fushi/test/ 运行（需要 fushi 包的依赖与原生库），
// 运行完即删除。下面 import 的 `package:fushi/src/...` 是 Fushi 的内部 API，本仓库 CI 编译不到：
// codehibiki 改名或改签名后这里会在 prepare 时编译失败，按报错同步即可（manifest 记有 codehibiki 提交号）。任务描述从环境变量 FL_READER_JOB（JSON 文件路径）读入。
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:drift/native.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart' show Size;
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi/src/pages/implementations/reader_fushi_page.dart';
import 'package:fushi/src/reader/font_vertical_baseline_flag.dart';
import 'package:fushi/src/reader/reader_content_styles.dart';
import 'package:fushi/src/reader/reader_engine_config.dart';
import 'package:fushi/src/reader/reader_page_spread.dart';
import 'package:fushi/src/reader/reader_pagination_scripts.dart';
import 'package:fushi/src/reader/reader_resource_sanitizer.dart';
import 'package:fushi/src/reader/reader_script_compactor.dart';
import 'package:fushi/src/reader/reader_settings.dart';
import 'package:fushi_core/fushi_core.dart';
import 'package:fushi_engine/epub/epub_book.dart';
import 'package:fushi_engine/epub/epub_parser.dart';
import 'package:path/path.dart' as p;

/// 与 webview.part.dart `_buildSanitizedChapterHtmlBytes` 的 hideUntilReady 逐字相同。
const String _kCloak =
    '<style id="fushi-cloak">body{visibility:hidden!important}</style>';

/// 一组阅读器设置 + 视口（宿主还原的「矩阵组合」）。
class _Profile {
  _Profile.fromJson(Map<String, Object?> j)
    : id = j['id']! as String,
      platform = j['platform']! as String,
      width = (j['width']! as num).toDouble(),
      height = (j['height']! as num).toDouble(),
      theme = j['theme'] as String?,
      writingMode = j['writingMode'] as String?,
      followBookLayout = j['followBookLayout'] as bool?,
      viewMode = j['viewMode'] as String?,
      topInset = ((j['topInset'] as num?) ?? 0).toDouble(),
      bottomInset = ((j['bottomInset'] as num?) ?? 0).toDouble(),
      staticPage = (j['staticPage'] as bool?) ?? false;

  final String id;
  final String platform;
  final double width;
  final double height;
  final String? theme;
  final String? writingMode;
  final bool? followBookLayout;
  final String? viewMode;
  final double topInset;
  final double bottomInset;

  /// 主对照的静态页：不跑阅读器脚本，所以也不带靠脚本移除的 FOUC cloak。
  final bool staticPage;

  TargetPlatform get targetPlatform => switch (platform) {
    'windows' => TargetPlatform.windows,
    'android' => TargetPlatform.android,
    'macos' => TargetPlatform.macOS,
    'ios' => TargetPlatform.iOS,
    'linux' => TargetPlatform.linux,
    _ => throw ArgumentError('未知平台 $platform'),
  };
}

/// 确定性抽样：在 [count] 章里等距取 [samples] 个下标（不足则全取）。
List<int> _sampleIndices(int count, int samples) {
  if (count <= samples) return List<int>.generate(count, (int i) => i);
  final Set<int> out = <int>{};
  for (int i = 0; i < samples; i++) {
    out.add(((i + 0.5) * count / samples).floor());
  }
  return out.toList()..sort();
}

Future<ReaderSettings> _settingsFor(_Profile prof, EpubBook book) async {
  final FushiDatabase db = FushiDatabase.forTesting(NativeDatabase.memory());
  addTearDown(db.close);
  final ReaderSettings s = ReaderSettings(db);
  await s.refreshFromDb();
  if (prof.followBookLayout != null) {
    await s.setFollowBookLayout(prof.followBookLayout!);
  }
  if (prof.writingMode != null) await s.setWritingMode(prof.writingMode!);
  if (prof.theme != null) await s.setTheme(prof.theme!);
  if (prof.viewMode != null) await s.setViewMode(prof.viewMode!);
  s.enterBookLayout(book, book.originalLayout);
  return s;
}

String _engineConfigBoot(ReaderSettings s, _Profile prof) {
  final ({int dist, int fastDist, int fastVelocity}) swipe =
      ReaderSettings.swipePageTurnDistThresholds(s.swipePageTurnSensitivity);
  final ReaderEngineConfig config = ReaderEngineConfig(
    navigationGeneration: 1,
    continuousMode: s.isContinuousMode,
    vnMode: s.isVnMode,
    vnClickAdvance: false,
    scanNonJapaneseText: false,
    hoverAutoLookup: false,
    highlightOnTap: false,
    showChrome: false,
    debugLogging: false,
    swipeDistThreshold: swipe.dist,
    swipeFastDistThreshold: swipe.fastDist,
    swipeFastVelocity: swipe.fastVelocity,
    wheelGestureQuietMs: s.wheelPageTurnInterval.clamp(150, 800),
    continuousTurnPullPx: s.continuousChapterTurnResistance.pullPx,
    continuousTurnPinMidGesture:
        s.continuousChapterTurnResistance.pinMidGesture,
    // 定格对照不需要翻页动效：取「减弱动态效果」降级后的 none。
    pageTurnAnimation: 'none',
    pageTurnDurationMs: 0,
    pageTurnFollowDrag: s.pageTurnFollowDrag,
    furiganaMode: s.furiganaMode,
    caretColor: 'rgba(0, 0, 0, 0.98)',
    caretInsetTop: prof.topInset,
    caretInsetBottom: prof.bottomInset,
    initialProgress: 0,
    initialCharOffset: -1,
    initialCharOffsetEnd: -1,
    initialFragment: null,
    chromeTopInset: prof.topInset,
    chromeBottomInset: prof.bottomInset,
    dartPageWidth: prof.width,
    dartPageHeight: prof.height,
    marginTop: s.marginTop,
    marginBottom: s.marginBottom,
    marginLeft: s.marginLeft,
    marginRight: s.marginRight,
    blurImages: s.blurImages,
    revealedKeys: const <String>[],
    perfTraceEnabled: false,
    vnRevealSpeed: 0,
    vnScreenMode: s.visualNovelScreenMode,
    vnSentencesPerScreen: s.visualNovelSentencesPerScreen,
    vnPreserveDialogue: s.visualNovelPreserveDialogueBubbles,
    vnMergeCrossScreenSentenceAudioCues:
        s.visualNovelMergeCrossScreenSentenceAudioCues,
  );
  return readerFushiEngineBoot(config);
}

/// 按阅读器的资源拦截改写书内资源：样式表走原生 CSS 净化，字体做竖排基线标志修正。
Future<void> _rewriteResources(String extractDir) async {
  final List<FileSystemEntity> files = Directory(extractDir)
      .listSync(recursive: true);
  for (final FileSystemEntity e in files) {
    if (e is! File) continue;
    final String ext = p.extension(e.path).toLowerCase();
    if (ext == '.css') {
      e.writeAsBytesSync(
        ReaderResourceSanitizer.sanitizeCssBytes(e.readAsBytesSync()),
      );
    } else if (<String>{
      '.otf',
      '.ttf',
      '.woff',
      '.woff2',
      '.ttc',
    }.contains(ext)) {
      final VerticalBaselineFontResult fixed =
          await readerVerticalBaselineFontCache.resolve(
            key: VerticalBaselineFontCache.keyFor(e.path, e.statSync()),
            data: e.readAsBytesSync(),
          );
      e.writeAsBytesSync(fixed.data);
    }
  }
}

void main() {
  test('fushi-layout reader host dump', () async {
    final String? jobPath = Platform.environment['FL_READER_JOB'];
    if (jobPath == null) {
      fail('缺环境变量 FL_READER_JOB');
    }
    final Map<String, Object?> job =
        jsonDecode(File(jobPath).readAsStringSync()) as Map<String, Object?>;
    final int samples = (job['samples']! as num).toInt();
    final List<_Profile> profiles = (job['profiles']! as List<Object?>)
        .map((Object? e) => _Profile.fromJson(e! as Map<String, Object?>))
        .toList();
    final List<Map<String, Object?>> booksOut = <Map<String, Object?>>[];
    final Map<String, String> engineFiles = <String, String>{};
    final String outDir = job['out']! as String;
    Directory(outDir).createSync(recursive: true);

    for (final Object? rawBook in job['books']! as List<Object?>) {
      final Map<String, Object?> jb = rawBook! as Map<String, Object?>;
      final String bookId = jb['id']! as String;
      final String extractDir = jb['extractDir']! as String;
      final Directory ed = Directory(extractDir);
      if (ed.existsSync()) ed.deleteSync(recursive: true);
      final EpubBook book = EpubParser.parseSyncFromPath(
        jb['epub']! as String,
        extractDir,
      );
      await _rewriteResources(extractDir);
      final List<int> picks = _sampleIndices(book.chapters.length, samples);
      final List<Map<String, Object?>> chaptersOut = <Map<String, Object?>>[];
      for (final int index in picks) {
        final EpubChapter ch = book.chapters[index];
        final String chapterPath = p.normalize(
          p.join(extractDir, normalizeHref(ch.href)),
        );
        final Uint8List raw = File(chapterPath).readAsBytesSync();
        final Map<String, Object?> served = <String, Object?>{};
        for (final _Profile prof in profiles) {
          debugDefaultTargetPlatformOverride = prof.targetPlatform;
          try {
            final ReaderSettings s = await _settingsFor(prof, book);
            final ReaderSpreadLayout spread = resolveReaderSpreadLayout(
              preference: s.pageSpread,
              viewMode: s.viewMode,
              writingMode: s.writingMode,
              hasFoldSpine: false,
              window: Size(prof.width, prof.height),
            );
            final String css = ReaderContentStyles.css(
              settings: s,
              themeOverride: prof.theme ?? s.theme,
              contentLanguage: book.language,
              spreadLayout: spread,
            );
            final Uint8List html =
                ReaderResourceSanitizer.buildChapterHtmlBytes(
                  raw,
                  // 插图并入正文（merge-image）需要 spread map；本阶段不还原，记录在报告里。
                  mergedImagesHtml: '',
                  headStart: prof.staticPage ? '' : _kCloak,
                  headEnd:
                      '${ReaderPaginationScripts.readerViewportMetaTag}\n'
                      '<style id="fushi-reader-style">\n$css\n</style>',
                );
            final String servedPath = p.join(
              p.dirname(chapterPath),
              '${p.basenameWithoutExtension(chapterPath)}.fl-${prof.id}.html',
            );
            File(servedPath).writeAsBytesSync(html);
            final String engineKey =
                '${prof.platform}-${s.isContinuousMode ? 'continuous' : (s.isVnMode ? 'vn' : 'paged')}';
            if (!engineFiles.containsKey(engineKey)) {
              final String src = ReaderScriptCompactor.compact(
                readerFushiEngineSourceUncompacted(
                  vnMode: s.isVnMode,
                  continuousMode: s.isContinuousMode,
                ),
              );
              final String f = p.join(outDir, 'engine-$engineKey.js');
              File(f).writeAsStringSync(src);
              engineFiles[engineKey] = f;
            }
            served[prof.id] = <String, Object?>{
              'file': servedPath,
              'engine': engineFiles[engineKey],
              'boot': _engineConfigBoot(s, prof),
              'writingMode': s.writingMode,
              'viewMode': s.viewMode,
              'spreadColumns': spread.columns,
              'verticalSpread': spread.verticalSpread,
            };
          } finally {
            debugDefaultTargetPlatformOverride = null;
          }
        }
        chaptersOut.add(<String, Object?>{
          'index': index,
          'path': chapterPath,
          'served': served,
        });
      }
      booksOut.add(<String, Object?>{
        'id': bookId,
        'language': book.language,
        'chapterCount': book.chapters.length,
        'originalWritingMode': book.originalLayout.writingMode,
        'chapters': chaptersOut,
      });
    }
    File(p.join(outDir, 'manifest.json')).writeAsStringSync(
      const JsonEncoder.withIndent(
        '  ',
      ).convert(<String, Object?>{'books': booksOut, 'engines': engineFiles}),
    );
  }, timeout: const Timeout(Duration(minutes: 30)));
}
