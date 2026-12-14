// Fushi 宿主对照 · 失败归类：从一条用例的全部 L1 差异里找「起因」节点，再按该节点（及最近的祖先）
// 的计算样式特征归到一个排版机制。只用结构信息（路径、差异类型、几何哪一维不同），不看任何文本内容。

/**
 * 机制：键 → 报告里的中文名。顺序即归因优先级（同一节点命中多个时取靠前的）。
 * 前面是「会改变子树排版方式」的机制，后面是只影响自身的细节，最后是常见但很少是起因的属性。
 */
export const MECHANISMS = /** @type {const} */ ([
  ['iframe', 'iframe（沙箱脚本条目）'],
  ['svg', '内联 SVG'],
  ['replaced-img', 'img 等替换元素'],
  ['form-control', '表单控件'],
  ['table', 'table 表格'],
  ['details-summary', 'details / summary'],
  ['grid', 'grid'],
  ['flex', 'flex'],
  ['multicol', '多列（column-*）'],
  ['float', 'float'],
  ['position-abs', 'position: absolute / fixed'],
  ['position-sticky', 'position: sticky'],
  ['position-relative-offset', 'position: relative 偏移'],
  ['transform', 'transform'],
  ['zoom', 'zoom'],
  ['vertical-writing', '竖排 writing-mode'],
  ['text-combine', '纵中横 text-combine-upright'],
  ['ruby', 'ruby 注音'],
  ['list-marker', '列表标记 ::marker'],
  ['pseudo-content', '::before / ::after 生成内容'],
  ['inline-box-model', '行内盒模型（inline 元素的 padding / border / margin）'],
  ['inline-block', 'inline-block / inline-flex 等原子行内盒'],
  ['vertical-align', 'vertical-align'],
  ['display-contents', 'display: contents'],
  ['line-clamp', '-webkit-line-clamp'],
  ['text-overflow', 'text-overflow: ellipsis'],
  ['white-space-pre', 'white-space: pre*'],
  ['nowrap', 'white-space: nowrap'],
  ['spacing', 'letter-spacing / word-spacing'],
  ['text-indent', 'text-indent'],
  ['justify', 'text-align: justify'],
  ['line-breaking', 'word-break / overflow-wrap / line-break'],
  ['aspect-ratio', 'aspect-ratio'],
  ['overflow-clip', 'overflow 裁剪 / 滚动容器'],
  ['min-max-size', 'min / max 尺寸约束'],
  ['border-box', 'box-sizing: border-box'],
]);

/** 会改变整个子树排版方式、可从祖先继承归因的机制。 */
export const CONTEXT_MECHANISMS = new Set([
  'iframe', 'table', 'grid', 'flex', 'multicol', 'float', 'position-abs', 'position-sticky', 'transform', 'zoom',
  'vertical-writing', 'ruby', 'list-marker', 'inline-box-model', 'inline-block', 'details-summary', 'line-clamp',
  'white-space-pre', 'nowrap', 'spacing', 'text-indent', 'justify', 'line-breaking',
]);

/** 找不到样式机制时按差异形态兜底的类别。 */
export const FALLBACK_LABELS = /** @type {const} */ ({
  'text-layout': '文本排版（断行 / 字形 / 行高，无特殊样式）',
  'block-layout': '块布局（宽高 / 外边距，无特殊样式）',
  'dom-structure': 'DOM 结构（元素 / 文本节点数不一致）',
});

/**
 * @typedef {{ kind: string, path?: string, index?: number, node_index?: number,
 *   reference?: any, actual?: any }} Mismatch
 * @typedef {{ path: string, aspect: 'structure' | 'text' | 'position' | 'width' | 'height' }} Cause
 */

/**
 * @param {string} p
 * @returns {string[]} 祖先路径（不含自身），由近到远
 */
export function ancestorsOf(p) {
  const out = [];
  let cur = p;
  while (cur !== '') {
    const i = cur.lastIndexOf('/');
    cur = i < 0 ? '' : cur.slice(0, i);
    out.push(cur);
  }
  return out;
}

/** @param {any} a @param {any} b @param {number} tol @returns {boolean} */
const near = (a, b, tol) => Math.abs(Number(a) - Number(b)) <= tol;

/**
 * 找差异的起因节点：从根往下，沿「子树里有差异的第一个子元素」下钻；遇到自身位置 / 宽度不同、
 * 结构不同或自身文本排版不同的节点就停（后代的差异视为它的后果）。只有高度不同则继续往下找。
 * @param {Mismatch[]} mismatches
 * @param {number} [tol]
 * @returns {Cause | null}
 */
