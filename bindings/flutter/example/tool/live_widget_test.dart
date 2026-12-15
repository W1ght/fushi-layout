import 'dart:io';
import 'package:flutter/material.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fl_view_example/live.dart';
import 'package:fl_view_example/preview_transport.dart';
import 'package:fushi_layout/fushi_layout.dart';

void main() {
  testWidgets('真实预览页使用随包进程渲染输入，搜索、切换方向、缩放和翻屏', (WidgetTester tester) async {
    await tester.binding.setSurfaceSize(const Size(1152, 840));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final String base = Directory.current.parent.parent.parent.path;
    final String suffix = Platform.isWindows ? '.exe' : '';
    final PreviewTransport transport = (await tester.runAsync(() =>
        PreviewTransport.start(
            executable: Platform.environment['FL_TEST_EXE'] ??
                '$base/target/release/examples/fl_view_host$suffix',
            resourceRoot: Platform.environment['FL_TEST_FONTS'] ??
                '$base/conformance/fonts')))!;
    Future<void> until(bool Function() ready) async {
      final Stopwatch elapsed = Stopwatch()..start();
      while (!ready()) {
        if (elapsed.elapsed > const Duration(seconds: 15)) {
          fail(
              '未收到渲染结果，界面状态 ${tester.widgetList<Text>(find.byType(Text)).map((Text t) => t.data).where((String? s) => s != null).join(" ")}');
        }
        await tester.runAsync(
            () => Future<void>.delayed(const Duration(milliseconds: 20)));
        await tester.pump(const Duration(milliseconds: 20));
      }
    }

    FlView current() => tester.widget<FlView>(find.byType(FlView));
    Future<void> change(Finder button) async {
      final FlVersion before = current().raster.version;
      await tester.tap(button);
      await until(() => current().raster.version != before);
    }

    await tester.pumpWidget(
        MaterialApp(home: LivePage(connect: () async => transport)));
    await until(() => find.byType(FlView).evaluate().isNotEmpty);
    expect(current().raster.semantics.first.label, contains('東京'));
    await tester.tap(find.byTooltip('查找全部'));
    await until(() => find.text('找到 2 处').evaluate().isNotEmpty);
    expect(current().overlay, isNotNull);
    await change(find.text('切到竖排'));
    expect(current().raster.version.revision, 1);
    await change(find.byTooltip('增大字号'));
    await change(find.text('深色'));
    await tester.enterText(find.byType(TextField).first, '新しい章。' * 120);
    await tester.pump();
    await change(find.text('重新排版'));
    expect(current().raster.version.revision, 0);
    expect(current().raster.semantics.first.label, startsWith('新しい章。'));
    await change(find.text('下一屏'));
    expect(current().raster.offset.dx, lessThan(0));
    await change(find.text('上一屏'));
    expect(current().raster.offset.dx, 0);
    Future<void> wheel(double distance) async {
      await tester.sendEventToBinding(PointerScrollEvent(
          position: tester.getCenter(find.byType(FlView)),
          scrollDelta: Offset(0, distance)));
    }

    await wheel(18);
    await wheel(30);
    await until(() => current().raster.offset.dx == -48);
    await change(find.text('切到横排'));
    await wheel(24);
    await until(() => current().raster.offset.dy == 24);
    await tester.pumpWidget(const SizedBox());
    await tester
        .runAsync(() => Future<void>.delayed(const Duration(milliseconds: 80)));
    await tester.pump();
  });
}
