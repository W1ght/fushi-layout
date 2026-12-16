// Android 模拟器预览入口，仅运行 APK 自带的静态章节宿主。
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:fushi_layout/preview_transport.dart';
import 'package:fushi_layout/session.dart';
import 'page_demo.dart';

Future<FlTransport> connectAndroid() async {
  const channel = MethodChannel('dev.fushilayout.preview/host');
  final exe = await channel.invokeMethod<String>('executable');
  if (exe == null || exe.isEmpty) throw StateError('未找到随包排版宿主');
  return PreviewTransport.start(
      executable: exe,
      read: (kind, key, limit) async {
        if (!(kind == 'stylesheet' && key == 'fonts.css') &&
            !(kind == 'font' &&
                const {
                  'files/NotoSansJP.ttf',
                  'files/NotoSansSC.ttf',
                  'files/NotoSerif.ttf',
                  'files/NotoSansHebrew.ttf'
                }.contains(key))) return null;
        final data = await rootBundle.load('fonts/$key');
        if (data.lengthInBytes > limit) return null;
        return Uint8List.view(
            data.buffer, data.offsetInBytes, data.lengthInBytes);
      });
}

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(const MaterialApp(
      debugShowCheckedModeBanner: false,
      home: PageDemo(connect: connectAndroid, initialPaired: false)));
}
