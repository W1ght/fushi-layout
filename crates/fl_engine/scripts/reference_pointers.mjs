import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

// 每个矩阵组合独立记录。主语料与引擎回归来自不同浏览器进程，必须相互核对。
export function referencePointers(roots, variant, allowLegacy) {
  const values = roots.map(root => {
    const file = join(root, 'input', variant + '.pointers');
    if (!existsSync(file)) return null;
    const devices = readFileSync(file, 'utf8').trim();
    if (!/^(?:none|(?:fine|coarse)(?:_hover)?(?:,(?:fine|coarse)(?:_hover)?)?)$/.test(devices)) {
      throw new Error('参考端指针记录无效：' + file);
    }
    return devices;
  });
  if (!values.length || new Set(values).size !== 1) throw new Error('参考端指针记录不一致：' + variant);
  if (values[0] === null && !allowLegacy) throw new Error('未找到指针记录：' + variant);
  return values[0];
}
