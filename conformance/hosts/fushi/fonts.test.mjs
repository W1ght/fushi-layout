// 用实际锁定字体检查宿主样式与 WebKit 静态守卫的衔接，需先运行 fetch_fonts.mjs。
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { findFontProblems, loadLockedCoverage } from '../../reference/font_coverage.mjs';
import { HOST_LOCK_CSS } from './snapshot.mjs';

test('宿主锁定栈覆盖词典标记、数学字母、符号、emoji 与 CJK 扩展 B–F 区，未加载的字体仍然报错', () => {
  const coverage = loadLockedCoverage(fileURLToPath(new URL('../../fonts/fonts.css', import.meta.url)));
  const families = /font-family:\s*([^;!]+)/.exec(HOST_LOCK_CSS)?.[1];
  assert.ok(families);
  const usages = [{ families, text: '⧉𝐀🂡😀𠀀𪛖𫜴', where: '词典条目' }];
  const faces = [...coverage.keys()].map((family) => ({ family, status: 'loaded' }));
  assert.deepEqual(findFontProblems({ usages, faces, unknown: [] }, coverage), []);
  for (const name of ['fl noto sans math', 'fl noto sans symbols 2', 'fl noto emoji', 'fl plangothic p1']) {
    const missing = faces.filter((face) => face.family !== name);
    const problems = findFontProblems({ usages, faces: missing, unknown: [] }, coverage);
    assert.equal(problems.length, 1);
    assert.ok(problems[0].includes(name));
  }
});
