// Fushi 宿主对照 · 导出端：走 Fushi 真实查词管线（fushi_dictionary 的 FushiDicts FFI 引擎 +
// runLocalLookup + LookupDocument.toPopupJson，与 app / 无头服务端 `ServerDictionaryHost.lookup` 同一条链），
// 从本机已导入的词典里确定性抽样，产出弹窗页面要的 `lookupEntries`（popupJson）、词典 CSS、
// 条目引用的媒体与脚本资源。
//
// 本文件不属于 fushi-layout 的构建：由 conformance/hosts/fushi/run.mjs 用
// `dart run --packages=<Fushi 仓库>/.dart_tool/package_config.json` 在 Fushi 工作区的包解析下执行。
// 输入是 run.mjs 写的配置 JSON（词典元数据来自 fushi.db，由 run.mjs 读出），输出只写进
// 配置里的 outDir（默认 conformance/local-dict/，已 gitignore）。只读打开词典，不升级、不写词典目录。
//
// 用法：dart run --packages=<pkgcfg> export.dart <config.json>

import 'dart:collection';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:fushi_dictionary/engine_testing.dart' show EngineUnderTest;
import 'package:fushi_dictionary/fushi_dictionary_core.dart';

/// run.mjs 传进来的单部词典元数据（来自 fushi.db 的 dictionary_metadata）。
class DictMeta {
  DictMeta({
    required this.name,
    required this.type,
    required this.order,
    required this.metadata,
    required this.languageOverride,
    required this.hidden,
  });

  factory DictMeta.fromJson(Map<String, Object?> j) => DictMeta(
    name: j['name']! as String,
    type: j['type']! as String,
    order: (j['order']! as num).toInt(),
    metadata: <String, String>{
      for (final MapEntry<String, Object?> e
          in ((j['metadata'] as Map<String, Object?>?) ??
                  const <String, Object?>{})
              .entries)
        e.key: '${e.value}',
    },
    languageOverride: j['languageOverride'] as String?,
    hidden: j['hidden'] == true,
  );

  final String name;
  final String type;
  final int order;
  final Map<String, String> metadata;
  final String? languageOverride;
  final bool hidden;
}

/// 导出配置。
class ExportConfig {
  ExportConfig.fromJson(Map<String, Object?> j)
    : lib = j['lib']! as String,
      transformsDir = j['transformsDir']! as String,
      resourceRoot = j['resourceRoot']! as String,
      outDir = j['outDir']! as String,
      perDict = (j['perDict']! as num).toInt(),
      queries = (j['queries']! as num).toInt(),
      seed = (j['seed']! as num).toInt(),
      maxTerms = (j['maxTerms']! as num).toInt(),
      onlyDicts = ((j['onlyDicts'] as List<Object?>?) ?? const <Object?>[])
          .cast<String>(),
      queryJaDict = j['queryJaDict'] as String?,
      queryEnDict = j['queryEnDict'] as String?,
      dictionaries = ((j['dictionaries']! as List<Object?>))
          .map((Object? e) => DictMeta.fromJson(e! as Map<String, Object?>))
          .toList();

  final String lib;
  final String transformsDir;
  final String resourceRoot;
  final String outDir;
  final int perDict;
  final int queries;
  final int seed;
  final int maxTerms;
  final List<String> onlyDicts;

  /// 正常查词的日文常用词来源词典；null 时自动选（见 pickQueryDicts）。
  final String? queryJaDict;

  /// 正常查词的英文词头来源词典；null 时自动选。
  final String? queryEnDict;
  final List<DictMeta> dictionaries;
}

const int _mask64 = 0xFFFFFFFFFFFFFFFF;

/// splitmix64：确定性抽样用的伪随机（与 fl_conformance local_dict 同一算法）。
int splitmix64(int x) {
  int z = (x + 0x9E3779B97F4A7C15) & _mask64;
  z = ((z ^ (z >>> 30)) * 0xBF58476D1CE4E5B9) & _mask64;
  z = ((z ^ (z >>> 27)) * 0x94D049BB133111EB) & _mask64;
  return z ^ (z >>> 31);
}

/// FNV-1a 64（稳定的字符串哈希：Dart 的 String.hashCode 不保证跨版本稳定）。
int fnv1a(String s) {
  int h = 0xcbf29ce484222325;
  for (final int b in utf8.encode(s)) {
    h = ((h ^ b) * 0x100000001b3) & _mask64;
  }
  return h;
}

