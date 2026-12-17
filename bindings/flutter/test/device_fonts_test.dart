import 'dart:io';
import 'dart:typed_data';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/device_fonts.dart';

void main() {
  test('枚举排除无效文件、重复目录和过大索引，按字面选择', () async {
    final dir = await Directory.systemTemp.createTemp('font-enumeration-');
    addTearDown(() => dir.delete(recursive: true));
    File file(String name) => File('${dir.path}/$name');
    final header = ByteData(12)
      ..setUint32(0, 0x74746366)
      ..setUint32(8, 3);
    await file('NotoSansCJK-Regular.ttc')
        .writeAsBytes(header.buffer.asUint8List());
    await file('Bad.ttf').writeAsBytes([1]);
    await file('not-a-font.txt').writeAsBytes(header.buffer.asUint8List());
    header.setUint32(8, 0xffffffff);
    await file('bad.otc').writeAsBytes(header.buffer.asUint8List());
    header.setUint32(0, 0x10000);
    await file('Arial.ttf').writeAsBytes(header.buffer.asUint8List());
    final all = await FlDeviceFont.enumerate(
        roots: [dir, dir, Directory('${dir.path}/absent')]);
    expect(all.map((f) => f.index), [0, 0, 1, 2]);
    expect(FlDeviceFont.fallback(all).first.index, 2);
    expect(FlDeviceFont.fallback(all, japaneseFirst: true).first.index, 0);
    final chain = FlDeviceFont.fallback(all, selected: all[2]);
    expect(chain.map((f) => f.name), ['NotoSansCJK-Regular.ttc', 'Arial.ttf']);
    expect(chain.first.index, 1);
    expect((await chain.first.load(12)).length, 12);
    await expectLater(chain.first.load(11), throwsFormatException);
    await expectLater(FlDeviceFont(chain.first.file, index: 3).load(12),
        throwsFormatException);
    await expectLater(FlDeviceFont(chain.first.file, index: -1).load(12),
        throwsArgumentError);
    await expectLater(FlDeviceFont.enumerate(roots: [Directory('relative')]),
        throwsArgumentError);
  });
}
