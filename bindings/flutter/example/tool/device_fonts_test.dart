import 'dart:io';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fl_view_example/live.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/preview_transport.dart';

void main() {
  testWidgets('Windows 选择集合第二个字面、失败保留当前帧、恢复随包字体', (tester) async {
    final root = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$root/target/release/examples/fl_view_host.exe';
    final fonts =
        Platform.environment['FL_TEST_FONTS'] ?? '$root/conformance/fonts';
    await tester.binding.setSurfaceSize(const Size(1100, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    var reject = false;
    await tester.pumpWidget(MaterialApp(
        home: LivePage(
            connect: () =>
                PreviewTransport.start(executable: exe, resourceRoot: fonts),
            connectDevice: (chain) {
              if (reject) throw const FormatException('拒绝候选');
              return PreviewTransport.start(
                  executable: exe,
                  deviceFonts: chain,
                  read: (_, __, ___) async => null);
            })));
    final view = find.byType(FlView);
    FlRaster frame() => tester.widget<FlView>(view).raster;
    Future<void> until(bool Function() done) async {
      final clock = Stopwatch()..start();
      while (!done()) {
        if (clock.elapsed > const Duration(seconds: 40))
          fail(
              '等待字体或页面超时 ${tester.widgetList<Text>(find.byType(Text)).map((t) => t.data).take(18).join(" ")}');
        await tester.runAsync(
            () => Future<void>.delayed(const Duration(milliseconds: 15)));
        await tester.pump(const Duration(milliseconds: 16));
      }
    }

    Future<List<int>> pixels() async {
      final data = await tester.runAsync(() => frame().image.toByteData());
      return data!.buffer.asUint8List().toList();
    }

    await until(() => view.evaluate().isNotEmpty);
    final original = await pixels();
    final before = frame();
    await tester.tap(find.text('选择本机字体'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    await tester.enterText(find.byType(TextField).last, 'meiryo.ttc');
    final item = find.text('meiryo.ttc  #1');
    await until(() => item.evaluate().isNotEmpty);
    await tester.tap(item);
    await until(() => frame() != before);
    final selected = frame();
    final after = await pixels();
    expect(after, isNot(equals(original)));
    reject = true;
    await tester.pump(const Duration(milliseconds: 400));
    await tester.tap(item);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    await tester.enterText(find.byType(TextField).last, 'meiryo.ttc');
    await until(() => find.text('meiryo.ttc  #0').evaluate().isNotEmpty);
    await tester.tap(find.text('meiryo.ttc  #0'));
    await until(() => find.textContaining('已保留原排版').evaluate().isNotEmpty);
    expect(frame(), same(selected));
    await tester.pump(const Duration(milliseconds: 400));
    await tester.tap(item);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    await tester.tap(find.text('恢复随包字体'));
    await until(() => frame() != selected);
    expect(await pixels(), equals(original));
    await tester.pumpWidget(const SizedBox.shrink());
  }, skip: !Platform.isWindows, timeout: const Timeout(Duration(minutes: 3)));
}
