// 需要两个独立构建。只在本机对照时运行，不更新参考图。
import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:fl_view_example/preview_transport.dart';
import 'package:fl_view_example/time_demo.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('渐变、原尺寸图片和实时动画前后逐像素一致', () async {
    final root = Directory.current.parent.parent.parent.path;
    final base = Platform.environment['FL_TEST_REALTIME_BASE'];
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$root/target/release/examples/fl_view_host${Platform.isWindows ? '.exe' : ''}';
    if (base == null || FileSystemEntity.identicalSync(base, exe))
      fail('请用 FL_TEST_REALTIME_BASE 指定独立的旧版实时宿主');
    Future<FlSession> start(String file) async => FlSession(
        await PreviewTransport.start(
            executable: file,
            interactive: true,
            read: (_, __, ___) async => null),
        retainedBytes: 0);
    final before = await start(base);
    addTearDown(before.close);
    final after = await start(exe);
    addTearDown(after.close);
    Future<Uint8List> bytes(FlRaster page) async =>
        (await page.image.toByteData())!.buffer.asUint8List();
    int count = 0;
    Future<void> compare(FlRaster a, FlRaster b, String label) async {
      expect(b.timeline, a.timeline, reason: label);
      expect(listEquals(await bytes(a), await bytes(b)), isTrue, reason: label);
      count++;
    }

    const settings = FlSettings(size: ui.Size(400, 240));
    var a = await before.loadRealtime(sunrise, settings);
    var b = await after.loadRealtime(sunrise, settings);
    final encoded = await a.image.toByteData(format: ui.ImageByteFormat.png);
    final bitmap =
        'data:image/png;base64,${base64Encode(encoded!.buffer.asUint8List())}';
    try {
      await compare(a, b, '首帧');
      for (int t = 30; t <= 3000; t += 30) {
        final time = Duration(milliseconds: t);
        final nextA = await before.tick(a, time);
        a.image.dispose();
        a = nextA;
        final nextB = await after.tick(b, time);
        b.image.dispose();
        b = nextB;
        await compare(a, b, '${t}ms');
      }
    } finally {
      a.image.dispose();
      b.image.dispose();
    }
    Future<void> pair(String html, FlSettings view, String label) async {
      final left = await before.loadRealtime(html, view);
      try {
        final right = await after.loadRealtime(html, view);
        try {
          await compare(left, right, label);
        } finally {
          right.image.dispose();
        }
      } finally {
        left.image.dispose();
      }
    }

    for (final dpr in [1.0, 1.25, 2.0]) {
      for (final angle in [
        'to bottom',
        'to top',
        '0deg',
        '180deg',
        '45deg',
        'to right'
      ]) {
        for (final style in [
          '',
          'background-size:120px 61px;',
          'background-size:13.5px 11px;background-repeat:space;',
          'border-radius:45px;',
          'background-position:3.2px -11.6px;background-size:100% 21px;'
        ]) {
          await pair(
              '<!doctype html><style>body{margin:0}div{width:566.5px;height:201.25px;margin-left:5.25px;background:linear-gradient($angle,#d8325f80,#20569a 37%,#6bffc900);$style}</style><div></div>',
              FlSettings(size: const ui.Size(600, 240), dpr: dpr),
              '$dpr $angle $style');
        }
      }
    }
    for (final x in [-410, -31, 0, 8, 21, 175, 600]) {
      for (final y in [-11, 0, 11, 290]) {
        for (final dpr in [1.0, 1.5, 2.0]) {
          await pair(
              '<!doctype html><style>body{margin:0;background:#734583}img{position:absolute;left:${x}px;top:${y}px}</style><img src="$bitmap">',
              FlSettings(size: const ui.Size(400, 240), dpr: dpr),
              '$x $y $dpr');
        }
      }
    }
    expect(count, 275);
  }, timeout: const Timeout(Duration(minutes: 3)));
}
