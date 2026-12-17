import 'dart:convert';
import 'dart:async';
import 'package:flutter/material.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/realtime.dart';
import 'package:fushi_layout/session.dart';
import 'preview_transport.dart';

/// 图形、定时器和过渡全部由文档驱动。Flutter 只显示宿主返回的帧。
String _art(String content) {
  final svg =
      '<svg xmlns="http://www.w3.org/2000/svg" width="400" height="240" viewBox="0 0 400 240">$content</svg>';
  return 'data:image/svg+xml;base64,${base64Encode(utf8.encode(svg))}';
}

final _stars = _art('''
<g fill="#fff6dd"><circle cx="37" cy="48" r="1"/><circle cx="133" cy="29" r="1.2"/>
<circle cx="106" cy="76" r=".7"/><circle cx="345" cy="45" r="1.3"/>
<circle cx="246" cy="55" r="1"/><circle cx="154" cy="109" r="1"/>
<circle cx="203" cy="70" r="1.3"/><circle cx="315" cy="98" r=".8"/>
<path d="M285 23l1 5 5 1-5 1-1 5-1-5-5-1 5-1Z"/></g>''');

final _land = _art('''
<path fill="#60799a" d="M0 110L35 77 65 106 89 87 134 124 152 115 210 159 254 133 271 137 331 80 370 109 400 96V174H0Z"/>
<path fill="#e3d2c4" d="M15 96L35 77 55 97 38 89 35 94 31 86ZM303 107L331 80 358 101 336 93 328 100 328 92Z"/>
<path fill="#365773" d="M0 105Q64 119 112 153L174 169H0ZM400 109L355 123 287 152 224 169H400Z"/>
<path fill="#1b425a" d="M0 142L28 146 53 151 111 167H0ZM400 147L326 158 280 167H400Z"/>
<g fill="none" stroke="#d5f0ed" stroke-linecap="round" opacity=".55">
<path d="M68 176h26m10 0h6m-78 8h31m54 1h29m154-9h58m-32 9h38m-92 12h18m-136 9h16m123 10h31m-102 12h21m-136-7h39M83 194h32"/></g>''');

final _shore = _art('''
<path fill="#113547" d="M0 170Q45 193 86 198L133 210 84 212 102 218 20 222 0 227ZM400 182Q367 207 313 210L255 229 337 226 277 240H400Z"/>
<defs><path id="pine" d="M0 0L-7 20H-4L-12 33H-7L-16 50H-2V62H2V50H16L7 33H12L4 20H7Z"/></defs>
<g fill="#113547"><use href="#pine" x="18" y="125"/><use href="#pine" transform="translate(40 145) scale(.8)"/>
<use href="#pine" transform="translate(55 164) scale(.6)"/><use href="#pine" x="388" y="135"/>
<use href="#pine" transform="translate(360 164) scale(.7)"/></g>''');

final _light = _art('''
<g fill="none" stroke-linecap="round" stroke="#ffe093" stroke-width="2">
<path d="M182 169h39m-44 4h48m-54 5h24m6 0h30m-44 5h25m-31 6h41m-27 7h13m-19 8h24m-18 8h10m-14 12h19"/></g>''');