/// 一部词典的一条键记录（只取记录头：类型、第一个串、term 的读音）。
class RecordHead {
  RecordHead(this.type, this.expression, this.reading);
  final int type;
  final String expression;
  final String reading;
}

/// 与 Fushi hash/dict_index.hpp、key_index.hpp 同口径，只读枚举，不触发升级。
typedef IndexSlot = ({int offset, bool single});

class DictIndex {
  DictIndex._(this._table, this._blobs, this._blobsLength, this._bucketed);

  static DictIndex? open(String dir) {
    final keys = File('$dir/key.index');
    if (keys.existsSync()) {
      final bytes = keys.readAsBytesSync();
      if (bytes.length >= 64 &&
          String.fromCharCodes(bytes, 0, 8) == 'FDKEYIX1') {
        final header = ByteData.sublistView(bytes);
        final buckets = header.getUint64(16, Endian.little);
        final count = header.getUint64(24, Endian.little);
        final file = header.getUint32(32, Endian.little);
        final blobs = File(file == 0 ? '$dir/blobs.bin' : '$dir/blobs3.bin');
        if (header.getUint32(8, Endian.little) == 1 &&
            header.getUint32(12, Endian.little) == 8 &&
            buckets > 0 &&
            buckets < 0xffffffff &&
            bytes.length == 64 + 64 * buckets &&
            count >= 0 &&
            count <= 8 * buckets &&
            file <= 1 &&
            blobs.existsSync()) {
          final raf = blobs.openSync();
          return DictIndex._(bytes, raf, raf.lengthSync(), true);
        }
      }
    }
    final table = File('$dir/hash.table');
    final blobs = File('$dir/blobs.bin');
    if (!table.existsSync() || !blobs.existsSync()) {
      if (keys.existsSync()) throw const FormatException('词典键索引或记录文件无效');
      return null;
    }
    final bytes = table.readAsBytesSync();
    final raf = blobs.openSync();
    return DictIndex._(bytes, raf, raf.lengthSync(), false);
  }

  final Uint8List _table;
  final RandomAccessFile _blobs;
  final int _blobsLength;
  final bool _bucketed;

  Iterable<IndexSlot> slots() sync* {
    final bd = ByteData.sublistView(_table);
    if (_bucketed) {
      // 桶的前 32 字节为八个标记字，后 32 字节为对应的偏移。单记录槽直接指向记录。
      for (int bucket = 64; bucket < _table.length; bucket += 64) {
        for (int at = bucket; at < bucket + 32; at += 4) {
          final word = bd.getUint32(at, Endian.little);
          if (word & 0x40000000 == 0) continue;
          yield (
            offset: bd.getUint32(at + 32, Endian.little),
            single: word & 0x80000000 != 0,
          );
        }
      }
      return;
    }
    if (_table.length < 4) return;
    final capacity = bd.getUint32(0, Endian.little);
    for (int i = 0; i < capacity && 4 + (i + 1) * 16 <= _table.length; i++) {
      final at = 4 + i * 16;
      if (bd.getUint64(at, Endian.little) != 0) {
        yield (offset: bd.getUint64(at + 8, Endian.little), single: false);
      }
    }
  }

  Uint8List _read(int offset, int len) {
    if (offset < 0 || offset >= _blobsLength) return Uint8List(0);
    _blobs.setPositionSync(offset);
    return _blobs.readSync(len);
  }

  RecordHead? firstRecord(IndexSlot slot) {
    int rec = slot.offset;
    if (!slot.single) {
      final head = _read(rec, 12);
      if (head.length < 12) return null;
      final bd = ByteData.sublistView(head);
      if (bd.getUint32(0, Endian.little) == 0) return null;
      rec = bd.getUint64(4, Endian.little);
    }
    final Uint8List r = _read(rec, 3 + 0xFFFF + 2 + 0xFFFF);
    if (r.length < 3) return null;
    final ByteData rd = ByteData.sublistView(r);
    final int type = r[0];
    final int len = rd.getUint16(1, Endian.little);
    if (3 + len > r.length) return null;
    final String expr = utf8.decode(
      r.sublist(3, 3 + len),
      allowMalformed: true,
    );
    String reading = '';
    if (type == 0 && 3 + len + 2 <= r.length) {
      final int rl = rd.getUint16(3 + len, Endian.little);
      if (3 + len + 2 + rl <= r.length) {
        reading = utf8.decode(
          r.sublist(3 + len + 2, 3 + len + 2 + rl),
          allowMalformed: true,
        );
      }
    }
    return RecordHead(type, expr, reading);
  }

  void close() => _blobs.closeSync();
}

