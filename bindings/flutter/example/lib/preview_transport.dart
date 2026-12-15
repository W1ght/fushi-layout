import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'package:fushi_layout/session.dart';

/// 桌面调试桥。只启动随示例一起打包的可执行文件，不解析 shell 命令。
final class PreviewTransport implements FlTransport {
  PreviewTransport._(this._child)
      : _responses = StreamIterator<String>(_child.stdout
            .transform(utf8.decoder)
            .transform(const LineSplitter())) {
    _child.stderr.drain<void>();
  }
  final Process _child;
  final StreamIterator<String> _responses;
  bool _ended = false;
  static Future<PreviewTransport> start(
      {String? executable, String? resourceRoot}) async {
    final String base = File(Platform.resolvedExecutable).parent.path;
    final String exe = executable ?? '$base/fl_view_host.exe';
    final String fonts = resourceRoot ?? '$base/fonts';
    if (!File(exe).isAbsolute || !Directory(fonts).isAbsolute)
      throw ArgumentError('预览需要绝对路径');
    return PreviewTransport._(await Process.start(exe, [fonts]));
  }

  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> message) async {
    if (_ended) throw StateError('预览已结束');
    final List<int> line = utf8.encode('${jsonEncode(message)}\n');
    if (line.length > 1048576) throw const FormatException('预览输入过长');
    try {
      _child.stdin.add(line);
      await _child.stdin.flush();
      if (!await _responses.moveNext().timeout(const Duration(seconds: 30))) {
        throw StateError('预览进程退出');
      }
      return jsonDecode(_responses.current) as Map<String, dynamic>;
    } catch (_) {
      _ended = true;
      _child.kill();
      rethrow;
    }
  }

  @override
  Future<void> close() async {
    _ended = true;
    try {
      await _child.stdin.close();
      await _responses.cancel();
      await _child.exitCode.timeout(const Duration(seconds: 3));
    } on TimeoutException {
      _child.kill();
      await _child.exitCode;
    }
  }
}
