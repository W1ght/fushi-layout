import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;
import 'package:fl_view_example/live.dart';
import 'package:fl_view_example/preview_transport.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('重排直接发布脚本响应后的帧，重复视图不再通知，实时计时延续', () async {
    final base = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$base/target/release/examples/fl_view_host${Platform.isWindows ? '.exe' : ''}';
    final fonts =
        Platform.environment['FL_TEST_FONTS'] ?? '$base/conformance/fonts';
    final session = FlSession(await PreviewTransport.start(
        executable: exe,
        interactive: true,
        read: (kind, key, limit) async {
          if (kind != 'font' || key != 'face.ttf') return null;
          return File('$fonts/files/NotoSerif.ttf').readAsBytes();
        }));
    addTearDown(session.close);
    const html =
        '''<!doctype html><style>@font-face{font-family:A;src:url(face.ttf)}
      body{font:14px A;margin:0}#box{width:50%}</style>
      <body><div id="box">ready</div><script>
      const box=document.getElementById("box"),wide=matchMedia("(min-width: 350px)");
      onresize=()=>{box.textContent="width "+box.offsetWidth;setTimeout(()=>box.textContent+=" done",25)};
      wide.onchange=e=>{box.textContent+=e.matches?" wide":" narrow";location.href="entry://denied"};
      </script>''';
    const small = FlSettings(size: ui.Size(300, 200));
    const large = FlSettings(size: ui.Size(400, 200), dpr: 2);
    final first = await session.loadRealtime(html, small);
    addTearDown(first.image.dispose);
    final next = await session.reflow(first.version, large);
    addTearDown(next.image.dispose);
    expect(next.semantics.single.label, 'width 200 wide');
    expect(next.timeline?.next, const Duration(milliseconds: 25));
    expect(next.image.width, 800);
    await expectLater(session.reflow(first.version, small), throwsStateError);
    final same = await session.reflow(next.version, large);
    addTearDown(same.image.dispose);
    expect(same.version, next.version);
    expect(same.timeline, next.timeline);
    final after = await session.tick(same, const Duration(milliseconds: 25));
    addTearDown(after.image.dispose);
    expect(after.semantics.single.label, 'width 200 wide done');
    final back = await session.reflow(after.version, small);
    addTearDown(back.image.dispose);
    expect(back.semantics.single.label, 'width 150 narrow');
    expect(back.timeline?.elapsed, const Duration(milliseconds: 25));
  });

  test('遮罩不抢点击，禁止点选的正文仍可查找', () async {
    final base = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$base/target/release/examples/fl_view_host${Platform.isWindows ? '.exe' : ''}';
    final fonts =
        Platform.environment['FL_TEST_FONTS'] ?? '$base/conformance/fonts';
    final host = FlSession(await PreviewTransport.start(
        executable: exe,
        interactive: true,
        read: (kind, key, limit) async {
          if (kind != 'font' || key != 'face.ttf') return null;
          return File('$fonts/files/NotoSerif.ttf').readAsBytes();
        }));
    addTearDown(host.close);
    const html = '''<!doctype html><style>
      @font-face{font-family:Face;src:url(face.ttf)}
      body{margin:0;font:18px/30px Face;user-select:none}
      p{margin:0}#yes{-webkit-user-select:text}
      #cover{position:absolute;top:0;left:0;width:200px;height:140px;pointer-events:none;background:#bbb2}
      </style><body><p>Locked</p><p id="yes">Allowed</p><a href="entry://word">Entry</a><div id="cover"></div>''';
    final page = await host.loadInteractive(
        html, const FlSettings(size: ui.Size(240, 160)));
    addTearDown(page.image.dispose);
    ui.Offset center(String label) =>
        page.semantics.firstWhere((s) => s.label == label).bounds.center;
    expect((await host.hit(page.version, center('Locked'))).matches, 0);
    expect((await host.search(page.version, 'Locked')).matches, 1);
    expect((await host.hit(page.version, center('Allowed'))).matches, 1);
    final clicked = await host.activate(page.version, center('Entry'));
    addTearDown(clicked.page.image.dispose);
    expect(clicked.action, (kind: FlActionKind.entry, target: 'word'));
    const view = FlSettings(size: ui.Size(240, 160));
    const broken = '''$html<link rel="stylesheet" href="missing.css">
      <script src="https://example.invalid/no.js"></script>
      <script>document.getElementById("yes").textContent="partial";throw Error("private")</script>''';
    final loaded = await host.loadResilient(broken, view, scripts: true);
    addTearDown(loaded.page.image.dispose);
    expect(loaded.diagnostics.staticFallback, isTrue);
    expect(loaded.diagnostics.scriptErrors, greaterThan(0));
    expect(loaded.diagnostics.permissionDenied, greaterThan(0));
    expect(loaded.diagnostics.resourceErrors, greaterThan(0));
    expect(
        loaded.page.semantics.any((node) => node.label == 'Allowed'), isTrue);
    final plain = await host.loadResilient(broken, view);
    addTearDown(plain.page.image.dispose);
    expect(plain.diagnostics.scriptErrors, isNull);
    expect(plain.diagnostics.staticFallback, isFalse);
  });
  test('交互页面按最后一次提交更新输入和视口，拒绝旧事件', () async {
    final base = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$base/target/release/examples/fl_view_host${Platform.isWindows ? '.exe' : ''}';
    final fonts =
        Platform.environment['FL_TEST_FONTS'] ?? '$base/conformance/fonts';
    final session = FlSession(await PreviewTransport.start(
        executable: exe,
        interactive: true,
        read: (kind, key, limit) async {
          if (kind != 'font' || key != 'font.ttf') return null;
          return File('$fonts/files/NotoSansJP.ttf').readAsBytes();
        }));
    addTearDown(session.close);
    const html = '''<!doctype html><style>
    @font-face{font-family:A;src:url(font.ttf)}
    body{height:1000px;margin:0;font-family:A}
    input{display:block;height:36px;font-family:A}
    </style><body><input id="a"><div id="log"></div>
    <script>
      const a=document.getElementById("a"),log=document.getElementById("log");
      a.oninput=()=>log.textContent="输入"+a.value;
      a.onchange=()=>{log.textContent+="完成";location.href="entry://denied"};
      window.addEventListener("scroll",()=>log.textContent="位置"+window.scrollY);
    </script>''';
    final start = await session.loadInteractive(
        html, const FlSettings(size: ui.Size(360, 240)));
    addTearDown(start.image.dispose);
    const point = ui.Offset(12, 14);
    final changed = await session.setValue(start.version, point, "春の朝");
    addTearDown(changed.image.dispose);
    expect((await session.search(changed.version, '输入春の朝完成')).matches, 1);
    await expectLater(
        session.setValue(start.version, point, 'stale'), throwsStateError);
    final moved =
        await session.scrollTo(changed.version, const ui.Offset(0, 24));
    addTearDown(moved.image.dispose);
    expect(moved.offset, const ui.Offset(0, 24));
    expect((await session.search(moved.version, '位置24')).matches, 1);
    final back = await session.scrollTo(moved.version, ui.Offset.zero);
    addTearDown(back.image.dispose);
    expect(back.offset, ui.Offset.zero);
    expect((await session.search(back.version, '位置0')).matches, 1);
  });

  test('交互词条超限后保留旧帧，隔离文件、网络与过期点击', () async {
    final base = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$base/target/release/examples/fl_view_host${Platform.isWindows ? '.exe' : ''}';
    final reads = <String>[];
    final session = FlSession(await PreviewTransport.start(
        executable: exe,
        interactive: true,
        read: (kind, key, limit) async {
          reads.add(kind);
          return null;
        }));
    addTearDown(session.close);
    const settings = FlSettings(size: ui.Size(120, 120));
    const html =
        '<!doctype html><body style="margin:0"><div id="a" style="background:red;width:60px;height:60px"></div>'
        '<script>if(typeof fetch!=="undefined"||typeof XMLHttpRequest!=="undefined"||typeof WebSocket!=="undefined"||typeof require!=="undefined")throw Error();'
        'document.getElementById("a").onclick=()=>new Audio("sound://ok").play()</script>';
    final initial = await session.loadInteractive(html, settings);
    addTearDown(initial.image.dispose);
    for (final invalid in [
      '<script src="../outside.js"></script>',
      '<script src="file:///outside.js"></script>',
      '<script src="https://example.org/test.js"></script>',
      '<script>for(;;){}</script>',
      '<script>new ArrayBuffer(80*1024*1024)</script>',
      '<script>function recurse(){return 1+recurse()}recurse()</script>',
    ]) {
      await expectLater(
          session.loadInteractive(invalid, settings), throwsStateError);
    }
    expect(reads, isEmpty);
    const pos = ui.Offset(18, 18);
    final next = await session.activate(initial.version, pos);
    addTearDown(next.page.image.dispose);
    expect(next.action, (kind: FlActionKind.sound, target: 'ok'));
    expect(next.page.version.revision, 1);
    await expectLater(session.activate(initial.version, pos), throwsStateError);
    final ok = await session.loadInteractive(html, settings);
    addTearDown(ok.image.dispose);
    expect(ok.version.document, isNot(next.page.version.document));
  });

  test('包响应区分缺失与空文件，截断和超限时拒绝继续解析', () async {
    final String base = Directory.current.parent.parent.parent.path;
    final String suffix = Platform.isWindows ? '.exe' : '';
    final String exe = Platform.environment['FL_TEST_EXE'] ??
        '$base/target/release/examples/fl_view_host$suffix';
    final line = jsonEncode({
      'protocol': 1,
      'request': {
        'op': 'load',
        'html': "<link rel=stylesheet href='book.css'>",
        'view': const FlSettings(size: ui.Size(64, 96)).toJson(),
      }
    });
    for (final (int length, String data, int expected) in [
      (0, '', 0),
      (0xffffffff, '', 0),
      (1, '', 2),
      (16777217, '', 2),
      (4, '\n{}\n', 0)
    ]) {
      final child = await Process.start(exe, ['--package']);
      final replies = child.stdout
          .transform(utf8.decoder)
          .transform(const LineSplitter())
          .toList();
      final errors = child.stderr.drain<void>();
      child.stdin.writeln(line);
      child.stdin.add((ByteData(4)..setUint32(0, length, Endian.little))
          .buffer
          .asUint8List());
      child.stdin.add(utf8.encode(data));
      await child.stdin.close();
      expect(
          await child.exitCode.timeout(const Duration(seconds: 10),
              onTimeout: () {
            child.kill();
            return -1;
          }),
          expected);
      await errors;
      final frames = await replies;
      expect(frames.length, expected == 0 ? 2 : 1);
      expect(jsonDecode(frames.first)['resource'],
          {'kind': 'stylesheet', 'limit': 16777216, 'key': 'book.css'});
      if (expected == 0) expect(jsonDecode(frames.last)['png'], isNotEmpty);
    }
  });
  test('桌面进程从 Dart 包逐个取资源，与文件模式逐像素一致', () async {
    final String base = Directory.current.parent.parent.parent.path;
    final String suffix = Platform.isWindows ? '.exe' : '';
    final String exe = Platform.environment['FL_TEST_EXE'] ??
        '$base/target/release/examples/fl_view_host$suffix';
    final String fonts =
        Platform.environment['FL_TEST_FONTS'] ?? '$base/conformance/fonts';
    final Directory root = await Directory.systemTemp.createTemp('fl_assets_');
    addTearDown(() => root.delete(recursive: true));
    final Map<String, Uint8List> entries = {
      'styles/main.css': utf8.encode(
          '@font-face{font-family:X;src:url(../font.ttf)} body{font-family:X}'),
      'font.ttf': await File('$fonts/files/NotoSerif.ttf').readAsBytes(),
      '絵 a.svg': utf8.encode(
          '<svg xmlns="http://www.w3.org/2000/svg" width="35" height="35"><rect width="35" height="35" fill="red"/></svg>'),
    };
    for (final entry in entries.entries) {
      final file = File('${root.path}/${entry.key}');
      await file.parent.create(recursive: true);
      await file.writeAsBytes(entry.value);
    }
    final List<String> calls = [];
    final package = FlSession(await PreviewTransport.start(
        executable: exe,
        read: (kind, key, limit) async {
          calls.add('$kind/$key');
          expect(entries[key]?.length ?? 0, lessThanOrEqualTo(limit));
          return entries[key];
        }));
    addTearDown(package.close);
    final disk = FlSession(
        await PreviewTransport.start(executable: exe, resourceRoot: root.path));
    addTearDown(disk.close);
    const html =
        '<!doctype html><link rel="stylesheet" href="missing.css"><link rel="stylesheet" href="styles/main.css"><body>Hello<img src="絵%20a.svg"><img src="../denied.svg">';
    const settings = FlSettings(size: ui.Size(200, 140));
    final a = await package.load(html, settings);
    addTearDown(a.image.dispose);
    final b = await disk.load(html, settings);
    addTearDown(b.image.dispose);
    Future<Uint8List> pixels(FlRaster page) async =>
        (await page.image.toByteData())!.buffer.asUint8List();
    expect(await pixels(a), orderedEquals(await pixels(b)));
    expect(
        calls,
        containsAll([
          'stylesheet/missing.css',
          'stylesheet/styles/main.css',
          'font/font.ttf',
          'image/絵 a.svg'
        ]));
    expect(calls.any((s) => s.contains('denied')), isFalse);
    entries.remove('絵 a.svg');
    final c = await package.load(html, settings);
    addTearDown(c.image.dispose);
    expect(await pixels(c), isNot(orderedEquals(await pixels(b))));
  });
  test('启动真实 Rust 会话，更新正文、方向和字号，校验点击、搜索及旧版本拒绝', () async {
    final String base = Directory.current.parent.parent.parent.path;
    final String suffix = Platform.isWindows ? '.exe' : '';
    final FlSession session = FlSession(await PreviewTransport.start(
        executable: Platform.environment['FL_TEST_EXE'] ??
            '$base/target/release/examples/fl_view_host$suffix',
        resourceRoot: Platform.environment['FL_TEST_FONTS'] ??
            '$base/conformance/fonts'));
    addTearDown(session.close);
    const FlSettings settings =
        FlSettings(size: ui.Size(440, 620), dpr: 2, fontSize: 18);
    final FlRaster initial =
        await session.load(buildDocument(sample), settings);
    addTearDown(initial.image.dispose);
    expect(initial.image.width, 880);
    expect(initial.image.height, 1240);
    final String body =
        initial.semantics.map((FlReadingNode n) => n.label).join();
    expect(body, contains('東京'));
    expect(body, isNot(contains('とうきょう')));
    final FlMark matches = await session.search(initial.version, '東京');
    expect(matches.matches, 2);
    final FlMark first = await session.hit(initial.version,
        initial.semantics.first.bounds.topLeft + const ui.Offset(3, 5));
    expect(first.matches, 1);
    final FlRaster vertical = await session.reflow(
        initial.version,
        const FlSettings(
            size: ui.Size(440, 620),
            dpr: 2,
            mode: 'vertical-rl',
            fontSize: 26,
            theme: 'dark'));
    addTearDown(vertical.image.dispose);
    expect(vertical.version.document, initial.version.document);
    expect(vertical.version.revision, initial.version.revision + 1);
    expect(
        vertical.semantics.first.bounds, isNot(initial.semantics.first.bounds));
    final ByteData? before = await initial.image.toByteData();
    final ByteData? after = await vertical.image.toByteData();
    expect(before!.getUint8(0), greaterThan(200));
    expect(after!.getUint8(0), lessThan(60));
    await expectLater(session.search(initial.version, '東京'), throwsStateError);
    final FlRaster edited =
        await session.load(buildDocument('你好。\n新しい本文。'), settings);
    addTearDown(edited.image.dispose);
    expect(edited.version.document, isNot(vertical.version.document));
    expect((await session.search(edited.version, '東京')).matches, 0);
    expect((await session.search(edited.version, '本文')).matches, 1);
    for (final String mode in ['horizontal-tb', 'vertical-rl']) {
      final FlRaster beginning = await session.load(buildDocument('第十章。' * 70),
          FlSettings(size: const ui.Size(220, 260), mode: mode));
      addTearDown(beginning.image.dispose);
      final bool verticalMode = mode == 'vertical-rl';
      final ui.Offset end = verticalMode
          ? ui.Offset(beginning.limits.left, 0)
          : ui.Offset(0, beginning.limits.bottom);
      expect(end.distance, greaterThan(0));
      final FlRaster scrolled = await session.scrollTo(beginning.version, end);
      addTearDown(scrolled.image.dispose);
      expect(scrolled.offset, end);
      expect(scrolled.version.revision, 1);
      expect(scrolled.semantics.first.bounds,
          isNot(beginning.semantics.first.bounds));
    }
    await session.close();
    await expectLater(session.search(edited.version, '本文'), throwsStateError);
  });
}
