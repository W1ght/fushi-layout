import 'dart:io';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/flow.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fl_view_example/page_demo.dart';
import 'package:fl_view_example/preview_transport.dart';

void main() {
  testWidgets('连续试读同屏命中、裁切高亮、滚动回书签和方向切换', (tester) async {
    final root = Directory.current.parent.parent.parent.path;
    Future<FlTransport> connect() => PreviewTransport.start(
        executable: Platform.environment['FL_TEST_EXE'] ??
            '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}',
        resourceRoot:
            Platform.environment['FL_TEST_FONTS'] ?? '$root/conformance/fonts');
    await tester.binding.setSurfaceSize(const Size(900, 720));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(MaterialApp(home: PageDemo(connect: connect)));
    final target = find.byType(FlFlowView);
    FlFlowView view() => tester.widget<FlFlowView>(target);
    Future<void> until(bool Function() ready) async {
      final t = Stopwatch()..start();
      while (!ready()) {
        if (t.elapsed > const Duration(seconds: 20))
          fail(
              '连续阅读等待超时 ${tester.widgetList<Text>(find.byType(Text)).map((x) => x.data).join(" ")}');
        await tester.runAsync(
            () => Future<void>.delayed(const Duration(milliseconds: 20)));
        await tester.pump(const Duration(milliseconds: 30));
      }
    }

    // 宿主管道在组件测试区域创建。等待回复时继续推进组件的事件队列。
    Future<T> awaitHost<T>(Future<T> job) async {
      bool done = false;
      late T result;
      Object? failure;
      job.then<void>((value) {
        result = value;
        done = true;
      }, onError: (Object e) {
        failure = e;
        done = true;
      });
      await until(() => done);
      if (failure != null) throw failure!;
      return result;
    }

    final button =
        find.byWidgetPredicate((w) => w is IconButton && w.tooltip == '连续阅读');
    await until(() =>
        button.evaluate().isNotEmpty &&
        tester.widget<IconButton>(button).onPressed != null);
    await tester.tap(find.byTooltip('连续阅读'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    await until(() => target.evaluate().isNotEmpty);
    Future<void> scroll() async {
      final previous = view().viewport;
      await tester.tap(find.text('下一屏'));
      await until(() => !identical(previous, view().viewport));
    }

    for (int i = 0; i < 20 && view().viewport.slices.length == 1; i++) {
      await scroll();
    }
    expect(view().viewport.slices.length, 2);
    final shown = view().viewport;
    final other = shown.slices.firstWhere((s) => s.section != shown.section);
    final window =
        await awaitHost(view().reader.reading(shown, section: other.section));
    final mark = window.point!;
    final surface = find.byWidgetPredicate(
        (w) => w is FlRasterSurface && w.raster == other.raster);
    final box = tester.getRect(surface);
    final local = mark.rect.intersect(other.clip.shift(-other.shift)).center;
    final p = box.topLeft +
        Offset(local.dx * box.width / other.raster.size.width,
            local.dy * box.height / other.raster.size.height);
    final active = shown.active;
    final current = await awaitHost(view().reader.reading(shown));
    final rect = tester.getRect(find.byWidgetPredicate(
        (w) => w is FlRasterSurface && w.raster == active.raster));
    final pt =
        current.point!.rect.intersect(active.clip.shift(-active.shift)).center;
    final q = rect.topLeft +
        Offset(pt.dx * rect.width / active.raster.size.width,
            pt.dy * rect.height / active.raster.size.height);
    final gesture = await tester.startGesture(q);
    await tester.pump(const Duration(milliseconds: 650));
    await gesture.moveTo(p);
    await gesture.up();
    await until(() => view().selection?.parts.length == 2);
    expect(view().viewport, same(shown));
    expect(
        tester
            .widgetList<FlRasterSurface>(find.byType(FlRasterSurface))
            .where((w) => w.overlay != null),
        hasLength(2));
    await tester.tapAt(p);
    await until(() => view().hit != null);
    expect(view().hit!.mark.anchor?.toJson(), mark.anchor.toJson());
    expect(view().viewport.section, other.section);
    expect(view().viewport.sequence, shown.sequence + 1);
    expect(tester.widget<FlRasterSurface>(surface).overlay, isNotNull);
    expect(
        tester
            .widgetList<FlRasterSurface>(find.byType(FlRasterSurface))
            .where((w) => w.overlay != null),
        hasLength(1));
    await tester.tap(find.text('存书签'));
    await until(() => find.text('已保存本次会话书签').evaluate().isNotEmpty);
    await scroll();
    expect(view().hit, isNull);
    final moved = view().viewport;
    await tester.tap(find.text('回书签'));
    await until(() => view().viewport != moved);
    expect(view().viewport.section, other.section);
    final restored =
        (await awaitHost(view().reader.bookmark(view().viewport)))!;
    expect(restored.anchor.toJson(), mark.anchor.toJson());
    await tester.tap(find.text('切到竖排'));
    await until(() => view().reader.vertical);
    expect(view().viewport.section, other.section);
    final beforeDrag = view().viewport;
    await tester.drag(target, const Offset(140, 0));
    await until(() => view().viewport != beforeDrag);
    await tester.pumpWidget(const SizedBox());
    await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 150)));
    await tester.pump();
  });
}
