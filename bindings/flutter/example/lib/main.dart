import 'dart:convert';
import 'live.dart';
import 'dart:ui' as ui;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:fushi_layout/fushi_layout.dart';

Future<(FlRaster, FlOverlay)> page(String name) async {
  final Map<String, dynamic> data =
      jsonDecode(await rootBundle.loadString('assets/$name.json'));
  final FlVersion version =
      (document: data['document'] as int, revision: data['revision'] as int);
  final ByteData bytes = await rootBundle.load('assets/$name.png');
  final ui.Codec codec = await ui.instantiateImageCodec(
      bytes.buffer.asUint8List(bytes.offsetInBytes, bytes.lengthInBytes));
  final ui.Image image = (await codec.getNextFrame()).image;
  codec.dispose();
  return (
    FlRaster.fromFrame(version, image, data),
    FlOverlay.fromCommands(version, data['overlay'])
  );
}

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(const MaterialApp(
      debugShowCheckedModeBanner: false,
      home: LivePage(
          connect: connectPreview, connectDevice: connectDevicePreview)));
}

class Demo extends StatefulWidget {
  const Demo(this.pages, {super.key});
  final List<(FlRaster, FlOverlay)> pages;
  @override
  State<Demo> createState() => _DemoState();
}

class _DemoState extends State<Demo> {
  int index = 0;
  bool highlight = true;
  Offset? position;
  @override
  void dispose() {
    for (final (FlRaster raster, _) in widget.pages) {
      raster.image.dispose();
    }
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final (FlRaster raster, FlOverlay overlay) = widget.pages[index];
    return Scaffold(
      appBar: AppBar(title: const Text('Fushi 排版试验'), actions: [
        TextButton(
            onPressed: () => setState(() {
                  index = 1 - index;
                  position = null;
                }),
            child: Text(index == 0 ? '切到竖排' : '切到横排')),
        TextButton(
            onPressed: () => setState(() => highlight = !highlight),
            child: Text(highlight ? '清除高亮' : '高亮首句')),
      ]),
      body: Center(
          child: SizedBox(
              width: raster.size.width,
              height: raster.size.height,
              child: FlView(
                  raster: raster,
                  overlay: highlight ? overlay : null,
                  onTap: (FlVersion version, Offset point) =>
                      setState(() => position = point)))),
      bottomNavigationBar: SafeArea(
          child: Padding(
              padding: const EdgeInsets.all(12),
              child: Text(position == null
                  ? '缩放或拖动页面，点按查看 CSS 坐标'
                  : 'CSS 位置 $position'))),
    );
  }
}
