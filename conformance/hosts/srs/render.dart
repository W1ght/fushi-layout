// 用 Fushi 的复习存储层渲染，正文只走本机匿名管道，输出只允许计数。
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:fushi_anki/fushi_anki_core.dart';
import 'package:fushi_engine/srs/srs_core_workers.dart';
import 'package:fushi_engine/srs/srs_db_store.dart';
import 'package:fushi_srs/fushi_srs.dart'
    show FfiFsrsEngine, SrsCore, SrsOpenMode;

typedef Counts = Map<String, int>;

void add(Counts counts, String key) => counts[key] = (counts[key] ?? 0) + 1;

String digest(String text) => sha256.convert(utf8.encode(text)).toString();

class Probe {
  Probe(this.child, this.cssMode)
    : lines = StreamIterator(
        child.stdout.transform(utf8.decoder).transform(const LineSplitter()),
      ) {
    unawaited(child.stderr.drain<void>());
  }
  final Process child;
  final bool cssMode;
  final Map<String, List<int>> usage = {};
  final StreamIterator<String> lines;
  Future<bool> check(
    Counts counts,
    String body, {
    String css = '',
    bool paint = false,
  }) async {
    add(counts, 'sides');
    final html =
        '<!doctype html><html><head><style>$css</style></head><body class="card">$body</body></html>';
    final line = utf8.encode(
      '${jsonEncode(cssMode ? html : {'html': html, 'paint': paint})}\n',
    );
    if (line.length > 8 * 1024 * 1024) {
      add(counts, 'oversize');
      return false;
    }
    child.stdin.add(line);
    await child.stdin.flush().timeout(const Duration(seconds: 10));
    if (!await lines.moveNext().timeout(const Duration(seconds: 20)))
      throw StateError('进程退出');
    final decoded = jsonDecode(lines.current);
    if (cssMode) {
      if (decoded == null) {
        add(counts, 'incomplete');
        return false;
      }
      for (final item in (decoded as Map<String, dynamic>).entries) {
        final pair = usage.putIfAbsent(item.key, () => [0, 0]);
        pair[0]++;
        pair[1] += item.value as int;
      }
      add(counts, 'measured');
      return true;
    }
    final data = decoded as Map<String, dynamic>;
    if (data.containsKey('failure')) {
      add(counts, 'incomplete');
      return false;
    }
    add(counts, 'measured');
    if ((data['mediaDenied'] as int) > 0) add(counts, 'mediaDenied');
    if ((data['calls'] as Map).isNotEmpty) add(counts, 'gaps');
    for (final key in [
      'reference',
      'syntax',
      'type',
      'notCallable',
      'nullReceiver',
      'undefinedReceiver',
      'notConstructor',
      'readOnly',
      'invalidReceiver',
      'listener',
    ]) {
      if (data[key] == true) add(counts, key);
    }
    final clean = data['errors'] == 0;
    if (!clean) add(counts, 'errors');
    if (paint) {
      add(counts, 'paintRequested');
      if (data['paint'] != null) {
        add(counts, 'painted');
        if (data['paint']['nonUniform'] == true) add(counts, 'nonUniform');
        if (data['paint']['text'] == true) add(counts, 'text');
      }
    }
    return clean;
  }

  Future<void> close() async {
    await child.stdin.close();
    await lines.cancel();
    if (await child.exitCode.timeout(const Duration(seconds: 5)) != 0)
      throw StateError('探针失败');
  }
}

