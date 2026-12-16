import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/reader.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/spine.dart';
import 'package:fushi_layout/flow.dart';
import 'package:fushi_layout/preview_transport.dart';

Map<String, dynamic> readMap(String file) =>
    jsonDecode(File(file).readAsStringSync()) as Map<String, dynamic>;

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  final out = Platform.environment['FL_READER_CASES'];
  test('连续流沿真实章节边界拼接，分别统计可见正文并重开', () async {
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
    Future<FlTransport> connect(FlSpineItem item) => PreviewTransport.start(
        executable: exe,
        read: (kind, key, limit) async {
          final bytes = fonts[key];
          return kind == 'font' && bytes != null && bytes.length <= limit
              ? bytes
              : null;
        });
    int pairs = 0, hits = 0, changes = 0, reopened = 0;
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
        final spine = FlSpine([
          for (final (n, ch) in chapters.indexed)
            FlSpineItem('$batch/$b/$n', 'EPUB/${n == 0 ? "one" : "two"}.xhtml',
                linear: ch['linear'] as bool)
        ]);
        final mode = chapters.first['served'][id]['writingMode'] as String;
        final view = FlSettings(
            size: Size((profile['width'] as num).toDouble(),
                (profile['height'] as num).toDouble()),
            dpr: (profile['dpr'] as num).toDouble(),
            mode: mode,
            theme: id.endsWith('-dark') ? 'dark' : 'light');
        FlFlowReader open() => FlFlowReader(
            spine: spine,
            settings: view,
            connect: connect,
            load: (item, settings) async {
              final n = spine.section(item.key);
              final chapter = chapters[n];
              final entry = 'EPUB/${n == 0 ? "one" : "two"}.fl-$n-$id.html';
              final html =
                  await File('$out/$batch/books/$b/$entry').readAsString();
              return (
                html: fushiJoinedDocument(html, last: n == 1),
                units: chapter['study']['total'] as int,
                entry: entry
              );
            });
        final reader = open();
        late FlFlowBookmark saved;
        try {
          var frame = await reader.open();
          await reader.prepareNeighbor(true);
          final size = reader.extent;
          if (b == 'b02') {
            final raster = frame.active.raster;
            final limit =
                reader.vertical ? -raster.limits.left : raster.limits.bottom;
            double remaining = limit + size / 2;
            while (remaining > 0) {
              final delta = remaining.clamp(0.0, size).toDouble();
              frame = await reader.scrollBy(delta);
              remaining -= delta;
            }
            expect(frame.section, 0);
            expect(frame.slices.first.end, closeTo(size / 2, 0.001));
            final after = await reader.scrollBy(25);
            expect(after.section, 1);
            expect(after.sequence, 1);
            expect((await reader.scrollBy(-48)).section, 1);
            expect((await reader.scrollBy(-2)).section, 0);
            frame = await reader.scrollBy(25);
            expect(frame.sequence, 2);
            changes += 2;
          }
          expect(frame.slices.map((s) => s.section), [0, 1], reason: '$id $b');
          expect(frame.slices.first.end, frame.slices.last.start);
          expect(
              frame.slices.first.clip.overlaps(frame.slices.last.clip), false);
          final taps = <Offset>[];
          for (final s in frame.slices) {
            expect(s.semantics, isNotEmpty);
            for (final node in s.semantics) {
              final bounds = node.bounds.shift(s.shift);
              expect(s.clip.intersect(bounds), bounds, reason: '$id $b 切片越界');
            }
            final window =
                await reader.reading(reader.current!, section: s.section);
            expect(window.total, chapters[s.section]['study']['total']);
            if (s.section == 0) {
              expect(window.atEnd, true);
            } else if (b == 'b02') {
              expect(window.atEnd, false);
              expect(window.read, 0);
              expect(window.end, lessThan(window.total));
            }
            final point = window.point!;
            final visible = point.rect.shift(s.shift).intersect(s.clip);
            expect(visible.isEmpty, false);
            final hit = await reader.tap(reader.current!, visible.center);
            expect(hit!.section, s.section);
            expect(hit.mark.anchor?.toJson(), point.anchor.toJson(),
                reason: '$id $b ${s.section}');
            taps.add(visible.center);
            hits++;
          }
          final shown = reader.current!;
          final forward = await reader.select(shown, taps.first, taps.last);
          final backward = await reader.select(shown, taps.last, taps.first);
          expect(forward.text, backward.text);
          expect(forward.backward, false);
          expect(backward.backward, true);
          expect(reader.current, same(shown));
          expect(forward.parts, hasLength(2));
          for (int i = 0; i < 2; i++) {
            final part = forward.parts[i];
            expect(part.section, i);
            expect(part.chapter, spine.items[i].key);
            expect(part.selection.ranges, backward.parts[i].selection.ranges);
            expect(part.rects, backward.parts[i].rects);
            expect(part.rects.any((r) => r.contains(taps[i])), true);
            for (final r in part.rects) {
              expect(r.intersect(shown.slices[i].clip), r);
            }
          }
          saved = (await reader.bookmark(reader.current!))!;
          expect(saved.anchor.chapter, spine.items[1].key);
          pairs++;
        } finally {
          await reader.close();
        }
        final again = open();
        try {
          final frame = await again.open(bookmark: saved);
          expect(frame.section, 1);
          final now = (await again.bookmark(frame))!;
          expect(now.anchor.toJson(), saved.anchor.toJson());
          expect(now.inset, closeTo(saved.inset, 0.001));
          reopened++;
        } finally {
          await again.close();
        }
      }
    }
    print('连续拼接 $pairs 同屏点击 $hits 滚动换章 $changes 跨会话重开 $reopened');
    expect(pairs, 12);
    expect(hits, 24);
    expect(changes, 12);
    expect(reopened, 12);
  },
      skip: out == null ? '需提供 FL_READER_CASES' : false,
      timeout: const Timeout(Duration(minutes: 5)));
}
