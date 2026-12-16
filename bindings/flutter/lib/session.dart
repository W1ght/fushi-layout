import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';
import 'dart:ui' as ui;
import 'fushi_layout.dart';

/// 动作始终只是请求。应用须核对目标是否属于当前包，不能将它交给系统直接打开。
enum FlActionKind { sound, entry, pycmd }

typedef FlAction = ({FlActionKind kind, String target});

/// 同一会话按到达顺序发送命令，生产端与离线试验共用消息格式。
abstract interface class FlTransport {
  Future<Map<String, dynamic>> send(Map<String, dynamic> message);
  Future<void> close();
}

/// 仅限加载阶段。静态文档不运行脚本，scriptErrors 为 null。
final class FlDiagnostics {
  const FlDiagnostics._(
      this.unknownProperties,
      this.unsupportedValues,
      this.unknownAtRules,
      this.rejectedSelectors,
      this.resourceErrors,
      this.permissionDenied,
      this.scriptErrors,
      this.staticFallback);
  final int unknownProperties,
      unsupportedValues,
      unknownAtRules,
      rejectedSelectors,
      resourceErrors,
      permissionDenied;
  final int? scriptErrors;
  final bool staticFallback;

  factory FlDiagnostics.fromJson(Object? value, {required bool scripts}) {
    if (value is! Map<String, dynamic> ||
        value.length != 8 ||
        !value.containsKey('script_errors')) {
      throw const FormatException('无效的加载诊断');
    }
    int count(String key) {
      final n = value[key];
      if (n is! int || n < 0) throw const FormatException('无效的诊断计数');
      return n;
    }

    final fallback = value['static_fallback'];
    final errors = scripts ? count('script_errors') : null;
    if (fallback is! bool ||
        fallback != ((errors ?? 0) > 0) ||
        (!scripts && value['script_errors'] != null)) {
      throw const FormatException('脚本诊断与加载模式不符');
    }
    return FlDiagnostics._(
        count('unknown_properties'),
        count('unsupported_values'),
        count('unknown_at_rules'),
        count('rejected_selectors'),
        count('resource_errors'),
        count('permission_denied'),
        errors,
        fallback);
  }
}

final class FlSession {
  FlSession(this._transport, {this.retainedBytes = 16 * 1024 * 1024});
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

  // 只保留同一份排版的位图。调用者有独立图像句柄，释放显示帧不会提前销毁缓存。
  final int retainedBytes;
  final Map<ui.Offset, ui.Image> _frames = {};
  int? _document;
  int? _generation;
  int _bytes = 0;

  void _clear() {
    for (final ui.Image image in _frames.values) {
      image.dispose();
    }
    _frames.clear();
    _bytes = 0;
    _generation = null;
    _document = null;
  }

  void _remember(FlRaster page, int? generation) {
    if (generation == null ||
        generation != _generation ||
        page.version.document != _document) _clear();
    final ui.Image image = page.image;
    final int cost = image.width * image.height * 4;
    if (generation == null || cost > retainedBytes) return;
    _generation = generation;
    _document = page.version.document;
    void drop(ui.Offset key) {
      final ui.Image? old = _frames.remove(key);
      if (old != null) {
        _bytes -= old.width * old.height * 4;
        old.dispose();
      }
    }

    drop(page.offset);
    while (_frames.isNotEmpty &&
        (_bytes + cost > retainedBytes || _frames.length >= 8)) {
      drop(_frames.keys.first);
    }
    _frames[page.offset] = image.clone();
    _bytes += cost;
  }

  static Future<ui.Image> _decode(String encoded) async {
    final Uint8List bytes = base64Decode(encoded);
    final ui.Codec codec = await ui.instantiateImageCodec(bytes);
    try {
      return (await codec.getNextFrame()).image;
    } finally {
      codec.dispose();
    }
  }

