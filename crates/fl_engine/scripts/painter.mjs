// 公开矩阵和宿主命令使用同一个绘制端选择，不允许未知选项悄悄回退。
/** @param {string} name @param {string} platform @returns {string[]} */
export function painterFeatures(name = 'tiny-skia', platform = process.platform) {
  if (name === 'tiny-skia') return [];
  if (name !== 'windows-skia') throw new Error('未知绘制端 ' + name);
  if (platform !== 'win32') throw new Error('windows-skia 只适用于 Windows');
  return ['--features', 'fl_engine/windows-skia'];
}
