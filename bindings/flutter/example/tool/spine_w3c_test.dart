// 仅消费 w3c.py 校验过的本机导出。不把上游书籍或正文加入仓库。
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/reader.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/spine.dart';
import 'package:fushi_layout/preview_transport.dart';

Map<String, dynamic> readMap(String file) =>
    jsonDecode(File(file).readAsStringSync()) as Map<String, dynamic>;

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  final out = Platform.environment['FL_W3C_SPINE'];
  test('锁定的 W3C 书脊子集在原生分页器中按顺序呈现，非线性章节从书内链接进入', () async {
    final root = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}';
    final manifest = readMap('$out/manifest.json');
    final job = readMap('$out/job.json');
    final batch = manifest['run'] as String;
    expect(batch, matches(RegExp(r'^run-[a-zA-Z0-9]{6}$')));
    final fonts = <String, Uint8List>{};
    for (final font in readMap('$root/conformance/fonts/fonts.json')['files']) {
      final name = font['file'] as String;
      expect(name, matches(RegExp(r'^[a-zA-Z0-9_.-]+$')));
      fonts['__fl_fonts/$name'] =
          await File('$root/conformance/fonts/files/$name').readAsBytes();
    }
    Future<FlTransport> open(FlSpineItem item) => PreviewTransport.start(
        executable: exe,
        read: (kind, key, limit) async {
          final bytes = fonts[key];
          return kind == 'font' && bytes != null && bytes.length <= limit
              ? bytes
              : null;
        });
    final expected = {
      'lay-pp-layout-default': 1,
      'pkg-spine-duplicate-item-rendering': 4,
      'pkg-spine-nonlinear-activation': 2,
      'pkg-spine-order': 4,
      'pkg-spine-progression-default': 4,
      'pkg-spine-progression_ltr': 4,
      'pkg-spine-progression_rtl': 4,
    };
    int linear = 0, links = 0, pages = 0;
    for (final book in manifest['books']) {
      final b = book['id'] as String;
      expect(b, matches(RegExp(r'^b0[1-7]$')));
      final input = (job['books'] as List).singleWhere((e) => e['id'] == b);
      final name = File(input['epub'] as String)
          .uri
          .pathSegments
          .last
          .replaceFirst(RegExp(r'\.epub$'), '');
      final chapters = book['chapters'] as List;
      expect(chapters.length, expected.remove(name));
      final spine = FlSpine([
        for (final (n, ch) in chapters.indexed)
          FlSpineItem('$batch/$b/$n',
              'EPUB/${File(ch["path"] as String).uri.pathSegments.last}',
              linear: ch['linear'] as bool)
      ]);
      final reverse = book['pageProgressionDirection'] == 'rtl';
      expect(reverse, name == 'pkg-spine-progression_rtl');
      final reader = FlSpineReader(
          spine: spine,
          settings: const FlSettings(size: Size(1280, 720)),
          reverse: reverse,
          connect: open,
          load: (item, view) async {
            final n = spine.section(item.key);
            final chapter = chapters[n];
            expect(chapter['index'], n);
            expect(item.resource,
                matches(RegExp(r'^EPUB/(?:[a-d]-)?content_00[1-4]\.xhtml$')));
            final entry =
                '${item.resource.substring(0, item.resource.length - 6)}.fl-$n-desktop-horizontal.html';
            final html =
                await File('$out/$batch/books/$b/$entry').readAsString();
            return (
              html: fushiNativePageDocument(html),
              units: chapter['study']['total'] as int,
              entry: entry
            );
          });
      try {
        await reader.show();
        final visited = <int>[];
        while (true) {
          final screen = reader.current!;
          final page = screen.spread.first;
          expect(screen.spread.reverse, reverse);
          expect(page.unplaced, 0, reason: name);
          expect(page.ordered, true);
          expect(page.count, greaterThan(0), reason: name);
          expect(page.first!.anchor.chapter, spine.items[screen.section].key);
          if (page.index == 0) visited.add(screen.section);
          pages++;
          expect(pages, lessThan(128));
          if (!reader.canTurn(true)) break;
          await reader.turn(true);
        }
        final nonlinear = name == 'pkg-spine-nonlinear-activation';
        expect(visited,
            nonlinear ? [0] : [for (int n = 0; n < chapters.length; n++) n]);
        linear += visited.length;
        if (nonlinear) {
          final screen = reader.current!;
          final all = await screen.session.chapterPoints(screen.version,
              [for (int n = 0; n < chapters.first['study']['total']; n++) n]);
          String? href;
          for (final point in all) {
            final native = await screen.session
                .pageForAnchor(screen.version, point.anchor);
            try {
              final hit = await screen.session
                  .pickPage(native, native.selected!.rect.center);
              expect(hit.anchor?.unit, point.anchor.unit);
              if (hit.href != null) {
                href = hit.href;
                break;
              }
            } finally {
              native.image.dispose();
            }
          }
          expect(href, 'content_002.xhtml');
          await reader.follow(href!);
          expect(reader.current!.section, 1);
          expect(reader.current!.spread.first.count, greaterThan(0));
          await reader.back();
          expect(reader.current!.section, 0);
          links++;
        }
        if (name == 'pkg-spine-duplicate-item-rendering') {
          expect(
              spine.items.skip(1).map((i) => i.resource).toSet(), hasLength(1));
          final repeated = reader.current!.anchor!;
          await reader.follow('content_002.xhtml');
          expect(reader.current!.section, 1);
          await reader.show(anchor: repeated);
          expect(reader.current!.section, 3);
        }
        print('通过 $name 顺读 ${visited.length}');
      } finally {
        await reader.close();
      }
    }
    expect(expected, isEmpty);
    expect(linear, 22);
    expect(links, 1);
    print('书脊 7 本 顺读 $linear 次引用 原生页 $pages 非线性激活 $links');
  },
      skip: out == null ? '先运行锁定 W3C 书脊导出和校验' : false,
      timeout: const Timeout(Duration(minutes: 5)));
}