/// 按 seed 确定性打乱后依次取记录头，返回最多 [want] 个不同的 term 表记。
List<String> sampleHeadwords(String dir, int want, int seed) {
  if (want <= 0) return const <String>[];
  final idx = DictIndex.open(dir);
  if (idx == null) return const <String>[];
  try {
    // 只保留最多会探测到的前缀，避免为数百万个键分配列表再全量排序。
    // splitmix64 是 64 位排列，顺序号不同则优先级不同；按有符号整数升序与旧抽样一致。
    final candidates = SplayTreeMap<int, IndexSlot>();
    final limit = 50 * want + 1;
    int sequence = 0;
    for (final slot in idx.slots()) {
      final priority = splitmix64(seed ^ sequence++);
      if (candidates.length == limit) {
        final last = candidates.lastKey()!;
        if (priority >= last) continue;
        candidates.remove(last);
      }
      candidates[priority] = slot;
    }
    final List<String> out = <String>[];
    final Set<String> seen = <String>{};
    for (final slot in candidates.values) {
      if (out.length >= want) break;
      final RecordHead? r = idx.firstRecord(slot);
      if (r == null || r.type != 0) continue;
      final String e = r.expression.trim();
      if (e.isEmpty || e.length > 32 || !seen.add(e)) continue;
      out.add(e);
    }
    return out;
  } finally {
    idx.close();
  }
}

String _mimeOf(String path) {
  final String p = path.toLowerCase();
  if (p.endsWith('.png')) return 'image/png';
  if (p.endsWith('.jpg') || p.endsWith('.jpeg')) return 'image/jpeg';
  if (p.endsWith('.gif')) return 'image/gif';
  if (p.endsWith('.svg')) return 'image/svg+xml';
  if (p.endsWith('.webp')) return 'image/webp';
  if (p.endsWith('.bmp')) return 'image/bmp';
  if (p.endsWith('.avif')) return 'image/avif';
  if (p.endsWith('.css')) return 'text/css';
  if (p.endsWith('.js')) return 'text/javascript';
  if (p.endsWith('.woff2')) return 'font/woff2';
  if (p.endsWith('.woff')) return 'font/woff';
  if (p.endsWith('.ttf')) return 'font/ttf';
  if (p.endsWith('.otf')) return 'font/otf';
  return 'application/octet-stream';
}

/// 与 popup 的 dict-media.js normalizeDictMediaPath 同一归一化。
String normalizeMediaPath(String raw) =>
    raw.trim().replaceAll('\\', '/').replaceFirst(RegExp(r'^(?:\./|/)+'), '');

bool _isRelativeRef(String raw) {
  final String t = raw.trim();
  return t.isNotEmpty &&
      !RegExp(
        r'^(?:[a-z][a-z0-9+.-]*:|//|#)',
        caseSensitive: false,
      ).hasMatch(t);
}

/// 条目内容引用的资源：图片 / 样式表 / 脚本（脚本只取 .js，与 Fushi getDictAsset 同口径）。
class ContentRefs {
  final Set<String> media = <String>{};
  final Set<String> scripts = <String>{};
}

final RegExp _htmlSrc = RegExp(
  r'''<(img|image|source)\b[^>]*?\b(?:src|href|xlink:href)\s*=\s*["']([^"']+)["']''',
  caseSensitive: false,
);
final RegExp _htmlLink = RegExp(
  r'''<link\b[^>]*?\bhref\s*=\s*["']([^"']+)["']''',
  caseSensitive: false,
);
final RegExp _htmlScript = RegExp(
  r'''<script\b[^>]*?\bsrc\s*=\s*["']([^"']+)["']''',
  caseSensitive: false,
);

void collectRefs(Object? content, ContentRefs out) {
  if (content is String) {
    final String s = content;
    if (s.isNotEmpty && (s[0] == '[' || s[0] == '{')) {
      try {
        collectRefs(jsonDecode(s), out);
        return;
      } on FormatException {
        // 不是 JSON，按 HTML 处理。
      }
    }
    for (final RegExpMatch m in _htmlSrc.allMatches(s)) {
      if (_isRelativeRef(m.group(2)!)) {
        out.media.add(normalizeMediaPath(m.group(2)!));
      }
    }
    for (final RegExpMatch m in _htmlLink.allMatches(s)) {
      if (_isRelativeRef(m.group(1)!)) {
        out.media.add(normalizeMediaPath(m.group(1)!));
      }
    }
    for (final RegExpMatch m in _htmlScript.allMatches(s)) {
      final String p = m.group(1)!;
      if (_isRelativeRef(p) &&
          p.toLowerCase().split('?').first.endsWith('.js')) {
        out.scripts.add(normalizeMediaPath(p));
      }
    }
    return;
  }
  if (content is List) {
    for (final Object? c in content) {
      collectRefs(c, out);
    }
    return;
  }
  if (content is Map) {
    final Object? path = content['path'];
    if (path is String &&
        (content['tag'] == 'img' || content['type'] == 'image') &&
        _isRelativeRef(path)) {
      out.media.add(normalizeMediaPath(path));
    }
    for (final Object? v in content.values) {
      if (v is List || v is Map) collectRefs(v, out);
    }
  }
}

