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
  final out = Platform.environment['FL_READER_CASES'];
  test('原创 EPUB 真正跨章：预取、首屏、返回末屏和书签重开', () async {
    final root = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}';
    final manifest = readMap('$out/manifest.json');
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
    int pairs = 0, turns = 0, ready = 0, bookmarks = 0;
    for (final id in [
      'desktop-horizontal',
      'desktop-vertical',
      'desktop-dark',
      'phone-horizontal',
      'phone-vertical',
      'phone-dark'
    ]) {
      final profile =
          (manifest['profiles'] as List).singleWhere((p) => p['id'] == id);
      for (final b in ['b01', 'b02']) {
        final book =
            (manifest['books'] as List).singleWhere((p) => p['id'] == b);
        final chapters = book['chapters'] as List;
        expect(chapters, hasLength(2));
        final spine = FlSpine([
          for (final (n, ch) in chapters.indexed)
            FlSpineItem('$batch/$b/$n', 'EPUB/${n == 0 ? "one" : "two"}.xhtml',
                linear: ch['linear'] as bool)
        ]);
        final mode = chapters.first['served'][id]['writingMode'] as String;
        final paired = id.startsWith('desktop-');
        int loads = 0;
        final reader = FlSpineReader(
            spine: spine,
            settings: FlSettings(
                size: Size((profile['width'] as num).toDouble(),
                    (profile['height'] as num).toDouble()),
                dpr: (profile['dpr'] as num).toDouble(),
                mode: mode,
                theme: id.endsWith('-dark') ? 'dark' : 'light'),
            paired: paired,
            connect: open,
            load: (item, view) async {
              final n = spine.section(item.key);
              final chapter = chapters[n];
              expect(chapter['index'], n);
              expect(chapter['served'][id]['writingMode'], view.mode);
              final entry = 'EPUB/${n == 0 ? "one" : "two"}.fl-$n-$id.html';
              final html =
                  await File('$out/$batch/books/$b/$entry').readAsString();
              loads++;
              return (
                html: fushiNativePageDocument(html),
                units: chapter['study']['total'] as int,
                entry: entry
              );
            });
        try {
          await reader.show();
          expect(reader.canTurn(false), false);
          final lastPage = reader.current!.spread.first.pages - 1;
          if (lastPage != 0) await reader.show(page: lastPage);
          final previous = reader.current!;
          final tail = previous.spread.second ?? previous.spread.first;
          expect(tail.index, lastPage);
          final tailAnchor = tail.last!.anchor;
          expect(tailAnchor.unit, chapters.first['study']['total'] - 1);
          await reader.prepareBoundary(true);
          expect(reader.current, same(previous));
          expect(loads, 2);
          await reader.turn(true);
          expect(loads, 2);
          expect(reader.current!.section, 1);
          final next = reader.current!.spread.first;
          final mark = next.first!.anchor;
          expect(mark.chapter, spine.items[1].key);
          expect(mark.unit, 0);
          expect(next.index, 0);
          final hit = await reader.current!.session
              .pickPage(next, next.first!.rect.center);
          expect(hit.anchor?.toJson(), mark.toJson());
          turns++;
          ready++;
          await reader.prepareBoundary(false);
          expect(loads, 2);
          await reader.turn(false);
          expect(loads, 2);
          final returned = reader.current!;
          expect(returned.section, 0);
          expect(returned.session, same(previous.session));
          expect(returned.spread, same(previous.spread));
          final again = returned.spread.second ?? returned.spread.first;
          expect(again.index, lastPage);
          expect(again.last!.anchor.toJson(), tailAnchor.toJson());
          expect(
              (await returned.session.pickPage(again, again.last!.rect.center))
                  .anchor
                  ?.toJson(),
              tailAnchor.toJson());
          ready++;
          turns++;
          await reader.show(
              anchor: FlChapterAnchor.fromJson(
                  jsonDecode(jsonEncode(mark.toJson()))),
              paired: !paired);
          expect(reader.current!.section, 1);
          expect(reader.current!.spread.first.index, 0);
          expect(reader.current!.spread.first.first!.anchor.toJson(),
              mark.toJson());
          expect(reader.current!.spread.paired, !paired);
          bookmarks++;
          pairs++;
        } finally {
          await reader.close();
        }
      }
    }
    print('跨章组合 $pairs 翻章 $turns 已预取 $ready 切换单双页回书签 $bookmarks');
    expect(pairs, 12);
    expect(turns, 24);
    expect(ready, 24);
    expect(bookmarks, 12);
  },
      skip: out == null ? '设置 FL_READER_CASES 后对照原创 EPUB' : false,
      timeout: const Timeout(Duration(minutes: 5)));
}
