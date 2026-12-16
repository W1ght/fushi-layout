// 只在本地阅读器回归里使用。传给页面的是抽样序号，原生首码点不注入参考端。
/** @param {number[]} offsets */
export function anchorExpression(offsets) {
  if (!Array.isArray(offsets) || offsets.length > 64 ||
      offsets.some((v, i) => !Number.isSafeInteger(v) || v < 0 || (i && v <= offsets[i - 1]))) {
    throw new Error('阅读位置样本无效');
  }
  return `(async () => {
    const reader = window.fushiReader;
    const units = window.fushiStudyUnits;
    const total = reader._textIndex().total;
    const offsets = ${JSON.stringify(offsets)};
    const locate = index => {
      const hit = reader.textNodeAtCharOffset(index);
      if (!hit || !reader.charOffsetInRange(index)) return null;
      const text = hit.node.textContent;
      const offset = units.unitStartOffset(text, hit.remaining);
      const cp = text.codePointAt(offset);
      if (cp === undefined) return null;
      const range = document.createRange();
      range.setStart(hit.node, offset);
      range.setEnd(hit.node, offset + (cp > 0xffff ? 2 : 1));
      const rects = [...range.getClientRects()].filter(r => r.width > 0 && r.height > 0);
      const drawn = rects.length > 0;
      const visible = rects.some(r => r.right > 0 && r.bottom > 0 && r.left < innerWidth && r.top < innerHeight);
      const el = hit.node.parentElement;
      if (!el || el.closest('rt,rp,rtc,script,style')) return null;
      const path = [];
      for (let n = el; n !== document.documentElement; n = n.parentElement) {
        if (!n.parentElement) return null;
        path.push(Array.prototype.indexOf.call(n.parentElement.children, n));
      }
      const base = reader.nodeStartOffsets.get(hit.node);
      if (!Number.isSafeInteger(base) || base + hit.remaining !== index) return null;
      return { index, cp, drawn, visible, path: path.reverse().join('/'),
        node: Array.prototype.indexOf.call(el.childNodes, hit.node), offset };
    };
    reader.buildNodeOffsets();
    const points = offsets.map(locate);
    const visits = [];
    if (offsets.length) {
      for (const n of [0, Math.floor(offsets.length / 2), offsets.length - 1, 0]) {
        const index = offsets[n];
        await reader.restoreToCharOffset(index);
        await new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
        const current = locate(index);
        const before = points[n];
        visits.push(Boolean(before && current && current.visible && current.path === before.path &&
          current.node === before.node && current.offset === before.offset && current.cp === before.cp));
      }
    }
    return { total, points, visits, bounds: !reader.charOffsetInRange(-1) &&
      !reader.charOffsetInRange(total) && reader.textNodeAtCharOffset(total) === null,
      mismatch: window.__flCalls.includes('onTextMapMismatch') };
  })()`;
}

// 按原始 DOM 的元素路径、文本节点序号和 UTF-16 偏移严格定位，不能用全文搜索代替。
/** @param {{total:number,anchors:[number,number][]}} study @param {any} live @param {any} root */
export function compareStudy(study, live, root, limit = 64) {
  const { total, anchors } = study;
  if (!Number.isInteger(limit) || limit < 1 || limit > 64) throw new Error('抽样上限无效');
  const size = Math.min(limit, total);
  if (!Number.isSafeInteger(total) || total < 0 || !Array.isArray(anchors) || anchors.length !== size ||
      anchors.some(([i, cp], n) => i !== (size === 1 ? 0 : Math.floor(n * (total - 1) / (size - 1))) ||
        !Number.isInteger(cp) || cp < 0 || cp > 0x10ffff || (cp >= 0xd800 && cp <= 0xdfff))) throw new Error('原生阅读位置样本不完整');
  /** @type {Map<string,any[]>} */
  const index = new Map();
  /** @param {any} el */
  function visit(el) {
    if (['rt', 'rp', 'rtc', 'script', 'style'].includes(el.tag)) return;
    for (const run of el.texts ?? []) {
      const key = el.path + ':' + run.node_index;
      if (index.has(key)) throw new Error('正文节点重复');
      index.set(key, run.clusters);
    }
    for (const child of el.children ?? []) visit(child);
  }
  visit(root);
  const valid = live?.total === total && live.bounds === true && live.mismatch === false &&
    Array.isArray(live.points) && live.points.length === anchors.length;
  const positions = new Set();
  let js = 0, engine = 0;
  for (const [n, [i, cp]] of anchors.entries()) {
    const p = live?.points?.[n];
    if (!p || p.index !== i || p.cp !== cp || p.drawn !== true ||
        typeof p.path !== 'string' || !Number.isSafeInteger(p.node) || p.node < 0 ||
        !Number.isSafeInteger(p.offset) || p.offset < 0) continue;
    const key = p.path + ':' + p.node + ':' + p.offset;
    if (positions.has(key)) continue;
    positions.add(key);
    js++;
    const run = index.get(p.path + ':' + p.node);
    if (run?.some(c => c.offset === p.offset && c.text.codePointAt(0) === cp &&
        c.rects.some(/** @param {any} r */ r => r.width > 0 && r.height > 0))) engine++;
  }
  const visits = Array.isArray(live?.visits) && live.visits.length === 4
    ? live.visits.filter(/** @param {boolean} v */ v => v === true).length : 0;
  return { valid, samples: size, js, engine, visits, pass: valid && size > 0 && visits === 4 && engine === size };
}
