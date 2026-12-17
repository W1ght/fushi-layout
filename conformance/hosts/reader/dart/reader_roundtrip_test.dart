// 在 Fushi 工作区外运行，直接加载其数据库、阅读器逻辑和本仓库的 Flutter 宿主。
// 只用自建临时库和 smoke.py 的第二本原创书，不接收用户数据库路径。
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter_test/flutter_test.dart';
import 'package:fushi/src/reader/reader_bookmark_logic.dart';
import 'package:fushi/src/reader/reader_exit_flush.dart';
import 'package:fushi/src/pages/implementations/reader_fushi_page.dart'
    show readerPositionSaveArgs;
import 'package:fushi_audio/fushi_audio.dart';
import 'package:fushi_core/fushi_core.dart';
import 'package:sqlite3/sqlite3.dart' as sqlite;

import '../../../../bindings/flutter/lib/fushi_layout.dart';
import '../../../../bindings/flutter/lib/preview_transport.dart';
import '../../../../bindings/flutter/lib/session.dart';
import '../../../../bindings/flutter/lib/reader.dart';

Map<String, dynamic> readMap(String path) =>
    jsonDecode(File(path).readAsStringSync()) as Map<String, dynamic>;

Future<void> seed(String path, int section) async {
  final fresh = FushiDatabase.atFile(path, isMainProcess: false);
  try {
    await fresh.getAllTags();
  } finally {
    await fresh.close();
  }
  // 与 Fushi migration_v127_bookmark_char_offset_test 的旧表构造方法一致。
  final raw = sqlite.sqlite3.open(path);
  try {
    raw.execute('ALTER TABLE bookmarks DROP COLUMN char_offset');
    raw.execute('ALTER TABLE bookmarks DROP COLUMN chapter_key');
    raw.execute(
      "INSERT INTO bookmarks (book_uid,section_index,norm_char_offset,label,created_at) VALUES ('b02',?,5000,'legacy',1000)",
      [section],
    );
    raw.execute('PRAGMA user_version = 126');
  } finally {
    raw.dispose();
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('迁移旧书签，实际滚动后经退出探针落库，跨会话核对精确位置', () async {
    final root = Platform.environment['FL_READER_ROOT']!;
    final out = Platform.environment['FL_READER_CASES']!;
    final result = Platform.environment['FL_READER_RESULT']!;
    final manifest = readMap('$out/manifest.json');
    final batch = manifest['run'] as String;
    expect(batch, matches(RegExp(r'^run-[a-zA-Z0-9]{6}$')));
    final dir = '$out/$batch';
    final book = (manifest['books'] as List).singleWhere(
      (b) => b['id'] == 'b02',
    );
    final temp = Directory.systemTemp.createTempSync('fl-reader-');
    addTearDown(() => temp.deleteSync(recursive: true));
    final fonts = <String, Uint8List>{};
    for (final f in readMap('$root/conformance/fonts/fonts.json')['files']) {
      final name = f['file'] as String;
      expect(name, matches(RegExp(r'^[a-zA-Z0-9_.-]+$')));
      fonts['__fl_fonts/$name'] = await File(
        '$root/conformance/fonts/files/$name',
      ).readAsBytes();
    }
    final records = <Map<String, dynamic>>[];
    for (final section in [0, 1]) {
      final chapter = book['chapters'][section];
      expect(chapter['index'], section);
      final total = chapter['study']['total'] as int;
      final key = '$batch/b02/$section';
      for (final (origin, target, sample) in [
        ('phone-horizontal', 'desktop-vertical', 7),
        ('phone-vertical', 'desktop-horizontal', 7),
        ('desktop-horizontal', 'phone-vertical', 4),
        ('desktop-vertical', 'phone-horizontal', 5),
      ]) {
        final path = '${temp.path}/$section-$origin.db';
        await seed(path, section);
        late FlChapterPoint saved;
        late int norm;
        for (final profile in [origin, target]) {
          final first = profile == origin;
          final config = (manifest['profiles'] as List).singleWhere(
            (p) => p['id'] == profile,
          );
          final caseId = 'b02/ch000$section/$profile';
          final map = readMap('$dir/cases/$caseId/anchor-map.json');
          expect(map['caseId'], caseId);
          expect(map['pass'], true);
          for (final stage in ['render', 'baseline']) {
            expect(
              map['version'],
              readMap('$dir/cases/$caseId/$stage.json')['version'],
            );
          }
          final entry =
              'EPUB/${section == 0 ? "one" : "two"}.fl-$section-$profile.html';
          final html = await File('$dir/books/b02/$entry').readAsString();
          final view = FlSettings(
            size: ui.Size(
              (config['width'] as num).toDouble(),
              (config['height'] as num).toDouble(),
            ),
            dpr: (config['dpr'] as num).toDouble(),
            mode: chapter['served'][profile]['writingMode'] as String,
          );
          final db = FushiDatabase.atFile(path, isMainProcess: false);
          try {
            final store = ReaderProgressStore(db);
            final opened = await store.findByBookUid('b02');
            final bookmarks = BookmarkRepository(db);
            final rows = await bookmarks.getBookmarks('b02');
            expect(rows, hasLength(first ? 1 : 2));
            expect(rows.last.charOffset, -1);
            expect(rows.last.normCharOffset, 5000);
            final jump = readerBookmarkJumpFor(rows.first);
            expect(jump.section, section);
            if (first) {
              expect(opened, isNull);
              expect(jump.progress, 0.5);
              expect(jump.charOffset, -1);
            } else {
              expect(opened!.bookUid, 'b02');
              expect(opened.sectionIndex, section);
              expect(opened.normCharOffset, norm);
              expect(opened.charOffset, saved.anchor.unit);
              expect(jump.charOffset, opened.charOffset);
              final range = (
                section: section,
                charStart: jump.charOffset,
                charEnd: jump.charOffset + 1,
                chapterCharCount: total,
              );
              expect(readerBookmarkOnPage([rows.last], range), isNull);
              expect(readerBookmarkOnPage(rows, range), same(rows.first));
            }
            final session = FlSession(
              await PreviewTransport.start(
                executable:
                    '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}',
                read: (kind, key, limit) async {
                  final bytes = fonts[key];
                  return kind == 'font' &&
                          bytes != null &&
                          bytes.length <= limit
                      ? bytes
                      : null;
                },
              ),
            );
            FlRaster? current;
            try {
              final initial = await session.loadChapter(
                html,
                view,
                chapter: key,
                entry: entry,
                units: total,
              );
              current = initial;
              final next = await session.restoreBookmark(
                initial,
                chapter: key,
                charOffset: first ? jump.charOffset : opened!.charOffset!,
                normCharOffset: first
                    ? (jump.progress * 10000).round()
                    : opened!.normCharOffset,
              );
              initial.image.dispose();
              current = next.page;
              if (first) {
                expect(next.landing, FlBookmarkLanding.approximate);
                final ref = (map['bookmarks'] as List).singleWhere(
                  (m) => m['norm'] == 5000,
                );
                expect(next.point!.anchor.unit, ref['unit']);
                // 只从参考端取滚动坐标。退出读数和精确位置必须由宿主自己给出。
                final frame = map['windows'][sample];
                final moved = await session.scrollTo(
                  next.page.version,
                  ui.Offset(
                    (frame['x'] as num).toDouble(),
                    (frame['y'] as num).toDouble(),
                  ),
                );
                next.page.image.dispose();
                current = moved;
                expect(moved.offset, isNot(next.page.offset));
                final progress = store.openSession(
                  'b02',
                  opened: opened,
                  anchorOf: (p) => p.charOffset == null
                      ? ReaderCharAnchor.unmeasured
                      : ReaderCharAnchor.exact(p.charOffset!),
                );
                try {
                  late FlReadingWindow window;
                  final live = await flushWithBoundedProbe(
                    probe: () async {
                      window = await session.readingWindow(moved);
                      saved = window.point!;
                    },
                    probeBudget: kReaderExitProbeBudget,
                    onProbeFailure: (e, s) => fail('退出探针失败 $e'),
                    persist: () async {
                      final args = readerPositionSaveArgs(
                        progress: window.progress!,
                        charOffset: saved.anchor.unit,
                      );
                      norm = args.normCharOffset;
                      final outcome = await progress.commit(
                        sectionIndex: section,
                        normCharOffset: norm,
                        charAnchor: ReaderCharAnchor.exact(args.charOffset!),
                      );
                      expect(outcome.inPlace, true);
                    },
                  );
                  expect(live, true);
                  expect(
                    [window.read, saved.anchor.unit, window.end],
                    [frame['read'], frame['start'], frame['end']],
                  );
                  expect(
                    norm,
                    ((frame['read'] as int) / total * 10000).round(),
                  );
                  if (origin.startsWith('desktop')) {
                    expect(window.read, isNot(saved.anchor.unit));
                    expect(window.atEnd, origin == 'desktop-horizontal');
                  }
                  expect(
                    saved.anchor.unit,
                    greaterThan(next.point!.anchor.unit),
                  );
                  // 被首边裁掉的字形仍可能是精确锚。只点击用户还能看见的部分。
                  final visible = saved.rect.intersect(
                    ui.Offset.zero & moved.size,
                  );
                  expect(visible.isEmpty, isFalse);
                  final hit = await session.hit(moved.version, visible.center);
                  expect(hit.anchor?.toJson(), saved.anchor.toJson());
                  await bookmarks.addBookmark(
                    'b02',
                    Bookmark(
                      sectionIndex: section,
                      normCharOffset: norm,
                      label: 'exact',
                      createdAt: DateTime.fromMillisecondsSinceEpoch(2000),
                      charOffset: saved.anchor.unit,
                    ),
                  );
                } finally {
                  await progress.close();
                }
              } else {
                expect(next.landing, FlBookmarkLanding.exact);
                final point = next.point!;
                expect(point.anchor.toJson(), saved.anchor.toJson());
                expect(
                  [point.path, point.nodeIndex, point.offset],
                  [saved.path, saved.nodeIndex, saved.offset],
                );
                final hit = await session.hit(
                  next.page.version,
                  point.rect.center,
                );
                expect(hit.anchor?.toJson(), saved.anchor.toJson());
                // 同一条持久化位置再由原生分页独立选页，不传旧版页号。
                final source = await session.loadChapter(
                  fushiNativePageDocument(html),
                  view,
                  chapter: key,
                  entry: entry,
                  units: total,
                );
                try {
                  final native = await session.pageForBookmark(
                    source.version,
                    chapter: key,
                    charOffset: opened!.charOffset!,
                    normCharOffset: opened.normCharOffset,
                  );
                  try {
                    expect(native.landing, FlBookmarkLanding.exact);
                    expect(native.unplaced, 0);
                    expect(native.ordered, true);
                    final selected = native.selected!;
                    expect(selected.anchor.toJson(), saved.anchor.toJson());
                    expect(
                      [selected.path, selected.nodeIndex, selected.offset],
                      [saved.path, saved.nodeIndex, saved.offset],
                    );
                  } finally {
                    native.image.dispose();
                  }
                } finally {
                  source.image.dispose();
                }
                records.add({
                  'caseId': caseId,
                  'version': map['version'],
                  'unit': opened!.charOffset,
                  'path': point.path,
                  'node': point.nodeIndex,
                  'offset': point.offset,
                });
              }
            } finally {
              current?.image.dispose();
              await session.close();
            }
          } finally {
            await db.close();
          }
        }
      }
    }
    expect(records, hasLength(8));
    await File(result)
        .writeAsString(jsonEncode({'run': batch, 'records': records}));
  }, timeout: const Timeout(Duration(minutes: 4)));
}
