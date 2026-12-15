import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'package:fushi_layout/session.dart';

/// 回调仅从当前包的条目表读取，按 limit 限制解压大小。缺失时返回 null。
typedef ReadResource = Future<Uint8List?> Function(
    String kind, String key, int limit);

/// 桌面调试桥。只启动随示例一起打包的可执行文件，不解析 shell 命令。
final class PreviewTransport implements FlTransport {
  PreviewTransport._(this._child, this._read)
      : _responses = StreamIterator<String>(_child.stdout
            .transform(utf8.decoder)
            .transform(const LineSplitter())) {
    _child.stderr.drain<void>();
  }
  final Process _child;
  final ReadResource? _read;
  final StreamIterator<String> _responses;
  bool _ended = false;
  static Future<PreviewTransport> start(
      {String? executable,
      String? resourceRoot,
      ReadResource? read,
      bool interactive = false,
      bool cardDemo = false}) async {
    final String base = File(Platform.resolvedExecutable).parent.path;
    final String exe = executable ?? '$base/fl_view_host.exe';
    final String fonts = resourceRoot ?? '$base/fonts';
    if (!File(exe).isAbsolute || !Directory(fonts).isAbsolute)
      throw ArgumentError('预览需要绝对路径');
    if (read != null && resourceRoot != null) throw ArgumentError('资源根与包回调互斥');
    if (interactive && read == null) throw ArgumentError('交互预览必须使用包回调');
    if (cardDemo && !interactive) throw ArgumentError('卡面演示需要交互端点');
    final source = cardDemo
        ? '--card-demo'
        : interactive
            ? '--interactive'
            : read == null
                ? fonts
                : '--package';
    return PreviewTransport._(await Process.start(exe, [source]), read);
  }

  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> message) async {
    if (_ended) throw StateError('预览已结束');
    final List<int> line = utf8.encode('${jsonEncode(message)}\n');
    if (line.length > 1048576) throw const FormatException('预览输入过长');
    try {
      _child.stdin.add(line);
      await _child.stdin.flush();
      final Stopwatch elapsed = Stopwatch()..start();
      Duration left() => const Duration(seconds: 30) - elapsed.elapsed;
      int remaining = 128 * 1024 * 1024;
      int requests = 0;
      while (await _responses.moveNext().timeout(left())) {
        final Map<String, dynamic> reply =
            jsonDecode(_responses.current) as Map<String, dynamic>;
        if (!reply.containsKey('resource')) return reply;
        final ReadResource? read = _read;
        if (read == null || reply['protocol'] != 1 || ++requests > 512) {
          throw const FormatException('预览资源请求无效或过多');
        }
        final Map<String, dynamic> request =
            reply['resource'] as Map<String, dynamic>;
        final int limit = (request['limit'] as int).clamp(0, remaining);
        final Uint8List? bytes = await read(
                request['kind'] as String, request['key'] as String, limit)
            .timeout(left());
        if (bytes != null && bytes.length > limit)
          throw const FormatException('预览资源超限');
        final ByteData header = ByteData(4)
          ..setUint32(0, bytes?.length ?? 0xffffffff, Endian.little);
        _child.stdin.add(header.buffer.asUint8List());
        if (bytes != null) {
          _child.stdin.add(bytes);
          remaining -= bytes.length;
        }
        await _child.stdin.flush().timeout(left());
      }
      throw StateError('预览进程退出');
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