  Future<ui.Image> _compose(
      Map<String, dynamic> data, List<ui.Offset> sources) async {
    final Object? patch = data['reuse'];
    if (patch == null) return _decode(data['png'] as String);
    if (patch
        case {
          'index': int index,
          'delta': [num dx, num dy],
          'strip': [num x, num y, num w, num h]
        }) {
      if (data['document'] != _document ||
          data['generation'] != _generation ||
          index < 0 ||
          index >= sources.length ||
          ![dx, dy, x, y, w, h]
              .every((num v) => v.isFinite && v == v.round()) ||
          (dx != 0 && dy != 0)) {
        throw const FormatException('视口复用参数无效');
      }
      final ui.Offset source = sources[index];
      final ui.Image previous = _frames[source]!;
      final double dpr = (data['dpr'] as num).toDouble();
      final List<dynamic> scroll = data['scroll'] as List<dynamic>;
      if ((source.dx - (scroll[0] as num)) * dpr != dx ||
          (source.dy - (scroll[1] as num)) * dpr != dy) {
        throw const FormatException('滚动量与复用源不匹配');
      }
      if (dx == 0 && dy == 0) return previous.clone();
      final int width = previous.width, height = previous.height;
      if (dx.abs() >= width ||
          dy.abs() >= height ||
          x != (dx < 0 ? width + dx : 0) ||
          y != (dy < 0 ? height + dy : 0) ||
          w != (dx == 0 ? width : dx.abs()) ||
          h != (dy == 0 ? height : dy.abs())) {
        throw const FormatException('视口补片越界');
      }
      final ui.Image stripe = await _decode(data['png'] as String);
      try {
        if (stripe.width != w || stripe.height != h)
          throw const FormatException('补片尺寸不符');
        final ui.PictureRecorder recorder = ui.PictureRecorder();
        final ui.Canvas canvas = ui.Canvas(recorder);
        final ui.Paint copy = ui.Paint()
          ..blendMode = ui.BlendMode.src
          ..filterQuality = ui.FilterQuality.none;
        canvas.drawImage(
            previous, ui.Offset(dx.toDouble(), dy.toDouble()), copy);
        canvas.drawImage(stripe, ui.Offset(x.toDouble(), y.toDouble()), copy);
        final ui.Picture picture = recorder.endRecording();
        try {
          return await picture.toImage(width, height);
        } finally {
          picture.dispose();
        }
      } finally {
        stripe.dispose();
      }
    }
    throw const FormatException('无法解析视口复用指令');
  }

  Future<FlRaster> _render(Map<String, dynamic> request,
          {void Function(FlRaster, Map<String, dynamic>)? validate}) =>
      _serial(() async {
        final List<ui.Offset> sources = [];
        if (request['op'] == 'scroll' &&
            request['version']['document'] == _document &&
            _generation != null) {
          sources.addAll(_frames.keys.toList().reversed);
          request['retained'] = {
            'generation': _generation,
            'offsets': [
              for (final ui.Offset p in sources) [p.dx, p.dy]
            ]
          };
        }
        final Map<String, dynamic> data = await _send(request);
        final ui.Image image = await _compose(data, sources);
        try {
          final FlRaster page =
              FlRaster.fromFrame(_readVersion(data), image, data);
          validate?.call(page, data);
          _remember(page, data['generation'] as int?);
          return page;
        } catch (_) {
          image.dispose();
          rethrow;
        }
      });

  /// 位图由调用者持有。应用只应在成功换帧后释放旧图。
  Future<FlRaster> load(String html, FlSettings view) =>
      _render({'op': 'load', 'html': html, 'view': view.toJson()});

  /// 脚本准备失败时用原文静态重排。脚本权限仍由宿主包决定。
  Future<({FlRaster page, FlDiagnostics diagnostics})> loadResilient(
      String html, FlSettings view,
      {bool scripts = false,
      String? frameDocument,
      List<String> scriptPreloads = const []}) async {
    late final FlDiagnostics diagnostics;
    final page = await _render({
      'op': 'load_resilient',
      'html': html,
      'view': view.toJson(),
      'scripts': scripts,
      if (frameDocument != null) 'frame_document': frameDocument,
      if (scriptPreloads.isNotEmpty)
        'script_preloads': List<String>.of(scriptPreloads),
    }, validate: (page, data) {
      if (page.version.revision != 0 ||
          page.timeline != null ||
          data.containsKey('action')) {
        throw const FormatException('无效的容错首帧');
      }
      diagnostics =
          FlDiagnostics.fromJson(data['diagnostics'], scripts: scripts);
    });
    return (page: page, diagnostics: diagnostics);
  }

  /// 仅可用于显式允许交互脚本的包会话。
  Future<FlRaster> loadInteractive(String html, FlSettings view,
          {String? frameDocument, List<String> scriptPreloads = const []}) =>
      _render({
        'op': 'load_interactive',
        if (frameDocument != null) 'frame_document': frameDocument,
        'html': html,
        'view': view.toJson(),
        if (scriptPreloads.isNotEmpty)
          'script_preloads': List<String>.of(scriptPreloads)
      });

  /// 加载后在 0 毫秒绘制首帧，后续由宿主的单调时钟驱动。
  Future<FlRaster> loadRealtime(String html, FlSettings view,
          {List<String> scriptPreloads = const []}) =>
      _render({
        'op': 'load_realtime',
        'html': html,
        'view': view.toJson(),
        if (scriptPreloads.isNotEmpty)
          'script_preloads': List<String>.of(scriptPreloads)
      }, validate: (page, data) {
        if (page.version.revision != 0 ||
            page.timeline?.elapsed != Duration.zero ||
            data.containsKey('action')) {
          throw const FormatException('实时首帧无效');
        }
      });