final sunrise = '''<!doctype html><style>
body{margin:0;overflow:hidden}
div,img{position:absolute;top:0;left:0}
#sky{width:400px;height:240px;background:linear-gradient(#142343,#795a84)}
#day{width:400px;height:240px;background:linear-gradient(#e8837e,#ffe3aa 68%);opacity:0;transition:opacity 2400ms linear}
#stars{transition:opacity 1400ms linear}
#sky.light #stars{opacity:0}
#sky.light #day{opacity:1}
#sun{left:162px;top:168px;width:76px;height:76px;border-radius:50%;background:#fff5c0;
box-shadow:0 0 0 9px #fff3bd33,0 0 0 22px #fff3bd18;transition:top 2400ms ease-in-out}
#sky.light #sun{top:54px}
#cloud{left:6px;top:61px;width:100px;height:5px;background:#ffffff59;border-radius:6px;
box-shadow:28px -8px 0 -1px #ffffff4d,-24px 6px 0 -1px #ffffff35;animation:drift 3000ms linear forwards}
@keyframes drift{from{left:6px}to{left:76px}}
#water{top:166px;width:400px;height:74px;background-color:#1a405b;
transition:background-color 2400ms linear}
#sky.light #water{background-color:#43899b}
#light{opacity:0;transition:opacity 1400ms linear 1000ms}
#sky.light #light{opacity:1}
</style><div id="sky"><div id="day"></div><img id="stars" src="$_stars">
<div id="sun"></div><div id="cloud"></div><div id="water"></div>
<img src="$_land"><img id="light" src="$_light"><img src="$_shore"></div>
<script>
setTimeout(()=>document.getElementById('sky').classList.add('light'),600);
</script>''';

class TimeDemo extends StatefulWidget {
  const TimeDemo({super.key, this.executable});
  final String? executable;
  @override
  State<TimeDemo> createState() => _TimeDemoState();
}

class _TimeDemoState extends State<TimeDemo>
    with SingleTickerProviderStateMixin {
  FlPlayback? clock;
  bool failed = false;
  @override
  void initState() {
    super.initState();
    unawaited(_open());
  }

  Future<void> _open() async {
    try {
      final session = FlSession(
          await PreviewTransport.start(
              executable: widget.executable,
              interactive: true,
              read: (_, __, ___) async => null),
          retainedBytes: 0);
      if (!mounted) {
        await session.close();
        return;
      }
      clock = FlPlayback(session, this)..addListener(_changed);
      _restart();
    } catch (_) {
      if (mounted)
        setState(() {
          failed = true;
        });
    }
  }

  void _changed() {
    if (mounted) setState(() {});
  }

  void _restart() =>
      unawaited(clock!.load(sunrise, const FlSettings(size: Size(400, 240))));
  @override
  void dispose() {
    clock?.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final c = clock;
    final frame = c?.frame;
    final ms = frame?.timeline?.elapsed.inMilliseconds ?? 0;
    final error = failed || (c?.failed ?? false);
    return Scaffold(
        appBar: AppBar(title: const Text('日出 · 实时时钟')),
        body: SafeArea(
            child: Center(
                child: SingleChildScrollView(
                    padding: const EdgeInsets.all(18),
                    child: Column(mainAxisSize: MainAxisSize.min, children: [
                      if (frame != null)
                        ClipRRect(
                            borderRadius: BorderRadius.circular(14),
                            child: FittedBox(
                                fit: BoxFit.scaleDown,
                                child: SizedBox(
                                    width: 400,
                                    height: 240,
                                    child: FlView(raster: frame))))
                      else if (!error)
                        const CircularProgressIndicator(),
                      const SizedBox(height: 20),
                      Text(error
                          ? '实时帧加载失败'
                          : c == null || c.loading
                              ? '加载中…'
                              : '$ms ms · ${c.finished ? "已结束" : !c.playing ? "已暂停" : ms < 600 ? "等待定时器" : "日出过渡"}'),
                      const SizedBox(height: 8),
                      const Text('云层从首帧开始移动。600 毫秒后，页面脚本触发日出。',
                          textAlign: TextAlign.center),
                      const SizedBox(height: 18),
                      Wrap(spacing: 12, children: [
                        FilledButton(
                            onPressed:
                                c == null || c.loading || c.finished || error
                                    ? null
                                    : c.playing
                                        ? c.pause
                                        : c.resume,
                            child: Text(c?.playing == true ? '暂停' : '继续')),
                        OutlinedButton(
                            onPressed: c == null || c.loading ? null : _restart,
                            child: const Text('重播')),
                      ]),
                    ])))));
  }
}