/// 一条 glossary content 的形态：structured（JSON）或 html（MDX 等导入的整段 HTML）或 text。
String contentShape(String content) {
  if (content.isNotEmpty && (content[0] == '[' || content[0] == '{')) {
    try {
      jsonDecode(content);
      return 'structured';
    } on FormatException {
      // fallthrough
    }
  }
  return RegExp(r'<[a-z][\s\S]*>', caseSensitive: false).hasMatch(content)
      ? 'html'
      : 'text';
}

/// 导出器状态：当前引擎装的词典集合。
class Exporter {
  Exporter(this.cfg);

  final ExportConfig cfg;
  final Map<String, String> anonOf = <String, String>{};

  String dirOf(String name) =>
      '${cfg.resourceRoot}${Platform.pathSeparator}$name';

  List<DictPathEntry> entriesFor(List<DictMeta> dicts) => <DictPathEntry>[
    for (final DictMeta d in dicts)
      dictPathEntryOf(
        type: dictionaryTypeFromName(d.type),
        path: dirOf(d.name),
        exists: Directory(dirOf(d.name)).existsSync(),
        hidden: d.hidden,
        metadata: d.metadata,
        order: d.order,
        languageOverride: d.languageOverride,
      ),
  ];

  /// 与 ServerDictionaryHost.refresh 同一装载：按 order 排序、分桶、交给引擎 isolate。
  Future<void> load(List<DictMeta> dicts, {bool sampleQueries = false}) async {
    final List<DictMeta> sorted = <DictMeta>[...dicts]
      ..sort((DictMeta a, DictMeta b) => a.order.compareTo(b.order));
    final List<DictPathEntry> entries = entriesFor(sorted);
    final b = bucketDictPaths(entries);
    final spec = EngineLoadSpec(
      termPaths: b.term,
      freqPaths: b.freq,
      pitchPaths: b.pitch,
      kanjiPaths: b.kanji,
      termLanguages: termDictLanguagesOf(entries),
    );
    await FushiDicts.schedule(spec);
    await FushiDicts.loadPendingAsync();
    // 仅选查询词时需要原始引擎结果的词性规则；最终查词、弹窗和媒体走正式异步接口。
    if (sampleQueries) {
      EngineUnderTest.load(
        termPaths: spec.termPaths,
        freqPaths: spec.freqPaths,
        pitchPaths: spec.pitchPaths,
        kanjiPaths: spec.kanjiPaths,
        termLanguages: spec.termLanguages,
      );
    }
  }

  Future<({String popupJson, List<FushiKanjiResult> kanji})?> search(
    String term,
    List<String> order,
    Set<String> hidden,
  ) async {
    final text = prepareLookupText(term);
    if (text.isBlank) return null;
    final outcome = await runLocalLookup(
      text: text,
      maxTerms: cfg.maxTerms,
      selection: DictionarySelection(
        hiddenDictionaryNames: hidden,
        termDictionaryOrder: order,
        hiddenKanjiDictionaryNames: hidden,
      ),
    );
    if (outcome == null || outcome.superseded)
      throw StateError('查词引擎未就绪或请求被替代');
    final doc = outcome.result?.document;
    if (doc == null || doc.headwords.isEmpty) return null;
    return (popupJson: doc.toPopupJson(), kanji: doc.kanji);
  }

