import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;
import 'dart:typed_data';
import 'package:flutter_test/flutter_test.dart';

const String base = 'build/probe';
final ui.Paint ink = ui.Paint()..color = const ui.Color(0xff111111);
typedef Draw = void Function(ui.Canvas);

ui.Path outline(List<dynamic> entry) {
  final double scale = (entry.first as num).toDouble();
  final ui.Path path = ui.Path();
  for (final List<dynamic> op in entry.last) {
    double x(int i) => (op[i] as num) * scale;
    double y(int i) => -x(i);
    switch (op.first) {
      case 'M':
        path.moveTo(x(1), y(2));
      case 'L':
        path.lineTo(x(1), y(2));
      case 'Q':
        path.quadraticBezierTo(x(1), y(2), x(3), y(4));
      case 'C':
        path.cubicTo(x(1), y(2), x(3), y(4), x(5), y(6));
      case 'Z':
        path.close();
      default:
        throw FormatException('未知轮廓命令');
    }
  }
  return path;
}

Future<ui.Image> raster(int width, int height, Draw draw) async {
  final ui.PictureRecorder recorder = ui.PictureRecorder();
  draw(ui.Canvas(recorder));
  final ui.Picture pic = recorder.endRecording();
  try {
    return await pic.toImage(width, height);
  } finally {
    pic.dispose();
  }
}

Future<Uint8List> pixels(ui.Image image) async {
  final ByteData data =
      (await image.toByteData(format: ui.ImageByteFormat.rawRgba))!;
  return data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('H0 同一引擎帧的位图、图集与轮廓路径', () async {
    final Map<String, dynamic> input =
        jsonDecode(File('$base/paths.json').readAsStringSync());
    final List<dynamic> draws = input['draws'];
    final Map<String, dynamic> source = input['paths'];
    final Map<String, ui.Path> paths =
        source.map((String key, dynamic data) => MapEntry(key, outline(data)));
    final ui.Codec codec =
        await ui.instantiateImageCodec(File('$base/cpu.png').readAsBytesSync());
    final ui.Image cpu = (await codec.getNextFrame()).image;
    codec.dispose();
    expect([cpu.width, cpu.height], [1080, 1920]);
    final Uint8List reference = await pixels(cpu);
    final Map<String, ui.Rect> cells = {};
    final int rows = (paths.length + 15) ~/ 16;
    const int side = 80;
    final Stopwatch upload = Stopwatch()..start();
    final ui.Image atlas =
        await raster(16 * side, rows * side, (ui.Canvas canvas) {
      int n = 0;
      paths.forEach((String key, ui.Path path) {
        final ui.Rect cell = ui.Rect.fromLTWH(
            (n % 16) * side.toDouble(), (n ~/ 16) * side.toDouble(), 80, 80);
        cells[key] = cell;
        final ui.Offset pos = cell.topLeft + const ui.Offset(12, 60);
        final ui.Rect bounds = path.getBounds().shift(pos);
        if (!cell.contains(bounds.topLeft) ||
            !cell.contains(bounds.bottomRight)) {
          throw StateError('图集越界');
        }
        canvas.drawPath(path.shift(pos), ink);
        n++;
      });
    });
    upload.stop();
    final List<ui.Rect> rects = [
      for (final List<dynamic> g in draws) cells[g[0]]!
    ];
    final List<ui.RSTransform> transforms = [
      for (final List<dynamic> g in draws)
        ui.RSTransform(1, 0, g[1] - 12.0, g[2] - 60.0)
    ];
    final ui.Paint paint = ui.Paint()..filterQuality = ui.FilterQuality.low;
    final Map<String, Draw> modes = {
      'bitmap': (ui.Canvas c) => c.drawImage(cpu, ui.Offset.zero, paint),
      'atlas': (ui.Canvas c) =>
          c.drawAtlas(atlas, transforms, rects, null, null, null, paint),
      'path': (ui.Canvas c) {
        for (final List<dynamic> g in draws) {
          c.save();
          c.translate(g[1], g[2]);
          c.drawPath(paths[g[0]]!, ink);
          c.restore();
        }
      },
    };
    final Map<String, dynamic> report = {
      'glyphs': draws.length,
      'unique': paths.length,
      'atlas_us': upload.elapsedMicroseconds,
      'atlas_bytes': atlas.width * atlas.height * 4,
      'bitmap_bytes': reference.length
    };
    for (final MapEntry<String, Draw> mode in modes.entries) {
      final List<int> samples = [];
      for (int i = 0; i <= 30; i++) {
        final Stopwatch timer = Stopwatch()..start();
        final ui.Image frame =
            await raster(cpu.width, cpu.height, (ui.Canvas canvas) {
          canvas.drawColor(const ui.Color(0xffffffff), ui.BlendMode.src);
          canvas.translate(0, -i * 2.0);
          mode.value(canvas);
        });
        timer.stop();
        if (i == 0) {
          final Uint8List actual = await pixels(frame);
          int changed = 0, inkPixels = 0, total = 0;
          for (int j = 0; j < actual.length; j += 4) {
            final int delta = (actual[j] - reference[j]).abs();
            if (delta > 0) changed++;
            if (actual[j] < 200) inkPixels++;
            total += delta;
          }
          expect(inkPixels, greaterThan(0));
          if (mode.key == 'bitmap') expect(changed, 0);
          report[mode.key] = {
            'first_us': timer.elapsedMicroseconds,
            'changed_pixels': changed,
            'ink_pixels': inkPixels,
            'mean_abs_gray': total / (actual.length ~/ 4)
          };
          final ByteData png =
              (await frame.toByteData(format: ui.ImageByteFormat.png))!;
          File('$base/${mode.key}.png')
              .writeAsBytesSync(png.buffer.asUint8List());
        } else {
          samples.add(timer.elapsedMicroseconds);
        }
        frame.dispose();
      }
      samples.sort();
      report[mode.key]['p50_us'] = samples[14];
      report[mode.key]['p95_us'] = samples[28];
    }
    atlas.dispose();
    cpu.dispose();
    File('$base/report.json')
        .writeAsStringSync(const JsonEncoder.withIndent('  ').convert(report));
  });
}