Future<Map<String, Counts>> measure(
  SrsCore core,
  Probe probe,
  Map<String, dynamic> input,
) async {
  final engine = FfiFsrsEngine.create(libraryPath: core.libraryPath);
  final raw = <String, int>{}, filled = <String, int>{}, live = <String, int>{};
  final originals = (input['digests'] as List).cast<String>().toSet();
  final matched = <String>{};
  final seen = <String>{};
  final failed = <String>{};
  for (final group in input['groups'] as List) {
    final store = await SrsDbStore.open(
      core: core,
      profileUid: group['profile'] as String,
      deviceId: 'offline-probe',
      engine: engine,
    );
    if (!probe.cssMode)
      for (final type in await store.noteTypes()) {
        final names = {for (final f in type.fields) f.id: f.name};
        final fields = {
          for (final f in type.fields) f.name: type.isCloze ? '{{c1::春}}' : '春',
        };
        for (final tpl in type.templates) {
          final sides = [tpl.front, tpl.back];
          for (final side in sides) {
            final hash = digest(side);
            if (originals.contains(hash)) matched.add(hash);
            if (seen.add(hash) && !await probe.check(raw, side))
              failed.add(hash);
          }
          late final ({String question, String answer}) faces;
          try {
            final ord = type.isCloze ? 0 : tpl.ord;
            AnkiRenderedCard render(Map<String, String> values) =>
                renderAnkiCard(
                  questionTemplate: templateIdsToNames(tpl.front, names),
                  answerTemplate: templateIdsToNames(tpl.back, names),
                  noteFields: values,
                  cardOrd: ord,
                  isCloze: type.isCloze,
                  specials: AnkiCardSpecialFields(
                    noteTypeName: type.name,
                    cardName: tpl.name,
                  ),
                );
            var used = fields;
            var card = render(used);
            if (card.isEmpty) {
              // 有的正面在否定条件内，依次尝试单字段，保留严格空卡判定。
              for (final key in fields.keys) {
                used = {
                  for (final entry in fields.entries)
                    entry.key: entry.key == key ? entry.value : '',
                };
                card = render(used);
                if (!card.isEmpty) break;
              }
            }
            if (card.isEmpty) {
              add(filled, 'empty');
              continue;
            }
            faces = ankiResolveTypeAnswer(
              question: card.question,
              answer: card.answer,
              fields: used,
              cardOrd: ord,
            );
          } catch (_) {
            add(filled, 'renderFailed');
            continue;
          }
          for (final (i, body) in [faces.question, faces.answer].indexed) {
            final ok = await probe.check(
              filled,
              body,
              css: type.css,
              paint: true,
            );
            if (failed.contains(digest(sides[i]))) {
              add(filled, 'retested');
              if (ok) add(filled, 'resolved');
            }
          }
        }
      }
    for (final item in group['cards'] as List) {
      add(live, 'selected');
      late final SrsRenderedCard? result;
      try {
        result = await store.renderCard(item['id'] as String);
      } catch (_) {
        add(live, 'renderFailed');
        continue;
      }
      if (result == null) {
        add(live, 'missing');
        continue;
      }
      if (result.isEmpty) {
        add(live, 'empty');
        continue;
      }
      add(live, 'rendered');
      if (result.fushiCardDefinitions != null) add(live, 'native');
      for (final (side, body) in [result.question, result.answer].indexed) {
        final ok = await probe.check(
          live,
          body,
          css: result.css,
          paint: item['paint'] as bool,
        );
        if (!ok) {
          add(live, side == 0 ? 'questionFailures' : 'answerFailures');
          if (result.fushiCardDefinitions != null) add(live, 'nativeFailures');
        }
      }
    }
  }
  raw['matched'] = matched.length;
  raw['originals'] = originals.length;
  return {'raw': raw, 'filled': filled, 'live': live};
}

Future<void> main() async {
  SrsCoreWorkers.runInlineInThisIsolate();
  final env = Platform.environment;
  final core = SrsCore.open(
    env['FL_SNAPSHOT']!,
    mode: SrsOpenMode.secondary,
    libraryPath: env['FUSHI_FSRS_LIB']!,
  );
  try {
    final input = jsonDecode(
      await stdin.transform(utf8.decoder).join(),
    ) as Map<String, dynamic>;
    final probe = Probe(
      await Process.start(env['FL_CARD_PROBE']!, const []),
      input['cssMode'] == true,
    );
    try {
      final result = await measure(core, probe, input);
      await probe.close();
      stdout.writeln('FL_COUNTS ${jsonEncode(result)}');
      if (probe.cssMode) stdout.writeln('FL_CSS ${jsonEncode(probe.usage)}');
    } finally {
      probe.child.kill();
    }
  } finally {
    await core.close();
  }
}
