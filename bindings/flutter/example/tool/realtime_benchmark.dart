import 'dart:io';
import 'dart:ui' as ui;
import 'package:fl_view_example/preview_transport.dart';
import 'package:fl_view_example/time_demo.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';

// 真正经过单调时钟的桌面桥往返，含位图解码。这里没有 GPU 合成或屏幕呈现。
void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('实时时钟按实际耗时取样并在终点空闲', () async {
    final root = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$root/target/release/examples/fl_view_host${Platform.isWindows ? '.exe' : ''}';
    final host = FlSession(
        await PreviewTransport.start(
            executable: exe,
            interactive: true,
            read: (_, __, ___) async => null),
        retainedBytes: 0);
    addTearDown(host.close);
    final costs = <int>[], intervals = <int>[];
    for (int round = 0; round < 3; round++) {
      FlRaster frame = await host.loadRealtime(
          sunrise, const FlSettings(size: ui.Size(400, 240)));
      final clock = Stopwatch()..start();
      int last = 0;
      int count = 0;
      try {
        while (frame.timeline!.next != null) {
          final now = clock.elapsedMicroseconds;
          // 60 Hz 时间栅格，错过的节拍不补发。
          final slot = (now * 60 ~/ 1000000) + 1;
          final wait = (slot * 1000000 ~/ 60) - now;
          if (wait > 0)
            await Future<void>.delayed(Duration(microseconds: wait));
          final start = clock.elapsed;
          if (start < frame.timeline!.next!) continue;
          if (start.inSeconds >= 10) fail('动画未进入空闲');
          final next = await host.tick(frame, start);
          final end = clock.elapsedMicroseconds;
          costs.add(end - start.inMicroseconds);
          intervals.add(end - last);
          last = end;
          frame.image.dispose();
          frame = next;
          count++;
        }
        expect(
            frame.timeline!.elapsed.inMilliseconds, greaterThanOrEqualTo(3000));
        print('round=$round ticks=$count elapsed_us=$last');
      } finally {
        frame.image.dispose();
      }
    }
    for (final item in {'roundtrip': costs, 'interval': intervals}.entries) {
      final values = item.value..sort();
      int p(double q) => values[(values.length * q).ceil() - 1];
      print(
          '${item.key} samples=${values.length} p50_us=${p(.5)} p95_us=${p(.95)}');
    }
  }, timeout: const Timeout(Duration(seconds: 45)));
}
