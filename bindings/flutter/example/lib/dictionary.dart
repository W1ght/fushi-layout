import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';

import 'preview_transport.dart';
import 'practice.dart';

/// 仅用于随包的原创 MDX 词条和练习卡。脚本拿不到主机路径或文件句柄。
class DictionaryPage extends StatefulWidget {
  const DictionaryPage(
      {super.key,
      this.executable,
      this.fonts,
      this.source,
      this.onAction,
      this.practice = false});
  final bool practice;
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
  String answer = '';
  static const view = FlSettings(size: Size(410, 580), dpr: 2);
  final editor = TextEditingController();
  Offset? pendingScroll;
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
      final source = widget.practice
          ? practiceFront
          : await File(widget.source ?? '$base/styled-entry.html')
              .readAsString();
      if (!mounted) return;
      final host = FlSession(await PreviewTransport.start(
          executable: widget.executable,
          read: read,
          interactive: true,
          cardDemo: widget.practice));
      if (!mounted) {
        await host.close();
        return;
      }
      session = host;
      final next = await host.loadInteractive(
          source.replaceFirst('../../../fonts/fonts.css', 'fonts.css'), view);
      if (!mounted) {
        next.image.dispose();
        return;
      }
      setState(() {
        page = next;
        busy = false;
        status = widget.practice ? '点按输入框，提交读音后显示答案' : '点按 CN 切换译文，或点按词条和发音链接';
      });
    } catch (_) {
      if (mounted)
        setState(() {
          status = '加载失败，请检查示例文件、字体和预览进程';
          busy = false;
        });
    }
  }

  void _replace(FlRaster next, String message) {
    if (!mounted) {
      next.image.dispose();
      return;
    }
    final old = page;
    setState(() {
      page = next;
      status = message;
    });
    if (old != null)
      WidgetsBinding.instance.addPostFrameCallback((_) {
        old.image.dispose();
      });
  }

  void _wheel(FlVersion version, Offset delta) {
    final current = page;
    if (current == null ||
        current.version != version ||
        session == null ||
        busy && pendingScroll == null) return;
    final base = pendingScroll ?? current.offset;
    pendingScroll = Offset(
        base.dx,
        (base.dy + delta.dy)
            .clamp(current.limits.top, current.limits.bottom)
            .toDouble());
    if (!busy) unawaited(_drain());
  }

  Future<void> _drain() async {
    busy = true;
    try {
      while (mounted && pendingScroll != null) {
        final target = pendingScroll!;
        final current = page!;
        if (current.offset == target) break;
        final next = await session!.scrollTo(current.version, target);
        _replace(next, '已滚动 ${next.offset.dy.round()} px');
        if (pendingScroll == target) break;
      }
    } catch (_) {
      if (mounted)
        setState(() {
          status = '滚动未完成';
        });
    } finally {
      pendingScroll = null;
      busy = false;
    }
  }

  Future<String?> _readAnswer() async {
    editor.text = answer;
    return showDialog<String>(
        context: context,
        builder: (context) => AlertDialog(
              title: const Text('输入读音'),
              content: TextField(
                  controller: editor,
                  autofocus: true,
                  onSubmitted: (v) => Navigator.pop(context, v)),
              actions: [
                TextButton(
                    onPressed: () => Navigator.pop(context),
                    child: const Text('取消')),
                FilledButton(
                    onPressed: () => Navigator.pop(context, editor.text),
                    child: const Text('提交')),
              ],
            ));
  }

  Future<void> _tap(FlVersion version, Offset point) async {
    final host = session, previous = page;
    if (busy || host == null || previous == null || previous.version != version)
      return;
    setState(() {
      busy = true;
    });
    try {
      if (widget.practice) {
        final hit = await host.hit(version, point);
        if (!mounted) return;
        if (hit.field == 'text') {
          final value = await _readAnswer();
          if (!mounted || value == null) return;
          final edited = await host.setValue(version, point, value);
          answer = value;
          _replace(edited, '读音已提交');
          return;
        }
      }
      final next = await host.activate(version, point);
      if (!mounted) {
        next.page.image.dispose();
        return;
      }
      final action = next.action;
      if (widget.practice &&
          action?.kind == FlActionKind.pycmd &&
          action?.target == 'showAnswer') {
        next.page.image.dispose();
        final back = await host.loadInteractive(practiceBack, view);
        _replace(
            back,
            answer.trim().isEmpty
                ? '已显示答案'
                : answer.trim() == 'はる'
                    ? '回答正确'
                    : '再试一次，读音是 はる');
        if (mounted) widget.onAction?.call(action!);
        return;
      }
      final message = switch (action) {
        (kind: FlActionKind.entry, target: 'lamp') => '宿主收到跳转请求 · lamp',
        (kind: FlActionKind.sound, target: 'lantern_uk.mp3') =>
          '宿主收到发音请求 · 示例未附录音',
        null => '已更新词条',
        _ => '已拒绝未知目标',
      };
      _replace(next.page, message);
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
    editor.dispose();
    page?.image.dispose();
    final host = session;
    if (host != null) unawaited(host.close().catchError((Object _) {}));
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final current = page;
    return Scaffold(
      appBar: AppBar(title: Text(widget.practice ? '练习卡' : '词典交互预览')),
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
                child: FlView(
                    raster: current,
                    onTap: _tap,
                    onScroll: widget.practice ? _wheel : null))
          else if (busy)
            const CircularProgressIndicator(),
        ])),
      )),
    );
  }
}