  /// 收集 popupJson 里每条 glossary 引用的媒体与脚本，取字节（data: URL / 脚本文本）。
  Future<
    ({
      Map<String, String> media,
      Map<String, String> assets,
      List<String> missing,
    })
  >
  resources(String popupJson) async {
    final Map<String, String> media = <String, String>{};
    final Map<String, String> assets = <String, String>{};
    final List<String> missing = <String>[];
    final List<Object?> groups = jsonDecode(popupJson) as List<Object?>;
    for (final Object? g in groups) {
      for (final Object? gl
          in ((g! as Map<String, Object?>)['glossaries']! as List<Object?>)) {
        final Map<String, Object?> m = gl! as Map<String, Object?>;
        final String dict = m['dictionary']! as String;
        final ContentRefs refs = ContentRefs();
        collectRefs(m['content'], refs);
        for (final String p in refs.media) {
          final String key = '$dict\n$p';
          if (media.containsKey(key)) continue;
          final Uint8List? bytes = await FushiDicts.mediaFile(dict, p);
          if (bytes == null || bytes.isEmpty || bytes.length > 16 << 20) {
            missing.add(key);
            continue;
          }
          media[key] = 'data:${_mimeOf(p)};base64,${base64Encode(bytes)}';
        }
        for (final String p in refs.scripts) {
          final String key = '$dict\n$p';
          if (assets.containsKey(key)) continue;
          final Uint8List? bytes = await FushiDicts.mediaFile(dict, p);
          if (bytes == null || bytes.isEmpty) {
            missing.add(key);
            continue;
          }
          assets[key] = utf8.decode(bytes, allowMalformed: true);
        }
      }
    }
    return (media: media, assets: assets, missing: missing);
  }

  /// 每条 glossary 的内容形态计数（用于判词典来源格式）。
  static void countShapes(
    String popupJson,
    String dict,
    Map<String, int> shapes,
    List<bool> emptyReadings,
  ) {
    for (final Object? g in jsonDecode(popupJson) as List<Object?>) {
      final Map<String, Object?> gm = g! as Map<String, Object?>;
      for (final Object? gl in gm['glossaries']! as List<Object?>) {
        final Map<String, Object?> m = gl! as Map<String, Object?>;
        if (m['dictionary'] != dict) continue;
        final Object? c = m['content'];
        final String shape = c is String ? contentShape(c) : 'structured';
        shapes[shape] = (shapes[shape] ?? 0) + 1;
        emptyReadings.add((gm['reading'] as String? ?? '').isEmpty);
      }
    }
  }

  final List<String> caseIds = <String>[];

  void writeCase(String id, Map<String, Object?> payload) {
    final File f = File('${cfg.outDir}/cases/$id.json');
    f.parent.createSync(recursive: true);
    f.writeAsStringSync(jsonEncode(payload));
    caseIds.add(id);
  }
}

/// 简单的日语活用：按 JMdict 词性规则从辞书形造一个活用形（只用于抽查询词，不求完备）。
String? conjugate(String expression, String rules, int pick) {
  final List<String> r = rules.split(RegExp(r'\s+'));
  String? stemSwap(String from, List<String> to) => expression.endsWith(from)
      ? expression.substring(0, expression.length - from.length) +
            to[pick % to.length]
      : null;
  if (r.contains('v1')) return stemSwap('る', <String>['た', 'ない', 'ます', 'て']);
  // Fushi 的去变形规则名是 Yomitan 口径（v5 不分行），按末尾假名选活用。
  if (r.contains('v5')) {
    const Map<String, List<String>> v5 = <String, List<String>>{
      'く': <String>['いた', 'かない'],
      'ぐ': <String>['いだ', 'がない'],
      'す': <String>['した', 'さない'],
      'つ': <String>['った', 'たない'],
      'る': <String>['った', 'らない'],
      'う': <String>['った', 'わない'],
      'む': <String>['んだ', 'まない'],
      'ぶ': <String>['んだ', 'ばない'],
      'ぬ': <String>['んだ', 'なない'],
    };
    for (final MapEntry<String, List<String>> e in v5.entries) {
      if (expression.endsWith(e.key)) return stemSwap(e.key, e.value);
    }
    return null;
  }
  if (r.contains('v5k')) return stemSwap('く', <String>['いた', 'かない', 'きます']);
  if (r.contains('v5g')) return stemSwap('ぐ', <String>['いだ', 'がない']);
  if (r.contains('v5s')) return stemSwap('す', <String>['した', 'さない']);
  if (r.contains('v5t')) return stemSwap('つ', <String>['った', 'たない']);
  if (r.contains('v5r')) return stemSwap('る', <String>['った', 'らない']);
  if (r.contains('v5u')) return stemSwap('う', <String>['った', 'わない']);
  if (r.contains('v5m')) return stemSwap('む', <String>['んだ', 'まない']);
  if (r.contains('v5b')) return stemSwap('ぶ', <String>['んだ', 'ばない']);
  if (r.contains('v5n')) return stemSwap('ぬ', <String>['んだ']);
  if (r.contains('adj-i')) return stemSwap('い', <String>['かった', 'くない', 'くて']);
  if (r.contains('vs')) return stemSwap('する', <String>['した', 'しない']);
  return null;
}

