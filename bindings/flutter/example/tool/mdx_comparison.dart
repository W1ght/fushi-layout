// 只比较仓库原创页。不给外部输入或用户文档执行脚本。
import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;
import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/session.dart';

/// 分开记录宿主到命令行引擎的差距和到 Chrome 的差距。
class MdxComparison {
  MdxComparison(this.reference, this.engine, this.temp);
  final String reference, engine;
  final Directory temp;
  int paragraphs = 0, compared = 0, chromeMatches = 0, clicks = 0;
  final Map<String, int> differences = {};

  static Future<Uint8List> _rgba(Uint8List bytes) async {
    final codec = await ui.instantiateImageCodec(bytes);
    try {
      final image = (await codec.getNextFrame()).image;
      try {
        expect(image.width, 720);
        expect(image.height, 1280);
        final data = (await image.toByteData())!;
        return data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes);
      } finally {
        image.dispose();
      }
    } finally {
      codec.dispose();
    }
  }

  static int _pixels(Uint8List a, Uint8List b) {
    int count = 0;
    for (int i = 0; i < a.length; i += 4) {
      if (a[i] != b[i] ||
          a[i + 1] != b[i + 1] ||
          a[i + 2] != b[i + 2] ||
          a[i + 3] != b[i + 3]) count++;
    }
    return count;
  }

  Future<void> check(
      File file, Map<String, dynamic> page, FlTransport transport) async {
    final name = file.uri.pathSegments.last;
    final stem = name.substring(0, name.length - 5);
    final base =
        '$reference/dict/mdx/$stem/w360-h640-dpr2-f16-lhnormal-hor-light-s1';
    final tree = jsonDecode(await File('$base.json').readAsString());
    expect(tree['meta']['case_id'], 'dict/mdx/$name');
    final labels = {
      for (final node in page['semantics'])
        if (node['role'] == 'text') node['path']: node['label']
    };
    void visit(Map<String, dynamic> node) {
      final children = node['children'] as List? ?? [];
      if (node['tag'] == 'p' &&
          children.isEmpty &&
          (node['rect']['height'] as num) > 0) {
        final expected = [
          for (final run in node['texts'] ?? const [])
            for (final cluster in run['clusters'])
              if ((cluster['rects'] as List).isNotEmpty) cluster['text']
        ].join();
        if (expected.trim().isNotEmpty) {
          expect(labels[node['path']], expected,
              reason: '$name ${node["path"]}');
          paragraphs++;
        }
      }
      for (final child in children) {
        visit(child as Map<String, dynamic>);
      }
    }

    visit(tree['root'] as Map<String, dynamic>);
    Future<int> compareFrame(Map<String, dynamic> result, int step) async {
      final cli = File('${temp.path}/$stem-$step.png');
      final run = await Process.run(engine, [
        file.absolute.path,
        '--scripts',
        '--step',
        '$step',
        '--viewport',
        '360x640',
        '--dpr',
        '2',
        '--font-size',
        '16',
        '--matrix-injection',
        'layer',
        '--png-out',
        cli.path,
        '--out',
        '${temp.path}/$stem-$step.json'
      ]);
      expect(run.exitCode, 0, reason: name);
      final host = await _rgba(base64Decode(result['png'] as String));
      if (step == 0 &&
          _pixels(host, await _rgba(await File('$base.png').readAsBytes())) ==
              0) chromeMatches++;
      return _pixels(host, await _rgba(await cli.readAsBytes()));
    }

    final delta = await compareFrame(page, 0);
    if (delta > 0) differences[stem] = delta;
    compared++;
    // 这些用例的交互步骤与按钮树序一致。坐标由 Chrome 上一步的结果给出。
    final steps = switch (stem) {
      'dom-api-scroll' => 2,
      'dom-api-client-rects' ||
      'dom-api-geometry' ||
      'dom-api-layout-batch' ||
      'dom-api-scroll-events' ||
      'dom-api-scroll-origin' ||
      'dom-api-shorthand' =>
        1,
      _ => 0,
    };
    var frame = page;
    for (var i = 0; i < steps; i++) {
      final prior = i == 0
          ? tree
          : jsonDecode(await File('$base-step$i.json').readAsString());
      final buttons = <Map<String, dynamic>>[];
      void collect(Map<String, dynamic> n) {
        if (n['tag'] == 'button')
          buttons.add(n['rect'] as Map<String, dynamic>);
        for (final child in n['children'] ?? const []) {
          collect(child as Map<String, dynamic>);
        }
      }

      collect(prior['root'] as Map<String, dynamic>);
      final r = buttons[i];
      expect(r['width'], greaterThan(3));
      expect(r['height'], greaterThan(3));
      frame = await transport.send({
        'protocol': 1,
        'request': {
          'op': 'activate',
          'version': {
            'document': frame['document'],
            'revision': frame['revision']
          },
          'x': r['x'] + 3,
          'y': r['y'] + 3
        }
      });
      expect(frame['error'], isNull, reason: '$name step ${i + 1}');
      expect(await compareFrame(frame, i + 1), 0,
          reason: '$name step ${i + 1}');
      clicks++;
    }
  }

  void report(int pages) {
    expect(compared, pages);
    expect(clicks, 8);
    expect(paragraphs, greaterThanOrEqualTo(54));
    print(
        'MDX 首帧 $compared 页，点击 $clicks 次，纯文本段落 $paragraphs 个，与 Chrome 逐像素相同 $chromeMatches 页，与命令行相同 ${compared - differences.length} 页。命令行差异像素 $differences');
    expect(differences, isEmpty, reason: '宿主首帧应与同参数命令行引擎一致');
  }
}
