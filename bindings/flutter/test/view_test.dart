import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart';

Future<(FlRaster, FlOverlay)> fixture(String name) async {
  final String base = 'example/assets/$name';
  final Map<String, dynamic> data =
      jsonDecode(File('$base.json').readAsStringSync());
  final FlVersion version =
      (document: data['document'] as int, revision: data['revision'] as int);
  final ui.Codec codec =
      await ui.instantiateImageCodec(File('$base.png').readAsBytesSync());
  final ui.Image image = (await codec.getNextFrame()).image;
  codec.dispose();
  return (
    FlRaster.fromFrame(version, image, data),
    FlOverlay.fromCommands(version, data['overlay'])
  );
}

Widget host(Widget child) => Directionality(
    textDirection: TextDirection.ltr,
    child: Align(
        alignment: Alignment.topLeft,
        child: SizedBox(
            width: 360,
            height: 640,
            child: RepaintBoundary(
                key: const ValueKey<String>('page'), child: child))));

void main() {
  for (final String name in ['horizontal', 'vertical']) {
    testWidgets('$name 的高亮与原帧', (WidgetTester tester) async {
      await tester.binding.setSurfaceSize(const Size(400, 700));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      final (FlRaster page, FlOverlay overlay) =
          (await tester.runAsync(() => fixture(name)))!;
      addTearDown(page.image.dispose);
      final Finder finder = find.byKey(const ValueKey<String>('page'));
      await tester.pumpWidget(host(FlView(raster: page, overlay: overlay)));
      await expectLater(finder, matchesGoldenFile('goldens/$name.png'));
      await tester.pumpWidget(host(FlView(raster: page)));
      await expectLater(finder, matchesReferenceImage(page.image));
    });
  }

  testWidgets('缩放和平移后传回 CSS 坐标，换页中断旧手势', (WidgetTester tester) async {
    final (FlRaster page, FlOverlay overlay) =
        (await tester.runAsync(() => fixture('horizontal')))!;
    final (FlRaster next, _) =
        (await tester.runAsync(() => fixture('vertical')))!;
    addTearDown(page.image.dispose);
    addTearDown(next.image.dispose);
    final TransformationController controller = TransformationController();
    addTearDown(controller.dispose);
    final List<(FlVersion, Offset)> events = [];
    void emit(FlVersion v, Offset point) => events.add((v, point));
    Widget view(FlRaster raster) => host(FlView(
        raster: raster,
        controller: controller,
        onTap: emit,
        onLongPress: emit));
    await tester.pumpWidget(view(page));
    controller.value = Matrix4.diagonal3Values(2, 2, 1)
      ..setTranslationRaw(-40, -60, 0);
    await tester.pump();
    await tester.tapAt(const Offset(60, 80));
    await tester.longPressAt(const Offset(80, 120));
    expect(events, [
      (page.version, const Offset(50, 70)),
      (page.version, const Offset(60, 90))
    ]);
    final TestGesture pending = await tester.startGesture(const Offset(40, 80));
    await tester.pumpWidget(view(next));
    await pending.up();
    expect(events.length, 2);
    await tester.pumpWidget(host(FlView(raster: next, overlay: overlay)));
    expect(tester.takeException(), isA<StateError>());
  });

  test('协议与图层校验', () async {
    final (FlRaster page, _) = await fixture('vertical');
    addTearDown(page.image.dispose);
    expect(
        () => FlRaster.fromFrame(page.version, page.image, {
              'schema': 'fl-display/3',
              'dpr': 1,
              'viewport': [360, 640]
            }),
        throwsFormatException);
    expect(
        () => FlRaster.fromFrame(page.version, page.image, {
              'schema': 'fl-display/2',
              'dpr': 2,
              'viewport': [360, 640]
            }),
        throwsFormatException);
    expect(
        () => FlOverlay.fromCommands(page.version, [
              {'op': 'push', 'opacity': 1}
            ]),
        throwsFormatException);
    expect(
        () => FlOverlay.fromCommands(page.version, [
              {'op': 'pop'}
            ]),
        throwsFormatException);
  });

  testWidgets('正文按段落朗读，不重复基文和注音', (WidgetTester tester) async {
    final SemanticsHandle handle = tester.ensureSemantics();
    try {
      await tester.binding.setSurfaceSize(const Size(400, 700));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      final (FlRaster page, FlOverlay overlay) =
          (await tester.runAsync(() => fixture('vertical')))!;
      addTearDown(page.image.dispose);
      await tester.pumpWidget(host(FlView(raster: page, overlay: overlay)));
      expect(page.semantics.length, 3);
      for (final FlReadingNode node in page.semantics) {
        expect(find.bySemanticsLabel(node.label), findsOneWidget);
      }
      expect(find.bySemanticsLabel(RegExp('かんじ')), findsNothing);
      expect(page.semantics[1].label, contains('漢字'));
    } finally {
      handle.dispose();
    }
  });
}
