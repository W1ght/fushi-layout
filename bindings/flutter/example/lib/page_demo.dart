import 'dart:async';
import 'package:flutter/material.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/spread.dart';

/// 原创静态章节，每个计数段只含汉字，标点和注音不参与学习单位计数。
const _paragraphs = [
  '夜里的小站只亮着一盏灯。候车室的玻璃上映着河岸的树影。风穿过半开的窗子，翻动桌上的旧时刻表。',
  '木门后传来轻轻的脚步声。值班员捧着一只青色茶杯，把一把忘在长椅上的雨伞收进失物柜。',
  '隔着两条铁轨，山脚的屋顶浮在雾里。远处有人推着自行车过桥，车灯在水面画了一道短短的弧线。',
  '雨停了。第一班车还在山的那一边。她低头写完最后一行地址，把信折好，放进外套的口袋。',
];
const _repeats = 5;
const _title = '河岸小站';
const _key = 'station/1';
final _units = _title.length +
    _repeats * _paragraphs.join().replaceAll(RegExp('[，。]'), '').length;
final _chapter =
    '''<!doctype html><html lang="zh-CN" data-fl-flow="neutral"><meta charset="utf-8">
<link rel="stylesheet" href="fonts.css"><style>
@page{margin:28px}body{margin:0;color:#25302c;background:#fffdf5;font-family:var(--fl-font-han-simplified);line-height:1.8}
h1{font-size:1.4em;color:#276650}p{margin:0 0 .75em;text-indent:2em}
</style><body><h1>$_title</h1>${_paragraphs.map((p) => '<p>$p</p>').join() * _repeats}</body></html>''';

class PageDemo extends StatefulWidget {
  const PageDemo({super.key, required this.connect});
  final Future<FlTransport> Function() connect;
  @override
  State<PageDemo> createState() => _PageDemoState();
}

typedef _Drag = ({FlPageLocation start, FlPageLocation? end});

class _PageDemoState extends State<PageDemo> {
  FlSession? session;
  FlSpread? spread;
  List<FlPagePick> picks = const [];
  bool vertical = false, paired = true, busy = false;
  String message = '';
  int epoch = 0;
  _Drag? pending;
  bool picking = false;
  FlChapterAnchor? bookmark;
  FlChapterAnchor? get current {
    final selected = picks.isEmpty ? null : picks.first.anchor;
    return selected ??
        spread?.first.first?.anchor ??
        spread?.second?.first?.anchor;
  }

  @override
  void initState() {
    super.initState();
    unawaited(showPage(0));
  }

  @override
  void dispose() {
    epoch++;
    pending = null;
    spread?.dispose();
    unawaited(session?.close());
    super.dispose();
  }

  Future<void> showPage(int index,
      {bool? direction, bool? pair, FlChapterAnchor? anchor}) async {
    if (busy) return;
    epoch++;
    pending = null;
    setState(() {
      busy = true;
      message = '';
      picks = const [];
    });
    final nextMode = direction ?? vertical;
    final nextPair = pair ?? paired;
    final settings = FlSettings(
        size: const Size(342, 476),
        fontSize: 18,
        dpr: 1.5,
        mode: nextMode ? 'vertical-rl' : 'horizontal-tb');
    try {
      if (session == null) {
        final s = FlSession(await widget.connect());
        if (!mounted) {
          await s.close();
          return;
        }
        session = s;
      }
      final s = session!;
      final old = spread;
      FlVersion version;
      if (old == null || nextMode != vertical) {
        final source = old == null
            ? await s.loadChapter(_chapter, settings,
                chapter: _key, units: _units)
            : await s.reflow(old.first.version, settings);
        version = source.version;
        source.image.dispose();
      } else {
        version = old.first.version;
      }
      if (anchor != null) {
        final p = await s.pageForAnchor(version, anchor);
        index = p.index;
        p.image.dispose();
      }
      final next = await FlSpread.open(s, version, index,
          paired: nextPair, reverse: nextMode);
      if (!mounted) {
        next.dispose();
        return;
      }
      setState(() {
        spread = next;
        vertical = nextMode;
        paired = nextPair;
      });
      old?.dispose();
    } catch (e) {
      if (mounted) {
        spread?.dispose();
        setState(() {
          spread = null;
          message = '排版失败，请重新加载';
        });
      }
    } finally {
      if (mounted)
        setState(() {
          busy = false;
        });
    }
  }

