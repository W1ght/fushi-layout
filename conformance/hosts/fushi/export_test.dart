// dart run --packages=<Fushi package_config.json> conformance/hosts/fushi/export_test.dart
// 原创极小索引样本，只读自建的临时目录，无需词典、FFI 或用户数据库。
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'export.dart' show sampleHeadwords;

void main() {
  final tmp = Directory.systemTemp.createTempSync('fl-dict-index-');
  try {
    void save(String name, ByteData data) =>
        File('${tmp.path}/$name').writeAsBytesSync(data.buffer.asUint8List());

    void expectWords(List<String> words) {
      final first = sampleHeadwords(tmp.path, 2, 17);
      final again = sampleHeadwords(tmp.path, 2, 17);
      if (first.join(',') != again.join(',') ||
          (first..sort()).join(',') != (words..sort()).join(',')) {
        throw StateError('抽样结果或确定性异常');
      }
    }

    final records = ByteData(40);
    void term(int offset, String word) {
      final bytes = utf8.encode(word);
      records.setUint16(offset + 1, bytes.length, Endian.little);
      records.buffer.asUint8List().setAll(offset + 3, bytes);
    }

    term(0, '星');
    term(12, '海');
    records.setUint32(24, 1, Endian.little);
    records.setUint64(28, 12, Endian.little);
    save('blobs.bin', records);
    final table = ByteData(20)
      ..setUint32(0, 1, Endian.little)
      ..setUint64(4, 7, Endian.little)
      ..setUint64(12, 24, Endian.little);
    save('hash.table', table);
    expectWords(['海']);

    final keys = ByteData(128)
      ..setUint32(8, 1, Endian.little)
      ..setUint32(12, 8, Endian.little)
      ..setUint64(16, 1, Endian.little)
      ..setUint64(24, 2, Endian.little)
      ..setUint32(64, 0xc0000001, Endian.little)
      ..setUint32(68, 0x40000002, Endian.little)
      ..setUint32(100, 24, Endian.little);
    keys.buffer.asUint8List().setAll(0, ascii.encode('FDKEYIX1'));
    save('key.index', keys);
    expectWords(['星', '海']);

    term(0, '林');
    save('blobs3.bin', records);
    keys.setUint32(32, 1, Endian.little);
    save('key.index', keys);
    expectWords(['林', '海']);

    // 无效头回退旧表；不得混用新表的记录文件。
    keys.setUint64(16, 8, Endian.little);
    save('key.index', keys);
    expectWords(['海']);
  } finally {
    tmp.deleteSync(recursive: true);
  }
}
