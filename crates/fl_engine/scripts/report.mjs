// 仅从本轮逐项记录生成报告。核心矩阵与扩展矩阵的分母分别统计，不能互相替代。
const GROUPS = {
  smoke:'文字冒烟', features:'文字特性', dict:'词典', interaction:'词典交互', regression:'引擎回归', wpt:'WPT',
};

function stats(rows) {
  const out = new Map();
  for (const r of rows) {
    const key = r.level + '/' + r.group;
    const count = out.get(key) ?? {pass:0,total:0};
    count.total++;
    if (r.pass) count.pass++;
    out.set(key,count);
  }
  return out;
}

function table(rows) {
  const counts = stats(rows);
  const score = key => {
    const c = counts.get(key);
    return c ? c.pass + '/' + c.total : '—';
  };
  const lines = ['| 用例 | L1 几何 | L2 CPU 画面 | L3 自绘 |','|---|---:|---:|---:|'];
  for (const [key,label] of Object.entries(GROUPS)) {
    const cols = ['L1','L2','L3'].map(level => score(level+'/'+key));
    if (cols.some(v => v !== '—')) lines.push('| ' + [label,...cols].join(' | ')+' |');
  }
  return lines.join('\n');
}

/** @param {Array<{id:string,core:boolean}>} variants @param {Array<object>} rows */
export function markdown(variants,rows,painter = null) {
  const ids = new Set(variants.map(v=>v.id));
  const core = new Set(variants.filter(v=>v.core).map(v=>v.id));
  const unique = new Set();
  const samples = new Map();
  const failed = new Map();
  for (const row of rows) {
    const variant = row.variant.replace(/-step[1-9]\d*$/,'');
    const key = JSON.stringify([row.level,row.group,row.id,row.variant]);
    if (!ids.has(variant) || unique.has(key) || typeof row.pass !== 'boolean') {
      throw new Error('重复或非法对照记录 '+key);
    }
    unique.add(key);
    const label = row.level + ' ' + row.id + row.variant.slice(variant.length);
    samples.set(label,(samples.get(label) ?? 0)+1);
    if (!row.pass) failed.set(label,(failed.get(label) ?? 0)+1);
  }
  if (!samples.size || [...samples.values()].some(n=>n!==ids.size)) throw new Error('各组合覆盖的用例不完整');
  const lines = ['# 排版引擎对照','',painter ? '绘制端为 '+painter+'。' : '本次仅比对几何。','',
    '本次共 '+ids.size+' 组矩阵，'+rows.length+' 项检查，'+rows.filter(r=>!r.pass).length+' 项不一致。CPU 绘制不能替代 Flutter 真机验收。','',
    '## 所选矩阵','',table(rows)];
  if (painter) {
    const frames = rows.filter(r => r.level === 'L2');
    if (!frames.length || frames.some(r => !Number.isSafeInteger(r.failedPixels) || r.failedPixels < 0 ||
        (r.failedPixels === 0) !== r.pass)) throw new Error('绘制端报告缺失或像素数无效');
    lines.push('', 'L2 共 ' + frames.length + ' 帧，失败物理像素合计 ' +
      frames.reduce((sum, frame) => sum + frame.failedPixels, 0) + '。');
  }
  if (core.size && ids.size!==core.size) lines.push('','## 其中的核心矩阵','',table(rows.filter(r=>core.has(r.variant.replace(/-step[1-9]\d*$/,'')))));
  if (failed.size) {
    lines.push('','## 未通过用例','','| 层级与用例 | 失败组合数 |','|---|---:|');
    for (const [label,n] of [...failed].sort(([a,x],[b,y])=>a.slice(0,2).localeCompare(b.slice(0,2)) || y-x || a.localeCompare(b))) {
      lines.push('| '+label.replaceAll('|','&#124;')+' | '+n+'/'+ids.size+' |');
    }
  }
  return lines.join('\n')+'\n';
}
