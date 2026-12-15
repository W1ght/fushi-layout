import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'package:fl_view_example/preview_transport.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/session.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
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
      'iframe-sandbox-tokens.html',
      'script-clock-cap.html',
      'script-clock-order.html'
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
      Future<Map<String, dynamic>> load(String op) => host.send({
            'protocol': 1,
            'request': {
              'op': op,
              'html': html,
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
    }
    print('MDX ${pages.length} 页，回退 $fallback 页，有语义节点 $readable 页');
  }, timeout: const Timeout(Duration(minutes: 3)));
}
