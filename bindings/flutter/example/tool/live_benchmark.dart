import 'dart:io';
import 'dart:ui' as ui;

import 'package:fl_view_example/live.dart';
import 'package:fl_view_example/preview_transport.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('实际桌面桥的排版、解码和覆盖层往返耗时', () async {
    final String base = Directory.current.parent.parent.parent.path;
    final String suffix = Platform.isWindows ? '.exe' : '';
    final Stopwatch startup = Stopwatch()..start();
    final FlSession session = FlSession(await PreviewTransport.start(
        executable: Platform.environment['FL_TEST_EXE'] ??
            '$base/target/release/examples/fl_view_host$suffix',
        resourceRoot: Platform.environment['FL_TEST_FONTS'] ??
            '$base/conformance/fonts'));
    addTearDown(session.close);
    const FlSettings view =
        FlSettings(size: ui.Size(440, 620), fontSize: 18, dpr: 2);
    final String html = buildDocument(sample);
    FlRaster page = await session.load(html, view);
    startup.stop();
    print('start_to_decoded_us=${startup.elapsedMicroseconds}');
    void swap(FlRaster next) {
      page.image.dispose();
      page = next;
    }

    addTearDown(() => page.image.dispose());
    Future<void> bench(String label, Future<void> Function(int i) run) async {
      final List<int> values = [];
      for (int i = 0; i <= 30; i++) {
        final Stopwatch t = Stopwatch()..start();
        await run(i);
        t.stop();
        if (i > 0) values.add(t.elapsedMicroseconds);
      }
      values.sort();
      print('$label p50_us=${values[14]} p95_us=${values[28]}');
    }

    await bench('load', (int i) async => swap(await session.load(html, view)));
    await bench(
        'resize',
        (int i) async => swap(await session.reflow(
            page.version,
            FlSettings(
                size: view.size, dpr: 2, fontSize: i.isEven ? 20 : 18))));
    await bench('search', (int i) async {
      final FlMark mark = await session.search(page.version, '東京');
      expect(mark.matches, 2);
    });
    swap(await session.load(buildDocument(sample * 6), view));
    expect(page.limits.bottom, greaterThan(300));
    await bench(
        'scroll',
        (int i) async => swap(await session.scrollTo(
            page.version, ui.Offset(0, i.isEven ? 300 : 0))));
    // 单向移动到未缓存过的位置，与往返复用分开统计。
    swap(await session.load(buildDocument(sample * 6), view));
    await bench(
        'scroll_unique_9px',
        (int i) async => swap(
            await session.scrollTo(page.version, ui.Offset(0, (i + 1) * 9.0))));
    expect(page.offset.dy, 279.0);
  }, timeout: const Timeout(Duration(minutes: 2)));
}