  void pick(FlPageLocation start, FlPageLocation? end) {
    pending = (start: start, end: end);
    if (!picking) unawaited(drain());
  }

  // 只保留最新拖动端点。翻页或重排后丢弃旧页的异步回复。
  Future<void> drain() async {
    picking = true;
    try {
      while (mounted && pending != null) {
        final job = pending!;
        pending = null;
        final token = epoch;
        final s = session!, book = spread!;
        final from = job.start, to = job.end;
        final results = <FlPagePick>[];
        try {
          final a = await s.pickPage(book.page(from.page), from.point);
          if (to == null || a.selection == null) {
            results.add(a);
            if (a.selection != null && book.second != null) {
              final other =
                  book.first.index == a.page ? book.second! : book.first;
              final projected = await s.projectPagePick(other, a);
              if (projected.selection!.rects.isNotEmpty) results.add(projected);
            }
          } else {
            final b =
                from == to ? a : await s.pickPage(book.page(to.page), to.point);
            if (b.selection == null || a.selection!.ruby != b.selection!.ruby)
              continue;
            for (final page in [
              book.first,
              if (book.second != null) book.second!
            ]) {
              results.add(await s.selectPages(page, a, b));
            }
          }
          if (mounted && token == epoch && pending == null) {
            setState(() {
              picks = results;
              message = results.first.selection?.text ?? '';
            });
          }
        } catch (e) {
          if (mounted && token == epoch && pending == null)
            setState(() {
              picks = const [];
              message = '当前选区不可用';
            });
        }
      }
    } finally {
      picking = false;
    }
  }

  @override
  Widget build(BuildContext context) {
    final book = spread;
    final locked = busy || book == null;
    final prev = book?.previous, next = book?.next;
    return Scaffold(
        backgroundColor: const Color(0xffe2e7e2),
        appBar: AppBar(title: const Text('原生分页')),
        body: SafeArea(
            child: Column(children: [
          Wrap(alignment: WrapAlignment.center, children: [
            TextButton(
                onPressed: locked
                    ? null
                    : () => showPage(0, direction: !vertical, anchor: current),
                child: Text(vertical ? '切到横排' : '切到竖排')),
            TextButton(
                onPressed: locked
                    ? null
                    : () => showPage(book.first.index,
                        pair: !paired, anchor: current),
                child: Text(paired ? '单页' : '对开')),
            TextButton(
                onPressed: locked || current == null
                    ? null
                    : () => setState(() {
                          bookmark = current;
                          message = '已保存本次会话书签';
                        }),
                child: const Text('存书签')),
            TextButton(
                onPressed: locked || bookmark == null
                    ? null
                    : () => showPage(0, anchor: bookmark),
                child: const Text('回书签')),
          ]),
          Expanded(
              child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 16),
                  child: book == null
                      ? Center(
                          child: busy
                              ? const CircularProgressIndicator()
                              : TextButton(
                                  onPressed: () => showPage(0),
                                  child: const Text('重新加载')))
                      : IgnorePointer(
                          ignoring: busy,
                          child: FlSpreadView(
                              spread: book,
                              picks: picks,
                              onPick: pick,
                              onTurn: (n) => showPage(n))))),
          Padding(
              padding: const EdgeInsets.fromLTRB(16, 10, 16, 0),
              child: Text(message.isEmpty ? '点按选句 · 长按拖选 · 左右滑动翻页' : message,
                  maxLines: 2, overflow: TextOverflow.ellipsis)),
          Row(mainAxisAlignment: MainAxisAlignment.center, children: [
            TextButton(
                onPressed: busy || prev == null ? null : () => showPage(prev),
                child: const Text('上一屏')),
            if (book != null)
              Text(
                  '${book.first.index + 1}${book.second == null ? "" : "–${book.second!.index + 1}"} / ${book.first.pages}'),
            TextButton(
                onPressed: busy || next == null ? null : () => showPage(next),
                child: const Text('下一屏')),
          ])
        ])));
  }
}