Future<void> main(List<String> args) async {
  if (args.length != 1) {
    stderr.writeln('用法：dart run --packages=<pkgcfg> export.dart <config.json>');
    exit(2);
  }
  final ExportConfig cfg = ExportConfig.fromJson(
    jsonDecode(File(args[0]).readAsStringSync()) as Map<String, Object?>,
  );
  FushiDicts.nativeLibraryPath = cfg.lib;
  await FushiDicts.preloadTransformsFrom(
    (String key) =>
        File('${cfg.transformsDir}/${key.split('/').last}').readAsString(),
  );
  final Exporter ex = Exporter(cfg);
  final List<DictMeta> all = cfg.dictionaries;
  final List<DictMeta> terms = <DictMeta>[
    for (final DictMeta d in all)
      if (d.type == 'term' && Directory(ex.dirOf(d.name)).existsSync()) d,
  ]..sort((DictMeta a, DictMeta b) => a.order.compareTo(b.order));
  for (int i = 0; i < terms.length; i++) {
    ex.anonOf[terms[i].name] = 'd${(i + 1).toString().padLeft(2, '0')}';
  }

  // 词典 CSS：全集装载一次，取 FushiDicts.dictionaryStyles（与 app 注入 window.dictionaryStyles 同源）。
  await ex.load(all.where((DictMeta d) => !d.hidden).toList());
  final Map<String, String> styles = FushiDicts.dictionaryStyles;
  Directory(cfg.outDir).createSync(recursive: true);
  File('${cfg.outDir}/styles.json').writeAsStringSync(jsonEncode(styles));

  final List<Map<String, Object?>> dictReport = <Map<String, Object?>>[];

  // 一、按词典逐条抽样：引擎只装这一部词典，查它自己的词头，得到这部词典在弹窗里的样子。
  for (final DictMeta d in terms) {
    if (cfg.onlyDicts.isNotEmpty && !cfg.onlyDicts.contains(d.name)) continue;
    final String anon = ex.anonOf[d.name]!;
    final String dir = ex.dirOf(d.name);
    List<String> heads;
    String? error;
    try {
      heads = sampleHeadwords(dir, cfg.perDict, cfg.seed ^ fnv1a(d.name));
    } catch (e) {
      heads = const <String>[];
      error = '$e';
    }
    await ex.load(<DictMeta>[d]);
    final Map<String, int> shapes = <String, int>{};
    final List<bool> emptyReadings = <bool>[];
    int written = 0;
    int missingMedia = 0;
    for (int i = 0; i < heads.length; i++) {
      final r = await ex.search(heads[i], <String>[d.name], const <String>{});
      if (r == null) continue;
      Exporter.countShapes(r.popupJson, d.name, shapes, emptyReadings);
      final res = await ex.resources(r.popupJson);
      missingMedia += res.missing.length;
      final String id = '$anon-e${(i + 1).toString().padLeft(3, '0')}';
      ex.writeCase(id, <String, Object?>{
        'id': id,
        'kind': 'entry',
        'dict': anon,
        'query': heads[i],
        'popupJson': r.popupJson,
        'kanjiResults': <Object?>[],
        'dictionaries': <String>[d.name],
        'media': res.media,
        'assets': res.assets,
      });
      written++;
    }
    final int structured = shapes['structured'] ?? 0;
    final int html = shapes['html'] ?? 0;
    final bool allEmptyReading =
        emptyReadings.isNotEmpty && emptyReadings.every((bool b) => b);
    // 来源格式：Fushi 不落库（index.json / fushi.db 都没有来源字段）。按条目形态判：
    // Yomitan 导入的 glossary 恒为 JSON（structured-content 或字符串数组）；MDX / DSL /
    // StarDict 导入的是整段 HTML 串，且 MDX 导入的读音恒空（importer.cpp reading_len = 0）。
    final String format = structured >= html
        ? 'yomitan'
        : (allEmptyReading ? 'mdx' : 'html-other');
    dictReport.add(<String, Object?>{
      'anon': anon,
      'name': d.name,
      'format': format,
      'shapes': shapes,
      'sampledHeadwords': heads.length,
      'cases': written,
      'missingMedia': missingMedia,
      'hasStyles': styles.containsKey(d.name),
      if (error != null) 'error': error,
    });
    stdout.writeln('[export] $anon 条目 $written / 抽样 ${heads.length}（$format）');
  }

  // 二、正常查词：全集（所有启用词典，按 order）+ 真实管线。查询词从 Yomitan 词典词头里抽。
  if (cfg.queries > 0) {
    await ex.load(
      all.where((DictMeta d) => !d.hidden).toList(),
      sampleQueries: true,
    );
  }
  final List<String> order = <String>[for (final DictMeta d in terms) d.name];
  final Set<String> hidden = <String>{
    for (final DictMeta d in all)
      if (d.hidden) d.name,
  };
  final Map<String, String> formatOf = <String, String>{
    for (final Map<String, Object?> r in dictReport)
      r['name']! as String: r['format']! as String,
  };
  final List<String> queries = <String>[];
  if (cfg.queries > 0) {
    try {
      final qd = pickQueryDicts(ex, terms, cfg, formatOf);
      queries.addAll(pickQueries(ex, qd.$1, qd.$2, cfg));
    } finally {
      EngineUnderTest.dispose();
    }
  }
  for (int i = 0; i < queries.length; i++) {
    final r = await ex.search(queries[i], order, hidden);
    if (r == null) continue;
    final res = await ex.resources(r.popupJson);
    final Set<String> used = <String>{};
    for (final Object? g in jsonDecode(r.popupJson) as List<Object?>) {
      for (final Object? gl
          in (g! as Map<String, Object?>)['glossaries']! as List<Object?>) {
        used.add((gl! as Map<String, Object?>)['dictionary']! as String);
      }
    }
    final String id = 'q${(i + 1).toString().padLeft(3, '0')}';
    ex.writeCase(id, <String, Object?>{
      'id': id,
      'kind': 'lookup',
      'query': queries[i],
      'popupJson': r.popupJson,
      'kanjiResults': <Object?>[
        for (final FushiKanjiResult k in r.kanji) k.toMap(),
      ],
      'dictionaries': used.toList(),
      'media': res.media,
      'assets': res.assets,
    });
  }
  stdout.writeln('[export] 正常查词 ${queries.length} 个查询');
  File('${cfg.outDir}/dictionaries.local.json').writeAsStringSync(
    const JsonEncoder.withIndent('  ').convert(<String, Object?>{
      'dictionaries': dictReport,
      'caseIds': ex.caseIds,
      'queries': queries.length,
    }),
  );
  await FushiDicts.shutdown();
}

