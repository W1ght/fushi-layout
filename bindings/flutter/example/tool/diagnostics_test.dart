import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;
import 'package:flutter/foundation.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fl_view_example/preview_transport.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/session.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  final reference = Platform.environment['FL_TEST_CLOCK_REFERENCE'];
  test('Chrome 脚本顺序、定时器上限和点击后三帧逐像素一致', () async {
    final root = Directory.current.parent.parent.parent.path;
    final corpus = '$root/conformance/corpus/dict/mdx';
    const jquery = 'vendor/jquery-3.7.1.min.js';
    final library = await File('$corpus/$jquery').readAsBytes();
    final session = FlSession(await PreviewTransport.start(
      executable: Platform.environment['FL_TEST_EXE'] ??
          '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}',
      interactive: true,
      read: (kind, key, limit) async =>
          kind == 'script' && key == jquery && library.length <= limit
              ? library
              : null,
    ));
    addTearDown(session.close);
    const view = FlSettings(size: ui.Size(360, 640), dpr: 2);
    for (final name in ['script-clock-order', 'script-clock-cap']) {
      final html = await File('$corpus/$name.html').readAsString();
      final page = await session
          .loadInteractive(html, view, scriptPreloads: const [jquery]);
      addTearDown(page.image.dispose);
      Future<void> check(FlRaster frame, String step) async {
        final file = File(
            '$reference/dict/mdx/$name/w360-h640-dpr2-f16-lhnormal-hor-light-s1$step.png');
        final codec = await ui.instantiateImageCodec(await file.readAsBytes());
        addTearDown(codec.dispose);
        final expected = (await codec.getNextFrame()).image;
        addTearDown(expected.dispose);
        expect(frame.image.width, expected.width);
        expect(frame.image.height, expected.height);
        final rgba = await frame.image.toByteData();
        final baseline = await expected.toByteData();
        expect(
            listEquals(
                rgba!.buffer.asUint8List(), baseline!.buffer.asUint8List()),
            isTrue,
            reason: '$name$step');
      }

      await check(page, '');
      if (name == 'script-clock-cap') {
        final clicked =
            await session.activate(page.version, const ui.Offset(10, 271));
        addTearDown(clicked.page.image.dispose);
        await check(clicked.page, '-step1');
      }
    }
  },
      skip: reference == null
          ? '设置 FL_TEST_CLOCK_REFERENCE 后复核 Chrome 像素'
          : false);
  test('候选脚本与初始脚本共享 4 MiB 上限且超额不替换旧帧', () async {
    final root = Directory.current.parent.parent.parent.path;
    final requests = <String>[];
    final host = await PreviewTransport.start(
        executable: Platform.environment['FL_TEST_EXE'] ??
            '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}',
        interactive: true,
        read: (kind, key, limit) async {
          requests.add(key);
          return switch (key) {
            'large.js' => Uint8List(4 * 1024 * 1024 - 1),
            'one.js' => Uint8List.fromList([32]),
            'two.js' => Uint8List(2),
            _ => null,
          };
        });
    addTearDown(host.close);
    Future<Map<String, dynamic>> load(String extra) => host.send({
          'protocol': 1,
          'request': {
            'op': 'load_interactive',
            'html':
                '<!doctype html><body style="background:green"><script src="one.js"></script>',
            'script_preloads': ['large.js', extra],
            'view': const FlSettings(size: ui.Size(100, 100)).toJson()
          }
        });
    final exact = await load('one.js');
    expect(exact['png'], isNotNull);
    expect(requests, ['one.js', 'large.js']);
    final overflow = await load('two.js');
    expect(overflow['error'], 'invalid_request');
    final current = await host.send({
      'protocol': 1,
      'request': {
        'op': 'frame',
        'version': {'document': exact['document'], 'revision': 0}
      }
    });
    expect(current['png'] == exact['png'], isTrue);
  });

  test('原创 MDX 容错首帧与严格交互或静态原文一致', () async {
    final root = Directory.current.parent.parent.parent.path;
    final corpus = Directory('$root/conformance/corpus/dict/mdx');
    final fonts =
        Platform.environment['FL_TEST_FONTS'] ?? '$root/conformance/fonts';
    final files = <(String, String), Uint8List>{};
    for (final name in ['NotoSerif.ttf', 'NotoSansSC.ttf', 'NotoSansJP.ttf']) {
      files[('font', 'files/$name')] =
          await File('$fonts/files/$name').readAsBytes();
    }
    final lines = await File('$fonts/fonts.css').readAsLines();
    files[('stylesheet', 'fonts.css')] = utf8.encode(lines
        .where((line) =>
            !line.startsWith('@font-face') ||
            files.keys.any((k) => line.contains(k.$2)))
        .join('\n'));
    const jquery = 'vendor/jquery-3.7.1.min.js';
    files[('script', jquery)] =
        await File('${corpus.path}/$jquery').readAsBytes();
    final host = await PreviewTransport.start(
        executable: Platform.environment['FL_TEST_EXE'] ??
            '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}',
        interactive: true,
        read: (kind, key, limit) async {
          final bytes = files[(kind, key)];
          return bytes != null && bytes.length <= limit ? bytes : null;
        });
    addTearDown(host.close);
    const known = {
      'iframe-frames-access.html',
      'iframe-post-message-removed.html',
      'iframe-post-message.html',
      'iframe-sandbox-tokens.html'
    };
    final pages = corpus
        .listSync(followLinks: false)
        .whereType<File>()
        .where((f) => f.path.endsWith('.html'))
        .toList()
      ..sort((a, b) => a.path.compareTo(b.path));
    expect(pages.length, greaterThanOrEqualTo(59));
    var fallback = 0, readable = 0;
    for (final file in pages) {
      final name = file.uri.pathSegments.last;
      final html = (await file.readAsString())
          .replaceAll('../../../fonts/fonts.css', 'fonts.css');
      Future<Map<String, dynamic>> load(String op, [String? source]) =>
          host.send({
            'protocol': 1,
            'request': {
              'op': op,
              'html': source ?? html,
              if (op != 'load') 'script_preloads': const [jquery],
              if (op == 'load_resilient') 'scripts': true,
              'view': {
                'width': 410,
                'height': 580,
                'dpr': 1,
                'font_size': 16,
                'writing_mode': 'horizontal-tb',
                'theme': 'light'
              }
            }
          });
      final page = await load('load_resilient');
      expect(page['png'], isA<String>().having((v) => v.isNotEmpty, '非空', true),
          reason: name);
      final diag = FlDiagnostics.fromJson(page['diagnostics'], scripts: true);
      final strict = await load('load_interactive');
      expect(diag.staticFallback, strict['error'] != null, reason: name);
      if (diag.staticFallback) {
        expect(known, contains(name));
        expect(strict['error'], 'render_failed');
        fallback++;
      }
      final reference = diag.staticFallback ? await load('load') : strict;
      expect(page['png'] == reference['png'], isTrue, reason: name);
      expect(page['semantics'], reference['semantics'], reason: name);
      if ((page['semantics'] as List).isNotEmpty) readable++;
      // 对照手写静态终态，避免两个脚本入口以同一种错误顺序运行也通过。
      if (name == 'script-clock-order.html') {
        const colors = ['c9d6e4', '1d4e89', '5a6470', 'c0392b', '000000'];
        final marks = [
          for (var i = 0; i < colors.length; i++)
            '<span style="width:${(i + 1) * 6}px;background:#${colors[i]}"></span>'
        ].join();
        final expected = await load(
            'load',
            html.replaceFirst(
                '<div id="order"></div>', '<div id="order">$marks</div>'));
        expect(page['png'] == expected['png'], isTrue, reason: name);
      }
      if (name == 'script-clock-cap.html') {
        final clicked = await host.send({
          'protocol': 1,
          'request': {
            'op': 'activate',
            'version': {
              'document': strict['document'],
              'revision': strict['revision']
            },
            'x': 10,
            'y': 271
          }
        });
        // Chrome 实测 jQuery 初始化占一次定时器额度。空脚本时才是 257 和 513。
        for (final (frame, height) in [(page, 256), (clicked, 512)]) {
          final expected = await load(
              'load',
              html
                  .replaceFirst('id="x"', 'id="x" style="height:${height}px"')
                  .replaceFirst('id="ext"', 'id="ext" style="width:120px"'));
          expect(expected['png'], isNotNull);
          expect(frame['png'] == expected['png'], isTrue,
              reason: '$name $height');
        }
      }
    }
    print('MDX ${pages.length} 页，回退 $fallback 页，有语义节点 $readable 页');
  }, timeout: const Timeout(Duration(minutes: 3)));
}
