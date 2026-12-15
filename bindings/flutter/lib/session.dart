import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';
import 'dart:ui' as ui;
import 'fushi_layout.dart';

/// 同一会话按到达顺序发送命令，生产端与离线试验共用消息格式。
abstract interface class FlTransport {
  Future<Map<String, dynamic>> send(Map<String, dynamic> message);
  Future<void> close();
}

final class FlSession {
  FlSession(this._transport);
  final FlTransport _transport;
  Future<void> _tail = Future<void>.value();
  bool _closed = false;
  Future<T> _serial<T>(Future<T> Function() run) {
    if (_closed) return Future<T>.error(StateError('会话已关闭'));
    final Future<T> operation = _tail.then((_) => run());
    _tail = operation.then<void>((_) {}, onError: (Object _, StackTrace __) {});
    return operation;
  }

  Future<Map<String, dynamic>> _send(Map<String, dynamic> request) async {
    final Map<String, dynamic> result =
        await _transport.send({'protocol': 1, 'request': request});
    if (result['protocol'] != 1) throw const FormatException('宿主协议不兼容');
    if (result['error'] != null) throw StateError('宿主未完成请求：${result['error']}');
    return result;
  }

  static Map<String, int> _version(FlVersion v) =>
      {'document': v.document, 'revision': v.revision};
  static FlVersion _readVersion(Map<String, dynamic> data) =>
      (document: data['document'] as int, revision: data['revision'] as int);

  Future<FlRaster> _render(Map<String, dynamic> request) => _serial(() async {
        final Map<String, dynamic> data = await _send(request);
        final Uint8List bytes = base64Decode(data['png'] as String);
        final ui.Codec codec = await ui.instantiateImageCodec(bytes);
        try {
          final ui.Image image = (await codec.getNextFrame()).image;
          try {
            return FlRaster.fromFrame(_readVersion(data), image, data);
          } catch (_) {
            image.dispose();
            rethrow;
          }
        } finally {
          codec.dispose();
        }
      });

  /// 位图由调用者持有。应用只应在成功换帧后释放旧图。
  Future<FlRaster> load(String html, FlSettings view) =>
      _render({'op': 'load', 'html': html, 'view': view.toJson()});
  Future<FlRaster> reflow(FlVersion v, FlSettings view) =>
      _render({'op': 'reflow', 'version': _version(v), 'view': view.toJson()});

  Future<FlRaster> scrollTo(FlVersion v, ui.Offset offset) => _render(
      {'op': 'scroll', 'version': _version(v), 'x': offset.dx, 'y': offset.dy});

  Future<FlMark> _mark(FlVersion version, Map<String, dynamic> request) =>
      _serial(() async {
        final Map<String, dynamic> data =
            await _send({...request, 'version': _version(version)});
        if (_readVersion(data) != version) throw StateError('已过期的宿主回复');
        return FlMark(
            FlOverlay.fromCommands(version, data['overlay'] as List<dynamic>),
            data['matches'] as int,
            data['caret']?['offset'] as int?);
      });

  Future<FlMark> hit(FlVersion v, ui.Offset point) =>
      _mark(v, {'op': 'hit', 'x': point.dx, 'y': point.dy});
  Future<FlMark> search(FlVersion v, String query) =>
      _mark(v, {'op': 'search', 'query': query});
  Future<FlMark> highlight(FlVersion v, int start, int end, List<int> rgba) =>
      _mark(v, {
        'op': 'highlight',
        'start': start,
        'end': end,
        'color': List<int>.of(rgba)
      });

  Future<void> close() async {
    if (_closed) return;
    _closed = true;
    await _tail;
    try {
      await _send({'op': 'close'});
    } finally {
      await _transport.close();
    }
  }
}

class FlMark {
  const FlMark(this.overlay, this.matches, this.offset);
  final FlOverlay overlay;
  final int matches;
  final int? offset;
}

class FlSettings {
  const FlSettings(
      {this.size = const ui.Size(360, 640),
      this.dpr = 1,
      this.fontSize = 16,
      this.mode = 'horizontal-tb',
      this.theme = 'light'});
  final ui.Size size;
  final double dpr, fontSize;
  final String mode, theme;
  Map<String, dynamic> toJson() => {
        'width': size.width,
        'height': size.height,
        'dpr': dpr,
        'font_size': fontSize,
        'writing_mode': mode,
        'theme': theme
      };
}
