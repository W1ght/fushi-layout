import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fl_view_example/main.dart' as app;
import 'package:fushi_layout/fushi_layout.dart';

void main() {
  testWidgets('用应用资源包切换书写方向并重新选中首句', (WidgetTester tester) async {
    await tester.binding.setSurfaceSize(const Size(360, 780));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final List<(FlRaster, FlOverlay)> pages = (await tester.runAsync(
        () => Future.wait([app.page('horizontal'), app.page('vertical')])))!;
    await tester.pumpWidget(MaterialApp(home: app.Demo(pages)));
    FlView view() => tester.widget<FlView>(find.byType(FlView));
    expect(view().overlay, same(pages[0].$2));
    await tester.tap(find.byType(FlView));
    await tester.pumpAndSettle();
    expect(find.textContaining('CSS 位置'), findsOneWidget);
    await tester.tap(find.text('清除高亮'));
    await tester.pumpAndSettle();
    expect(view().overlay, isNull);
    await tester.tap(find.text('切到竖排'));
    await tester.pumpAndSettle();
    expect(view().raster, same(pages[1].$1));
    expect(find.textContaining('CSS 位置'), findsNothing);
    await tester.tap(find.text('高亮首句'));
    await tester.pumpAndSettle();
    expect(view().overlay, same(pages[1].$2));
    await tester.pumpWidget(const SizedBox());
  });
}
