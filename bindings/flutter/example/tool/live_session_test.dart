import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;
import 'package:fl_view_example/live.dart';
import 'package:fl_view_example/preview_transport.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('启动真实 Rust 会话，更新正文、方向和字号，校验点击、搜索及旧版本拒绝', () async {
    final String base = Directory.current.parent.parent.parent.path;
    final String suffix = Platform.isWindows ? '.exe' : '';
    final FlSession session = FlSession(await PreviewTransport.start(
        executable: Platform.environment['FL_TEST_EXE'] ??
            '$base/target/release/examples/fl_view_host$suffix',
        resourceRoot: Platform.environment['FL_TEST_FONTS'] ??
            '$base/conformance/fonts'));
    addTearDown(session.close);
    const FlSettings settings =
        FlSettings(size: ui.Size(440, 620), dpr: 2, fontSize: 18);
    final FlRaster initial =
        await session.load(buildDocument(sample), settings);
    addTearDown(initial.image.dispose);
    expect(initial.image.width, 880);
    expect(initial.image.height, 1240);
    final String body =
        initial.semantics.map((FlReadingNode n) => n.label).join();
    expect(body, contains('東京'));
    expect(body, isNot(contains('とうきょう')));
    final FlMark matches = await session.search(initial.version, '東京');
    expect(matches.matches, 2);
    final FlMark first = await session.hit(initial.version,
        initial.semantics.first.bounds.topLeft + const ui.Offset(3, 5));
    expect(first.matches, 1);
    final FlRaster vertical = await session.reflow(
        initial.version,
        const FlSettings(
            size: ui.Size(440, 620),
            dpr: 2,
            mode: 'vertical-rl',
            fontSize: 26,
            theme: 'dark'));
    addTearDown(vertical.image.dispose);
    expect(vertical.version.document, initial.version.document);
    expect(vertical.version.revision, initial.version.revision + 1);
    expect(
        vertical.semantics.first.bounds, isNot(initial.semantics.first.bounds));
    final ByteData? before = await initial.image.toByteData();
    final ByteData? after = await vertical.image.toByteData();
    expect(before!.getUint8(0), greaterThan(200));
    expect(after!.getUint8(0), lessThan(60));
    await expectLater(session.search(initial.version, '東京'), throwsStateError);
    final FlRaster edited =
        await session.load(buildDocument('你好。\n新しい本文。'), settings);
    addTearDown(edited.image.dispose);
    expect(edited.version.document, isNot(vertical.version.document));
    expect((await session.search(edited.version, '東京')).matches, 0);
    expect((await session.search(edited.version, '本文')).matches, 1);
    for (final String mode in ['horizontal-tb', 'vertical-rl']) {
      final FlRaster beginning = await session.load(buildDocument('第十章。' * 70),
          FlSettings(size: const ui.Size(220, 260), mode: mode));
      addTearDown(beginning.image.dispose);
      final bool verticalMode = mode == 'vertical-rl';
      final ui.Offset end = verticalMode
          ? ui.Offset(beginning.limits.left, 0)
          : ui.Offset(0, beginning.limits.bottom);
      expect(end.distance, greaterThan(0));
      final FlRaster scrolled = await session.scrollTo(beginning.version, end);
      addTearDown(scrolled.image.dispose);
      expect(scrolled.offset, end);
      expect(scrolled.version.revision, 1);
      expect(scrolled.semantics.first.bounds,
          isNot(beginning.semantics.first.bounds));
    }
    await session.close();
    await expectLater(session.search(edited.version, '本文'), throwsStateError);
  });
}