export function findCause(mismatches, tol = 1 / 64) {
  /** @type {Map<string, Mismatch[]>} */
  const own = new Map();
  const marked = new Set();
  for (const m of mismatches) {
    if (m.kind === 'meta' || m.kind === 'path' || typeof m.path !== 'string') continue;
    if (!own.has(m.path)) own.set(m.path, []);
    own.get(m.path)?.push(m);
    marked.add(m.path);
    for (const a of ancestorsOf(m.path)) marked.add(a);
  }
  if (marked.size === 0) return null;
  let node = '';
  for (;;) {
    const mine = own.get(node) ?? [];
    if (mine.some((m) => m.kind === 'tag' || m.kind === 'missing_child' || m.kind === 'extra_child' || m.kind === 'text_nodes' || m.kind === 'clusters')) {
      return { path: node, aspect: 'structure' };
    }
    const box = mine.find((m) => m.kind === 'box_rect');
    if (box && box.reference && box.actual) {
      const r = box.reference;
      const a = box.actual;
      if (!near(r.x, a.x, tol) || !near(r.y, a.y, tol)) return { path: node, aspect: 'position' };
      if (!near(r.width, a.width, tol)) return { path: node, aspect: 'width' };
    }
    // 段数或逐段位置不同：断在哪一行 / 哪一栏变了，按位置类归因。
    if (mine.some((m) => m.kind === 'fragment_count' || m.kind === 'fragment_rect')) return { path: node, aspect: 'position' };
    if (mine.some((m) => m.kind === 'cluster_rect')) return { path: node, aspect: 'text' };
    const prefix = node === '' ? '' : `${node}/`;
    let best = -1;
    for (const p of marked) {
      if (!p.startsWith(prefix) || p === node) continue;
      const rest = p.slice(prefix.length);
      if (rest.includes('/')) continue;
      const i = Number(rest);
      if (best < 0 || i < best) best = i;
    }
    const next = best < 0 ? null : `${prefix}${best}`;
    if (next === null) return { path: node, aspect: box ? 'height' : 'text' };
    node = next;
  }
}

/**
 * 按起因节点与特征归到一个机制。
 * @param {Cause} cause
 * @param {Map<string, string[]>} mechsByPath 每个元素路径的机制特征
 * @returns {string}
 */
export function attribute(cause, mechsByPath) {
  const order = MECHANISMS.map(([k]) => k);
  const pick = (/** @type {string[]} */ ms, /** @type {boolean} */ contextOnly) => {
    const cands = ms.filter((m) => !contextOnly || CONTEXT_MECHANISMS.has(m));
    cands.sort((a, b) => order.indexOf(a) - order.indexOf(b));
    return cands[0] ?? null;
  };
  const self = pick(mechsByPath.get(cause.path) ?? [], false);
  if (self) return self;
  for (const a of ancestorsOf(cause.path)) {
    const m = pick(mechsByPath.get(a) ?? [], true);
    if (m) return m;
  }
  if (cause.aspect === 'structure') return 'dom-structure';
  if (cause.aspect === 'text') return 'text-layout';
  return 'block-layout';
}

/**
 * 机制键的中文名。
 * @param {string} key
 * @returns {string}
 */
export function labelOf(key) {
  const m = MECHANISMS.find(([k]) => k === key);
  if (m) return m[1];
  return FALLBACK_LABELS[/** @type {keyof typeof FALLBACK_LABELS} */ (key)] ?? key;
}

/**
 * @typedef {{ x: number, y: number, width: number, height: number }} Rect
 * @typedef {{ path: string, tag: string, rect: Rect, fragments?: Rect[], texts?: Array<{ node_index: number,
 *   clusters: Array<{ offset: number, text: string, rects: Rect[] }> }>, children?: BoxNode[] }} BoxNode
 * @typedef {{ roots: number, comparable: number, widthDiffers: number, blockers: string[], pass: boolean,
 *   mismatchCount: number, cause: Cause | null }} ContentDiff
 */

/**
 * 词典内容根：自身属于某部词典（features 里 dict 非空）而父元素不属于，且生成盒子（排除 display: none，
 * 例如同样带 data-dictionary 的词典 <style>）。
 * @param {Array<{ path: string, dict: string | null, display?: string }>} features
 * @returns {string[]}
 */
export function contentRoots(features) {
  const dictOf = new Map(features.map((f) => [f.path, f.dict]));
  return features
    .filter((f) => f.dict !== null && f.path !== '' && f.display !== 'none' && (dictOf.get(ancestorsOf(f.path)[0]) ?? null) === null)
    .map((f) => f.path);
}

/**
 * 词典内容的相对对照（辅助归因，不改变 L1 通过判定）：弹窗外框（flex 头部、分组、折叠）一错，
 * 后面所有坐标都跟着偏，第一个起因永远落在外框上，看不到词典内容自己缺什么机制。
 * 这里对每个内容根，在两边宽度相同的前提下，把整棵子树平移到内容根原点再按 fl-conformance diff
 * 的规则（同一容差）比较；宽度不同的内容根不可比，单独计数。
 * @param {BoxNode} ref
 * @param {BoxNode} act
 * @param {string[]} roots
 * @param {number} [tol]
 * @returns {ContentDiff}
 */
