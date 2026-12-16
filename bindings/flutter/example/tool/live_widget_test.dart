import 'dart:io';
import 'package:flutter/material.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fl_view_example/live.dart';
import 'package:fl_view_example/dictionary.dart';
import 'package:fl_view_example/time_demo.dart';
import 'package:fushi_layout/session.dart';
import 'package:fl_view_example/preview_transport.dart';
import 'package:fushi_layout/fushi_layout.dart';

void main() {
  testWidgets('实时时钟显示中间帧，暂停、恢复、结束和重播', (tester) async {
    final base = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$base/target/release/examples/fl_view_host${Platform.isWindows ? '.exe' : ''}';
    await tester.pumpWidget(MaterialApp(home: TimeDemo(executable: exe)));
    final view = find.byType(FlView);
    FlRaster current() => tester.widget<FlView>(view).raster;
    Future<void> until(bool Function() ready) async {
      final elapsed = Stopwatch()..start();
      while (!ready()) {
        if (elapsed.elapsed > const Duration(seconds: 12)) {
          fail(
              '未收到时钟帧 ${tester.widgetList<Text>(find.byType(Text)).map((t) => t.data).join(" ")}');
        }
        await tester.runAsync(
            () => Future<void>.delayed(const Duration(milliseconds: 20)));
        // 让异步管道的零延迟任务出队，同时不改变用于采样的帧时间。
        await tester.pump(Duration.zero);
      }
    }

    Future<List<int>> pixels() async {
      final data = await tester.runAsync(() => current().image.toByteData());
      return data!.buffer.asUint8List().toList();
    }

    Future<void> advance(int ms) async {
      final previous = current().version;
      await tester.pump(Duration(milliseconds: ms));
      await until(() => current().version != previous);
    }

    await until(() => view.evaluate().isNotEmpty);
    final first = current().version;
    final dark = await pixels();
    expect(current().timeline!.elapsed, Duration.zero);
    await advance(500);
    expect(find.textContaining('等待定时器'), findsOneWidget);
    await advance(1300);
    final half = current();
    final middle = await pixels();
    expect(middle, isNot(orderedEquals(dark)));
    expect(half.timeline!.elapsed, const Duration(milliseconds: 1800));
    await tester.tap(find.text('暂停'));
    await tester.pump(const Duration(seconds: 5));
    expect(current().version, half.version);
    expect(find.textContaining('已暂停'), findsOneWidget);
    await tester.tap(find.text('继续'));
    await tester.pump();
    await advance(1200);
    expect(current().timeline!.elapsed, const Duration(milliseconds: 3000));
    expect(await pixels(), isNot(orderedEquals(middle)));
    if (current().timeline!.next != null) await advance(16);
    expect(current().timeline!.next, isNull);
    final end = current().version;
    await tester.pump(const Duration(seconds: 2));
    expect(current().version, end);
    await tester.tap(find.text('重播'));
    await until(() => current().version.document != first.document);
    expect(current().timeline!.elapsed, Duration.zero);
    expect(await pixels(), orderedEquals(dark));
    await tester.pumpWidget(const SizedBox());
    await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)));
    await tester.pump();
  });
  testWidgets('练习卡输入、显示答案和脚本滚动反馈串起同一会话', (tester) async {
    await tester.binding.setSurfaceSize(const Size(940, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final base = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$base/target/release/examples/fl_view_host${Platform.isWindows ? '.exe' : ''}';
    final actions = <FlAction>[];
    await tester.pumpWidget(MaterialApp(
        home: DictionaryPage(
      executable: exe,
      fonts: Platform.environment['FL_TEST_FONTS'] ?? '$base/conformance/fonts',
      practice: true,
      onAction: actions.add,
    )));
    final view = find.byType(FlView);
    FlRaster page() => tester.widget<FlView>(view).raster;
    Future<void> until(bool Function() ready) async {
      final elapsed = Stopwatch()..start();
      while (!ready()) {
        if (elapsed.elapsed > const Duration(seconds: 15)) {
          fail(
              '等待卡面超时 ${tester.widgetList<Text>(find.byType(Text)).map((t) => t.data).join(" ")} ${view.evaluate().isEmpty ? "" : page().semantics.map((s) => s.label).join(" ")}');
        }
        await tester.runAsync(
            () => Future<void>.delayed(const Duration(milliseconds: 25)));
        await tester.pump(const Duration(milliseconds: 25));
      }
    }

    await until(() => view.evaluate().isNotEmpty);
    await tester.tap(find.byTooltip('加载诊断'));
    await tester.pumpAndSettle();
    expect(find.textContaining('脚本错误 0'), findsOneWidget);
    expect(find.textContaining('资源失败 0'), findsOneWidget);
    await tester.tap(find.text('关闭'));
    await tester.pumpAndSettle();
    final front = page().version;
    Rect bounds(String label) => page()
        .semantics
        .firstWhere((node) => node.label.contains(label))
        .bounds;
    final origin = tester.getTopLeft(view);
    await tester
        .tapAt(origin + bounds('点按输入框作答').topLeft + const Offset(10, -32));
    await until(() => find.byType(TextField).evaluate().isNotEmpty);
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), 'はる');
    await tester.tap(find.text('提交'));
    await until(() => page().version != front);
    expect(page().semantics.any((s) => s.label.contains('はる')), isTrue);
    expect(actions, isEmpty);
    await tester.pumpAndSettle();
    await tester.tapAt(origin + bounds('显示答案').center);
    await until(() => page().version.document != front.document);
    expect(find.text('回答正确'), findsOneWidget);
    expect(actions, [(kind: FlActionKind.pycmd, target: 'showAnswer')]);
    await tester.sendEventToBinding(PointerScrollEvent(
        position: tester.getCenter(view), scrollDelta: const Offset(0, 36)));
    await until(() => page().offset.dy > 0);
    expect(page().semantics.any((s) => s.label.contains('已滚动 36 px')), isTrue);
    expect(actions.length, 1);
    await tester.pumpWidget(const SizedBox());
    await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)));
    await tester.pump();
  });
  testWidgets('词典切换译文并把跳转和发音请求交给宿主', (tester) async {
    await tester.binding.setSurfaceSize(const Size(940, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final base = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$base/target/release/examples/fl_view_host${Platform.isWindows ? '.exe' : ''}';
    final source = Platform.environment.containsKey('FL_TEST_EXE')
        ? '${File(exe).parent.path}/styled-entry.html'
        : '$base/conformance/corpus/dict/mdx/styled-entry.html';
    final callbacks = <FlAction>[];
    await tester.pumpWidget(MaterialApp(
        home: DictionaryPage(
      executable: exe,
      source: source,
      fonts: Platform.environment['FL_TEST_FONTS'] ?? '$base/conformance/fonts',
      onAction: callbacks.add,
    )));
    final view = find.byType(FlView);
    FlRaster page() => tester.widget<FlView>(view).raster;
    Future<void> until(bool Function() ready) async {
      final elapsed = Stopwatch()..start();
      while (!ready()) {
        if (elapsed.elapsed > const Duration(seconds: 15)) {
          fail(
              '等待词典帧超时 ${tester.widgetList<Text>(find.byType(Text)).map((t) => t.data).join(" ")}');
        }
        await tester.runAsync(
            () => Future<void>.delayed(const Duration(milliseconds: 25)));
        await tester.pump(const Duration(milliseconds: 25));
      }
    }

    await until(() => view.evaluate().isNotEmpty);
    final initial = page();
    bool translated() =>
        page().semantics.any((node) => node.label.contains('灯笼'));
    Future<void> activate(String label) async {
      final v = page().version;
      final node = page().semantics.firstWhere((e) => e.label.trim() == label);
      await tester.tapAt(tester.getTopLeft(view) + node.bounds.center);
      await until(() => page().version != v);
      expect(page().version.document, initial.version.document);
      expect(page().version.revision, v.revision + 1);
    }

    expect(translated(), isTrue);
    await activate('CN');
    expect(translated(), isFalse);
    final hidden = page().version;
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: const Offset(4, 4));
    await until(() => page().version.revision == hidden.revision + 1);
    expect(page().version.document, hidden.document);
    expect(translated(), isFalse);
    await mouse.removePointer();
    await until(() => page().version.revision == hidden.revision + 2);
    expect(page().version.document, hidden.document);
    expect(translated(), isFalse);
    await activate('CN');
    expect(translated(), isTrue);
    expect(callbacks, isEmpty);
    await activate('lamp');
    await activate('UK audio');
    expect(callbacks, [
      (kind: FlActionKind.entry, target: 'lamp'),
      (kind: FlActionKind.sound, target: 'lantern_uk.mp3')
    ]);
    await tester.pumpWidget(const SizedBox());
    await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 100)));
    await tester.pump();
  });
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