  /// 只推进当前文档。elapsed 从实时首帧开始累计，精确到毫秒。
  Future<FlRaster> tick(FlRaster current, Duration elapsed) {
    final clock = current.timeline;
    if (clock == null || elapsed.isNegative || elapsed < clock.elapsed) {
      throw ArgumentError('需要实时帧和单调时间');
    }
    final ms = elapsed.inMilliseconds;
    final version = current.version;
    final expected =
        version.revision + (ms == clock.elapsed.inMilliseconds ? 0 : 1);
    return _render(
        {'op': 'tick', 'version': _version(version), 'elapsed_ms': ms},
        validate: (page, data) {
      if (page.version.document != version.document ||
          page.version.revision != expected ||
          page.timeline?.elapsed.inMilliseconds != ms ||
          data.containsKey('action')) {
        throw const FormatException('实时帧版本或时间无效');
      }
    });
  }

  /// 只传真实用户点击在当前帧里的 CSS 坐标。
  Future<({FlRaster page, FlAction? action})> activate(
      FlVersion version, ui.Offset point) async {
    FlAction? action;
    final page = await _render({
      'op': 'activate',
      'version': _version(version),
      'x': point.dx,
      'y': point.dy
    }, validate: (page, data) {
      if (page.version.document != version.document ||
          page.version.revision != version.revision + 1) {
        throw const FormatException('动作回复已过期');
      }
      final raw = data['action'];
      if (raw == null) return;
      if (raw case {'kind': String kind, 'target': String target}) {
        if (target.isNotEmpty &&
            utf8.encode(target).length <= 4096 &&
            (kind == 'sound' || kind == 'entry' || kind == 'pycmd')) {
          action = (kind: FlActionKind.values.byName(kind), target: target);
          return;
        }
      }
      throw const FormatException('无效的宿主动作');
    });
    return (page: page, action: action);
  }

  /// 在当前帧内的表单控件提交最终值。宿主负责输入法预编辑，不将预编辑文本发给页面。
  Future<FlRaster> setValue(FlVersion v, ui.Offset point, String value) =>
      _render({
        'op': 'set_value',
        'version': _version(v),
        'x': point.dx,
        'y': point.dy,
        'value': value
      }, validate: (page, data) {
        if (page.version.document != v.document ||
            page.version.revision != v.revision + 1 ||
            data.containsKey('action')) {
          throw const FormatException('控件回复版本或动作无效');
        }
      });

  /// 脚本响应视口变化后一次发布结果。相同设置可保留原修订号。
  Future<FlRaster> reflow(FlVersion v, FlSettings view) =>
      _render({'op': 'reflow', 'version': _version(v), 'view': view.toJson()},
          validate: (page, data) {
        if (page.version.document != v.document ||
            (page.version.revision != v.revision &&
                page.version.revision != v.revision + 1) ||
            page.size != view.size ||
            page.dpr != view.dpr ||
            data.containsKey('action')) {
          throw const FormatException('重排回复的版本、视口或动作无效');
        }
      });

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
            data['caret']?['offset'] as int?,
            data['field'] as String?);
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
      _clear();
      await _transport.close();
    }
  }
}

class FlMark {
  const FlMark(this.overlay, this.matches, this.offset, [this.field]);
  final String? field;
  final FlOverlay overlay;
  final int matches;
  final int? offset;
}

/// 只发送精度和悬停能力。第一个为主指针，其他设备参与 any-pointer 和 any-hover。
enum FlPointer {
  fine('fine'),
  fineHover('fine_hover'),
  coarse('coarse'),
  coarseHover('coarse_hover');

  const FlPointer(this.wire);
  final String wire;
}

class FlSettings {
  const FlSettings(
      {this.size = const ui.Size(360, 640),
      this.dpr = 1,
      this.fontSize = 16,
      this.mode = 'horizontal-tb',
      this.theme = 'light',
      this.pointers = const []});
  final List<FlPointer> pointers;
  final ui.Size size;
  final double dpr, fontSize;
  final String mode, theme;
  Map<String, dynamic> toJson() => {
        'width': size.width,
        'height': size.height,
        'dpr': dpr,
        'font_size': fontSize,
        'writing_mode': mode,
        'theme': theme,
        if (pointers.isNotEmpty) 'pointers': [for (final p in pointers) p.wire]
      };
}
