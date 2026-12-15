import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';

import 'preview_transport.dart';

/// 仅用于随包的原创 MDX 词条。脚本拿不到主机路径或文件句柄。
class DictionaryPage extends StatefulWidget {
  const DictionaryPage(
      {super.key, this.executable, this.fonts, this.source, this.onAction});
  final String? executable, fonts, source;
  final ValueChanged<FlAction>? onAction;
  @override
  State<DictionaryPage> createState() => _DictionaryPageState();
}

class _DictionaryPageState extends State<DictionaryPage> {
  FlSession? session;
  FlRaster? page;
  String status = '正在加载词条…';
  bool busy = true;
  @override
  void initState() {
    super.initState();
    unawaited(_load());
  }

  Future<void> _load() async {
    final base = File(Platform.resolvedExecutable).parent.path;
    final fontDir = widget.fonts ?? '$base/fonts';
    final entries = <String, Uint8List>{};
    Future<Uint8List?> read(String kind, String key, int limit) async {
      if (!(kind == 'stylesheet' && key == 'fonts.css') &&
          !(kind == 'font' &&
              const {'files/NotoSerif.ttf', 'files/NotoSansSC.ttf'}
                  .contains(key))) return null;
      final file = File('$fontDir/$key');
      if (await file.length() > limit) return null;
      return entries[key] ??= await file.readAsBytes();
    }

    try {
      final source =
          await File(widget.source ?? '$base/styled-entry.html').readAsString();
      if (!mounted) return;
      final host = FlSession(await PreviewTransport.start(
          executable: widget.executable, read: read, interactive: true));
      if (!mounted) {
        await host.close();
        return;
      }
      session = host;
      final next = await host.loadInteractive(
          source.replaceFirst('../../../fonts/fonts.css', 'fonts.css'),
          const FlSettings(size: Size(410, 580), dpr: 2));
      if (!mounted) {
        next.image.dispose();
        return;
      }
      setState(() {
        page = next;
        busy = false;
        status = '点按 CN 切换译文，或点按词条和发音链接';
      });
    } catch (_) {
      if (mounted)
        setState(() {
          status = '加载失败，请检查示例文件、字体和预览进程';
          busy = false;
        });
    }
  }

  Future<void> _tap(FlVersion version, Offset point) async {
    final host = session, previous = page;
    if (busy || host == null || previous == null || previous.version != version)
      return;
    setState(() {
      busy = true;
    });
    try {
      final next = await host.activate(version, point);
      if (!mounted) {
        next.page.image.dispose();
        return;
      }
      final action = next.action;
      final message = switch (action) {
        (kind: FlActionKind.entry, target: 'lamp') => '宿主收到跳转请求 · lamp',
        (kind: FlActionKind.sound, target: 'lantern_uk.mp3') =>
          '宿主收到发音请求 · 示例未附录音',
        null => '已更新词条',
        _ => '已拒绝未知目标',
      };
      setState(() {
        page = next.page;
        status = message;
      });
      WidgetsBinding.instance.addPostFrameCallback((_) {
        previous.image.dispose();
      });
      if (action != null &&
          ((action.kind == FlActionKind.entry && action.target == 'lamp') ||
              (action.kind == FlActionKind.sound &&
                  action.target == 'lantern_uk.mp3')))
        widget.onAction?.call(action);
    } catch (_) {
      if (mounted)
        setState(() {
          status = '未能激活此位置';
        });
    } finally {
      if (mounted)
        setState(() {
          busy = false;
        });
    }
  }

  @override
  void dispose() {
    page?.image.dispose();
    final host = session;
    if (host != null) unawaited(host.close().catchError((Object _) {}));
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final current = page;
    return Scaffold(
      appBar: AppBar(title: const Text('词典交互预览')),
      body: SafeArea(
          child: SingleChildScrollView(
        padding: const EdgeInsets.all(16),
        child: Center(
            child: Column(children: [
          Text(status, style: Theme.of(context).textTheme.bodyMedium),
          const SizedBox(height: 12),
          if (current != null)
            SizedBox(
                width: 410,
                height: 580,
                child: FlView(raster: current, onTap: _tap))
          else if (busy)
            const CircularProgressIndicator(),
        ])),
      )),
    );
  }
}
