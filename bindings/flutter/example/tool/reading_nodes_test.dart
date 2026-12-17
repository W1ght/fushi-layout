import 'dart:io';
import 'dart:ui' show SemanticsAction, Tristate;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart' show LogicalKeyboardKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/flow.dart';
import 'package:fushi_layout/spine.dart';
import 'package:fushi_layout/spread.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/preview_transport.dart';

void main() {
  final root = Directory.current.parent.parent.parent.path;
  final exe = Platform.environment['FL_TEST_EXE'] ??
      '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}';
  Future<FlTransport> connect() => PreviewTransport.start(
      executable: exe,
      read: (kind, key, limit) async {
        if (kind != 'font' || key != 'a.woff') return null;
        return File('$root/crates/fl_engine/tests/corpus/assets/ahem.woff')
            .readAsBytes();
      });
  const head =
      '<!doctype html><html data-fl-flow="neutral"><style>@font-face{font-family:A;src:url(a.woff)}body{font-family:A;margin:0}h2,p{margin:0;line-height:2;font-size:16px}img{width:16px;height:16px}</style><body>';
  const image =
      '<img alt="map" src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==">';
  for (final mode in ['horizontal-tb', 'vertical-rl']) {
    testWidgets('对开按正文顺序朗读，标题、注音、链接与替代文本 $mode', (tester) async {
      final session = FlSession((await tester.runAsync(connect))!);
      addTearDown(session.close);
      final raster = (await tester.runAsync(() => session.loadChapter(
          '$head<h2>Title</h2><p><ruby>X<rt>say</rt></ruby><span aria-hidden="true">hide</span></p><p style="break-before:page"><a href="notes.xhtml" aria-label="open">go</a></p>$image',
          FlSettings(size: const Size(220, 240), mode: mode),
          chapter: 'book/a',
          units: 4)))!;
      raster.image.dispose();
      final spread = (await tester.runAsync(
          () => FlSpread.open(session, raster.version, 0, paired: true)))!;
      addTearDown(spread.dispose);
      expect(spread.second, isNotNull);
      expect(spread.first.semantics.map((n) => n.label), ['Title', 'X']);
      expect(spread.second!.semantics.map((n) => n.label), ['open', 'map']);
      final actions = <(FlNativePage, String)>[];
      await tester.pumpWidget(MaterialApp(
          home: FlSpreadView(
              spread: spread,
              onActivateLink: (page, path) => actions.add((page, path)))));
      final traversal = tester.semantics
          .simulatedAccessibilityTraversal()
          .where((n) => n.label.isNotEmpty)
          .toList();
      expect(traversal.map((n) => n.label), ['Title', 'X', 'open', 'map']);
      expect(traversal.first.headingLevel, 2);
      expect(traversal.last.flagsCollection.isImage, true);
      final link = traversal[2];
      expect(link.flagsCollection.isLink, true);
      expect(actions, isEmpty);
      link.owner!.performAction(link.id, SemanticsAction.tap);
      expect(actions.single.$1.index, 1);
      for (final label in ['Title', 'X', 'open', 'map']) {
        await tester.sendKeyEvent(LogicalKeyboardKey.tab);
        await tester.pumpAndSettle();
        final focused = tester.semantics
            .simulatedAccessibilityTraversal()
            .where((n) => n.flagsCollection.isFocused == Tristate.isTrue);
        expect(focused.map((n) => n.label), [label]);
        if (label == 'open') {
          await tester.sendKeyEvent(LogicalKeyboardKey.enter);
          await tester.pump();
          expect(actions.length, 2);
          expect(actions.last, actions.first);
          actions.removeLast();
        }
      }
      expect(
          await tester.runAsync(
              () => session.pageLink(actions.single.$1, actions.single.$2)),
          'notes.xhtml');
      expect(() => session.pageLink(spread.first, actions.single.$2),
          throwsStateError);
      await tester.pumpWidget(const SizedBox());
    });
    testWidgets('跨章仅读取当前裁切区域，拒绝已滚过的链接 $mode', (tester) async {
      final reader = FlFlowReader(
          spine: FlSpine(
              const [FlSpineItem('a', 'a.xhtml'), FlSpineItem('b', 'b.xhtml')]),
          settings: FlSettings(size: const Size(160, 160), mode: mode),
          connect: (_) => connect(),
          load: (item, settings) async => (
                html: head +
                    (item.key == 'a'
                        ? '<p>aa<br>bb<br>cc<br>dd<br>ee<br>ff<br>gg<br>hh</p>'
                        : '<p><a href="a.xhtml">link</a></p><p>ii<br>jj<br>kk<br>ll<br>mm</p>'),
                units: item.key == 'a' ? 8 : 6,
                entry: null
              ));
      addTearDown(reader.close);
      final frame = (await tester.runAsync(() async {
        await reader.open();
        await reader.scrollBy(160);
        return reader.scrollBy(32);
      }))!;
      expect(frame.slices.length, 2);
      expect(frame.slices.first.semantics.map((n) => n.label), ['gg\nhh']);
      expect(frame.slices.last.semantics.map((n) => n.label),
          ['link', 'ii\njj\n']);
      final actions = <(int, FlVersion, String)>[];
      await tester.pumpWidget(MaterialApp(
          home: FlFlowView(
              reader: reader,
              viewport: frame,
              onScroll: (_) {},
              onActivateLink: (n, v, path) => actions.add((n, v, path)))));
      final traversal = tester.semantics
          .simulatedAccessibilityTraversal()
          .where((n) => n.label.isNotEmpty)
          .toList();
      expect(traversal.map((n) => n.label), ['gg\nhh', 'link', 'ii\njj\n']);
      traversal[1].owner!.performAction(traversal[1].id, SemanticsAction.tap);
      expect(actions.single.$1, 1);
      expect(
          await tester.runAsync(() => reader.link(frame, 1, actions.single.$3)),
          'a.xhtml');
      await tester.pumpWidget(const SizedBox());
      await tester.runAsync(() async {
        await reader.scrollBy(110);
        await expectLater(
            reader.link(frame, 1, actions.single.$3), throwsStateError);
      });
    });
  }
}
