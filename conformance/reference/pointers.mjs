// 在导航前的空白页读取，不运行测试内容提供的 matchMedia。只记录媒体查询能观察到的
// 能力组合，不推测设备类型或数量。第一项为主指针，其余只补齐 any-*。
/** @param {(query: string) => boolean} matches */
export function pointerList(matches) {
  const fine = matches('(pointer: fine)');
  const coarse = matches('(pointer: coarse)');
  const none = matches('(pointer: none)');
  const hover = matches('(hover: hover)');
  const anyFine = matches('(any-pointer: fine)');
  const anyCoarse = matches('(any-pointer: coarse)');
  const anyHover = matches('(any-hover: hover)');
  if (Number(fine) + Number(coarse) + Number(none) !== 1 ||
      matches('(hover: none)') === hover || matches('(any-hover: none)') === anyHover ||
      matches('(any-pointer: none)') === (anyFine || anyCoarse) ||
      (fine && !anyFine) || (coarse && !anyCoarse) || (hover && !anyHover) ||
      (none && (anyFine || anyCoarse || hover || anyHover))) {
    throw new Error('参考端指针能力矛盾或无法表示');
  }
  if (none) return 'none';
  const primary = fine ? 'fine' : 'coarse';
  const devices = [primary + (hover ? '_hover' : '')];
  if (anyFine && anyCoarse) {
    devices.push((fine ? 'coarse' : 'fine') + (anyHover && !hover ? '_hover' : ''));
  } else if (anyHover && !hover) {
    devices.push(primary + '_hover');
  }
  return devices.join(',');
}

export const POINTER_EXPRESSION = `(${pointerList.toString()})(q => matchMedia(q).matches)`;