/// 频度排名不超过它的词视为常用词。
const int kCommonRank = 20000;

/// 词条在已装载的频度词典里的最佳（最小）排名；查不中或没有频度时返回 null。
int? commonRank(String c) {
  final List<FushiLookupResult> rs = EngineUnderTest.instance.lookup(
    c,
    maxResults: 4,
  );
  if (rs.isEmpty || rs.first.term.expression != c) return null;
  int best = 1 << 30;
  for (final FushiFrequencyEntry f in rs.first.term.frequencies) {
    for (final FushiFrequency v in f.frequencies) {
      if (v.value > 0 && v.value < best) best = v.value;
    }
  }
  return best == 1 << 30 ? null : best;
}

/// 选正常查词的词头来源词典。命令行指定了（queryJaDict / queryEnDict）就用指定的；否则按格式与频度自动选：
/// - 日文：Yomitan 来源的词典里，抽样词头中「频度排名 ≤ kCommonRank 的常用词」占比最高的一部（通用国语 / 日英词典）；
/// - 英文：抽样词头里「全小写拉丁字母、3 个以上」占比最高且过半的一部。
/// 不打印词典名（只打印匿名编号），日志也可能被贴进报告。
(DictMeta?, DictMeta?) pickQueryDicts(
  Exporter ex,
  List<DictMeta> terms,
  ExportConfig cfg,
  Map<String, String> formatOf,
) {
  DictMeta? byName(String? name) {
    if (name == null || name.isEmpty) return null;
    for (final DictMeta d in terms) {
      if (d.name == name) return d;
    }
    throw ArgumentError('找不到指定的查询词来源词典');
  }

  const int probe = 48;
  DictMeta? ja = byName(cfg.queryJaDict);
  DictMeta? en = byName(cfg.queryEnDict);
  if (ja == null) {
    double best = 0;
    for (final DictMeta d in terms) {
      if ((formatOf[d.name] ?? 'yomitan') != 'yomitan') continue;
      final List<String> hs = sampleHeadwords(
        ex.dirOf(d.name),
        probe,
        cfg.seed ^ 0x5A ^ fnv1a(d.name),
      );
      if (hs.isEmpty) continue;
      int hit = 0;
      for (final String h in hs) {
        final int? r = commonRank(h);
        if (r != null && r <= kCommonRank) hit++;
      }
      final double score = hit / hs.length;
      if (score > best) {
        best = score;
        ja = d;
      }
    }
  }
  if (en == null) {
    double best = 0.5;
    final RegExp latin = RegExp(r'^[a-z]{3,}$');
    for (final DictMeta d in terms) {
      if (d == ja) continue;
      final List<String> hs = sampleHeadwords(
        ex.dirOf(d.name),
        probe,
        cfg.seed ^ 0xE5 ^ fnv1a(d.name),
      );
      if (hs.isEmpty) continue;
      final double score = hs.where(latin.hasMatch).length / hs.length;
      if (score > best) {
        best = score;
        en = d;
      }
    }
  }
  stdout.writeln(
    '[export] 正常查词来源：日文 ${ja == null ? '无' : ex.anonOf[ja.name]}，'
    '英文 ${en == null ? '无' : ex.anonOf[en.name]}',
  );
  return (ja, en);
}