export function contentDiff(ref, act, roots, tol = 1 / 64) {
  /** @param {BoxNode} root @param {string} p @returns {BoxNode | null} */
  const at = (root, p) => {
    if (p === '') return root;
    let n = root;
    for (const i of p.split('/')) {
      n = n.children?.[Number(i)];
      if (!n) return null;
    }
    return n;
  };
  /** @param {Rect} a @param {Rect} b @param {Rect} oa @param {Rect} ob */
  const close = (a, b, oa, ob) =>
    Math.abs(a.x - oa.x - (b.x - ob.x)) <= tol &&
    Math.abs(a.y - oa.y - (b.y - ob.y)) <= tol &&
    Math.abs(a.width - b.width) <= tol &&
    Math.abs(a.height - b.height) <= tol;
  /** @type {Mismatch[]} */
  const out = [];
  /** @param {BoxNode} r @param {BoxNode} a @param {Rect} or @param {Rect} oa */
  const cmp = (r, a, or, oa) => {
    if (r.tag !== a.tag) {
      out.push({ kind: 'tag', path: r.path });
      return;
    }
    if (!close(r.rect, a.rect, or, oa)) out.push({ kind: 'box_rect', path: r.path, reference: r.rect, actual: a.rect });
    // fl-tree/2 逐段比对，规则同 crates/fl_conformance 的 diff：省略 fragments 记作 rect 一段。
    const rf = (r.fragments?.length ?? 0) > 1 ? r.fragments : [r.rect];
    const af = (a.fragments?.length ?? 0) > 1 ? a.fragments : [a.rect];
    if (rf.length !== af.length) {
      out.push({ kind: 'fragment_count', path: r.path, reference: rf.length, actual: af.length });
    } else if (rf.length > 1) {
      rf.forEach((f, index) => {
        if (!close(f, af[index], or, oa)) out.push({ kind: 'fragment_rect', path: r.path, index, reference: f, actual: af[index] });
      });
    }
    const rt = r.texts ?? [];
    const atx = a.texts ?? [];
    if (rt.length !== atx.length || rt.some((t, i) => t.node_index !== atx[i].node_index)) {
      out.push({ kind: 'text_nodes', path: r.path });
    } else {
      rt.forEach((t, i) => {
        const u = atx[i];
        if (t.clusters.length !== u.clusters.length || t.clusters.some((c, k) => c.text !== u.clusters[k].text)) {
          out.push({ kind: 'clusters', path: r.path, node_index: t.node_index });
          return;
        }
        t.clusters.forEach((c, k) => {
          const d = u.clusters[k];
          if (c.rects.length !== d.rects.length || c.rects.some((x, q) => !close(x, d.rects[q], or, oa))) {
            out.push({ kind: 'cluster_rect', path: r.path, node_index: t.node_index });
          }
        });
      });
    }
    const rc = r.children ?? [];
    const ac = a.children ?? [];
    for (let i = 0; i < Math.min(rc.length, ac.length); i++) cmp(rc[i], ac[i], or, oa);
    for (let i = ac.length; i < rc.length; i++) out.push({ kind: 'missing_child', path: r.path, index: i });
    for (let i = rc.length; i < ac.length; i++) out.push({ kind: 'extra_child', path: r.path, index: i });
  };
  let comparable = 0;
  let widthDiffers = 0;
  /** @type {string[]} */
  const blockers = [];
  for (const p of roots) {
    const r = at(ref, p);
    const a = at(act, p);
    if (!r || !a || r.tag !== a.tag) continue;
    if (Math.abs(r.rect.width - a.rect.width) > tol) {
      widthDiffers++;
      // 沿根到内容根的链找第一个宽度不同的祖先（含内容根自身）：外框里阻断内容对照的那一层。
      const parts = p.split('/');
      for (let k = 0; k <= parts.length; k++) {
        const q = parts.slice(0, k).join('/');
        const rq = at(ref, q);
        const aq = at(act, q);
        if (rq && aq && Math.abs(rq.rect.width - aq.rect.width) > tol) {
          blockers.push(q);
          break;
        }
      }
      continue;
    }
    comparable++;
    cmp(r, a, r.rect, a.rect);
  }
  return {
    roots: roots.length,
    comparable,
    widthDiffers,
    blockers: [...new Set(blockers)],
    pass: comparable > 0 && out.length === 0,
    mismatchCount: out.length,
    cause: findCause(out, tol),
  };
}

/** CSS Counter Styles 3 预定义计数样式与 list-style-type 关键字（白名单之外的都是词典自定义 @counter-style 名）。 */
export const STANDARD_COUNTER_STYLES = new Set(
  (
    'none disc circle square disclosure-open disclosure-closed decimal decimal-leading-zero arabic-indic armenian ' +
    'upper-armenian lower-armenian bengali cambodian khmer cjk-decimal devanagari georgian gujarati gurmukhi hebrew ' +
    'kannada lao malayalam mongolian myanmar oriya persian lower-roman upper-roman tamil telugu thai tibetan ' +
    'lower-alpha lower-latin upper-alpha upper-latin lower-greek hiragana hiragana-iroha katakana katakana-iroha ' +
    'cjk-earthly-branch cjk-heavenly-stem cjk-ideographic japanese-informal japanese-formal korean-hangul-formal ' +
    'korean-hanja-informal korean-hanja-formal simp-chinese-informal simp-chinese-formal trad-chinese-informal ' +
    'trad-chinese-formal ethiopic-numeric'
  ).split(' '),
);
