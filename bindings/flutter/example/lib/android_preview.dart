import 'dart:convert';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:fushi_layout/session.dart';
import 'page_demo.dart';

const _channel = MethodChannel('dev.fushilayout.preview/host');

Future<FlTransport> connectAndroid() async {
  final id = await _channel.invokeMethod<int>('open');
  if (id == null) throw StateError('未找到随包排版宿主');
  return _AndroidHost(id);
}

final class _AndroidHost implements FlTransport {
  _AndroidHost(this.id);
  final int id;
  bool _closed = false;

  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> message) async {
    if (_closed) throw StateError('预览已结束');
    try {
      final reply = await _channel.invokeMethod<String>('send', {
        'id': id,
        'line': jsonEncode(message),
      }).timeout(const Duration(seconds: 30));
      return jsonDecode(reply!) as Map<String, dynamic>;
    } catch (_) {
      await close();
      rethrow;
    }
  }

  @override
  Future<void> close() async {
    if (_closed) return;
    _closed = true;
    await _channel.invokeMethod<void>('close', id);
  }
}

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(const MaterialApp(
      debugShowCheckedModeBanner: false,
      home: PageDemo(connect: connectAndroid, initialPaired: false)));
}