/// 正常查词的查询词：日文常用词（ja 词典词头里频度排名靠前的）+ 活用形 + 英文词典词头。
/// 配额：70% 常用词、20% 活用形、10% 英文（英文词典不存在时并入日文）。
List<String> pickQueries(
  Exporter ex,
  DictMeta? ja,
  DictMeta? en,
  ExportConfig cfg,
) {
  final int total = cfg.queries;
  final int nEn = (total * 0.1).round();
  final int nConj = (total * 0.2).round();
  final List<String> out = <String>[];
  final Set<String> seen = <String>{};
  final int nJa = total - nConj - (en == null ? 0 : nEn);
  final List<String> common = <String>[];
  if (ja != null) {
    final List<String> cands = sampleHeadwords(
      ex.dirOf(ja.name),
      total * 40,
      cfg.seed ^ 0x51,
    );
    // 频度：任何启用的 frequency 词典给出的最小排名 ≤ 20000 视为常用词。
    final List<(String, String)> conjugatable = <(String, String)>[];
    for (final String c in cands) {
      if (common.length >= total && conjugatable.length >= nConj * 3) break;
      final int? rank = commonRank(c);
      if (rank == null || rank > kCommonRank) continue;
      if (common.length < total) common.add(c);
      final List<FushiLookupResult> rs = EngineUnderTest.instance.lookup(
        c,
        maxResults: 4,
      );
      if (rs.first.term.rules.isNotEmpty) {
        conjugatable.add((c, rs.first.term.rules));
      }
    }
    for (final String c in common.take(nJa)) {
      if (seen.add(c)) out.add(c);
    }
    int k = 0;
    for (final (String, String) c in conjugatable) {
      if (k >= nConj) break;
      final String? form = conjugate(c.$1, c.$2, k);
      if (form == null || !seen.add(form)) continue;
      final List<FushiLookupResult> rs = EngineUnderTest.instance.lookup(
        form,
        maxResults: 4,
      );
      if (rs.isEmpty || rs.first.matched != form) continue;
      out.add(form);
      k++;
    }
  }
  if (en != null) {
    final List<String> heads = sampleHeadwords(
      ex.dirOf(en.name),
      nEn * 6,
      cfg.seed ^ 0xE1,
    );
    int k = 0;
    for (final String h in heads) {
      if (k >= nEn) break;
      if (!RegExp(r'^[a-z]{3,}$').hasMatch(h)) continue;
      // 一半用变形（复数 / 过去式），检验英文去变形链路；查不中就退回原形。
      final String q = k.isOdd ? '${h}s' : h;
      final List<FushiLookupResult> rs = EngineUnderTest.instance.lookup(
        q,
        maxResults: 4,
      );
      final String pick = rs.isNotEmpty && rs.first.matched == q ? q : h;
      if (!seen.add(pick)) continue;
      out.add(pick);
      k++;
    }
  }
  // 活用形 / 英文凑不满配额时，用多抽的常用词补齐，保证查询总数确定。
  final int nCommon = common.length < nJa ? common.length : nJa;
  final int nBase = out.length;
  for (final String c in common.skip(nJa)) {
    if (out.length >= total) break;
    if (seen.add(c)) out.add(c);
  }
  stdout.writeln(
    '[export] 正常查词配额：常用词 $nCommon，活用形 + 英文 ${nBase - nCommon}，'
    '补齐 ${out.length - nBase}',
  );
  return out;
}
