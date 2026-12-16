import 'dart:convert';
import 'package:fl_view_example/android_preview.dart' as preview;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  const channel = MethodChannel('dev.fushilayout.preview/host');
  final messenger =
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;

  test('分页、连续阅读独立关闭，坏回复释放对应会话', () async {
    final closed = <int>[];
    var count = 0;
    messenger.setMockMethodCallHandler(channel, (call) async {
      switch (call.method) {
        case 'open':
          return ++count;
        case 'close':
          closed.add(call.arguments as int);
          return null;
        case 'send':
          final args = call.arguments as Map;
          if (args['id'] == 1) return '{';
          return args['line'];
        default:
          throw StateError('意外方法');
      }
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final page = await preview.connectAndroid();
    final flow = await preview.connectAndroid();
    await expectLater(page.send({}), throwsA(isA<FormatException>()));
    await page.close();
    await expectLater(page.send({}), throwsStateError);
    expect(closed, [1]);
    final data = {
      'text': '一行\n下一行',
      'nested': [null, 1, true]
    };
    expect(await flow.send(data), jsonDecode(jsonEncode(data)));
    await flow.close();
    expect(closed, [1, 2]);
  });
}
