// Fushi 宿主对照 · 脱敏汇总：按「词典来源格式 × 宿主 × 失败机制」统计，外加「正常查词」一节与
// Yomitan structured-content 用到的 CSS 特性清单。
//
// 报告白名单：只出现通过数 / 计数、机制名、匿名词典编号（dNN）、来源格式、宿主名、差异类型名、
// CSS 属性名与关键字取值类、Fushi 的提交号。不出现词典名、词头、查询词、条目正文、标签、文件名、
// 元素标签名或任何来自条目内容的字符串（这些只在本机的 *.local.json 里）。

import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

import { MECHANISMS, STANDARD_COUNTER_STYLES, attribute, labelOf } from './classify.mjs';
import { HOSTS } from './snapshot.mjs';

const HOST_LABELS = /** @type {Record<string, string>} */ ({
  popup: '查词弹窗 480×480',
  'article-h': '翻阅整条阅读 · 横排 768×1024',
  'article-v': '翻阅整条阅读 · 竖排 768×1024',
});

const FORMAT_LABELS = /** @type {Record<string, string>} */ ({
  yomitan: 'Yomitan',
  mdx: 'MDX',
  'html-other': '其他 HTML（DSL / StarDict）',
  lookup: '正常查词（多词典混排）',
});

/** @param {number} a @param {number} b @returns {string} */
const ratio = (a, b) => (b === 0 ? '—' : `${a}/${b}（${((100 * a) / b).toFixed(1)}%）`);

/**
 * @param {Record<string, number>} m
 * @param {string} k
 * @param {number} [n]
 */
const bump = (m, k, n = 1) => {
  m[k] = (m[k] ?? 0) + n;
};

/**
 * 只允许安全记号进入报告（机制键、差异类型、CSS 属性名等）：字母、数字与少量符号。
 * @param {string} s
 * @returns {string}
 */
export function safeToken(s) {
  return /^[A-Za-z0-9:_@<>()\-.*/ ]{1,80}$/.test(s) ? s : 'redacted';
}

/** SC CSS 统计里允许出现的「前缀:取值」前缀（取值是 CSS 属性名的前缀与取值是关键字的前缀分开）。 */
const SC_PROPERTY_PREFIXES = new Set(['inline', 'styles.css']);
const SC_KEYWORD_PREFIXES = new Set(['display', 'position', 'vertical-align', 'writing-mode', 'list-style-type', 'white-space', 'text-decoration']);
const SC_BARE = new Set(['float', 'border', 'border-radius', 'background-image', 'pseudo::before', 'pseudo::after', 'inline-box-model', 'img', 'ruby', 'font-size-change', 'font-weight-change', 'styles.css:@media']);

/**
 * SC CSS 特性统计的白名单：只放行标准属性名（不含 `--*` 自定义属性）、标准关键字取值与固定记号；
 * 其余（自定义属性名、自定义 @counter-style 名等可能带出词典内容的记号）返回 null，统计时丢弃。
 * @param {string} k
 * @returns {string | null}
 */
export function scCssToken(k) {
  if (SC_BARE.has(k)) return k;
  const i = k.indexOf(':');
  if (i <= 0) return null;
  const prefix = k.slice(0, i);
  const value = k.slice(i + 1);
  if (SC_PROPERTY_PREFIXES.has(prefix)) {
    // 标准属性名：小写字母与单个连字符，可带厂商前缀（-webkit-*），不能是 --* 自定义属性。
    return /^-?[a-z]+(?:-[a-z]+)*$/.test(value) && !value.startsWith('--') ? k : null;
  }
  if (SC_KEYWORD_PREFIXES.has(prefix)) {
    if (prefix === 'list-style-type') return STANDARD_COUNTER_STYLES.has(value) || value === '<string>' ? k : null;
    return /^(?:[a-z]+(?:-[a-z]+)*)(?: [a-z]+(?:-[a-z]+)*)*$|^<length>$/.test(value) ? k : null;
  }
  return null;
}

/**
 * report 步骤。
 * @param {{ work: string, reportOut: string }} opt
 * @returns {void}
 */
export function writeReport(opt) {
  const results = JSON.parse(readFileSync(join(opt.work, 'results.local.json'), 'utf8'));
  const meta = JSON.parse(readFileSync(join(opt.work, 'export', 'dictionaries.local.json'), 'utf8'));
  const prov = existsSync(join(opt.work, 'provenance.local.json'))
    ? JSON.parse(readFileSync(join(opt.work, 'provenance.local.json'), 'utf8'))
    : {};
  /** @type {string[]} */
  const L = [];
  const push = (/** @type {string} */ s = '') => L.push(s);

  // ---- 每个结果补上机制归因 ----
  /** @type {Record<string, any>} */
  const scTotals = {};
  /** @type {Record<string, any>} */
  const scLookup = {};
  for (const r of results) {
    const ff = join(opt.work, 'features', r.host, `${r.id}.json`);
    const f = existsSync(ff) ? JSON.parse(readFileSync(ff, 'utf8')) : null;
    r.timedOut = f?.stable?.timedOut ?? false;
    r.parserFixCount = (f?.stable?.parserFixes ?? []).length;
    r.nestedAnchors = f?.stable?.nestedAnchors ?? 0;
    r.frames = f?.stable?.frames ?? 0;
    r.pageErrors = f?.stable?.errors ?? 0;
    r.cssomStyles = f?.stable?.cssomStyles ?? 0;
    if (f && r.host === 'popup') {
      const target = r.format === 'lookup' ? scLookup : r.format === 'yomitan' ? scTotals : null;
      if (target) {
        for (const [k, n] of Object.entries(f.scCss ?? {})) {
          target[k] ??= { cases: 0, count: 0 };
          target[k].cases++;
          target[k].count += Number(n);
        }
      }
    }
    r.judged = r.reference && (r.fidelity === 'exact' || r.fidelity === 'table-rowgroup') && r.pass !== null;
    if (r.judged && !r.pass) {
      if (r.engineError) r.mechanism = `engine-error:${r.engineError}`;
      else if (r.cause && f) {
        /** @type {Map<string, string[]>} */
        const byPath = new Map(f.features.map((/** @type {any} */ x) => [x.path, x.mechs]));
        r.mechanism = attribute(r.cause, byPath);
        r.causeDict = f.features.find((/** @type {any} */ x) => x.path === r.cause.path)?.dict ?? null;
        const c = r.content;
        if (c) {
          if (c.comparable === 0) {
            r.contentMechanism = 'content-width-differs';
            r.blockerMechanism = c.blockers.length
              ? attribute({ path: c.blockers[0], aspect: 'width' }, byPath)
              : 'unknown';
          }
          else if (c.pass) r.contentMechanism = 'content-pass';
          else if (c.cause) r.contentMechanism = attribute(c.cause, byPath);
          else r.contentMechanism = 'unknown';
        }
      } else r.mechanism = 'unknown';
    }
  }

  const formats = ['yomitan', 'mdx', 'html-other', 'lookup'];
  const hosts = Object.keys(HOSTS);
  const entryDicts = meta.dictionaries;
  const byFormat = (/** @type {string} */ fm) => entryDicts.filter((/** @type {any} */ d) => d.format === fm);

  push('# Fushi 宿主对照基线（fushi-layout 引擎 × Fushi 弹窗 WebView，L1）');
  push();
  push('> 本报告由 `conformance/hosts/fushi/run.mjs report` 生成，已脱敏：只含计数、机制名、匿名词典编号与 CSS 属性名，');
  push('> 不含词典名、词头、查询词、条目正文、标签或文件名。');
  push();
  push('## 环境');
  push();
  push(`- Fushi 弹窗资源（查词弹窗）：develop @ \`${String(prov.fushiCommit || '?').slice(0, 12)}\`（popup.html / popup.css / popup.js / dict-media.js / selection.js）`);
  if (results.some((r) => r.host.startsWith("article-"))) push(`- 翻阅整条阅读：mdx-browse 工作树 @ \`${String(prov.articleCommit || '?').slice(0, 12)}\`（PR #5140，\`__fushiSetArticle\`）`);
  push('- 查词管线：Fushi 工作区的 `fushi_dictionary`（FushiDicts FFI + `runLocalLookup + LookupDocument.toPopupJson`，与 app / 无头服务端同一条链），请使用与工作区匹配的 fushidicts_ffi');
  const engProv = existsSync(join(opt.work, 'engine-provenance.local.json'))
    ? JSON.parse(readFileSync(join(opt.work, 'engine-provenance.local.json'), 'utf8'))
    : {};
  push(`- 参考端：${safeToken(String(engProv.browser ?? '?'))}（实际使用的 \`--chrome\`，经 CDP Browser.getVersion 取得），\`conformance/reference/extract.mjs\`（\`--remote-debugging-pipe\`），DPR 1、16px、line-height normal`);
  push(`- 引擎：fl_engine @ \`${String(engProv.engineCommit || '?').slice(0, 12)}\`，\`--matrix-injection layer\`，断字数据取参考端 Chromium 的 hyphen-data`);
  push();

  push('## 导出规模');
  push();
  push('| 来源格式 | 词典数 | 条目 case |');
  push('|---|---:|---:|');
  for (const fm of ['yomitan', 'mdx', 'html-other']) {
    const ds = byFormat(fm);
    push(`| ${FORMAT_LABELS[fm]} | ${ds.length} | ${ds.reduce((a, d) => a + d.cases, 0)} |`);
  }
  const nLookup = results.filter((/** @type {any} */ r) => r.format === 'lookup' && r.host === 'popup').length;
  push(`| ${FORMAT_LABELS.lookup} | — | ${nLookup} |`);
  push();
  const missingMedia = entryDicts.reduce((a, d) => a + d.missingMedia, 0);
  push(`来源格式判定：Fushi 不落库来源（index.json 只有 format=3 的 Yomitan 包版本号，fushi.db 的 format_key 全是 \`yomichan\`），`);
  push('按条目形态判：glossary 为 JSON（structured-content）→ Yomitan；整段 HTML 且读音恒空 → MDX（importer.cpp 的 MDX 导入不写读音）。');
  push(`条目引用但 Fushi 取不到的媒体（\`FushiDicts.mediaFile\` 返回空，Fushi 里同样是坏图 / 空样式表）：${missingMedia} 处。`);
  push();

  // ---- 快照保真 ----
  push('## 快照保真（快照渲染 vs 原宿主页面渲染）');
  push();
  push('| 宿主 | 渲染定格成功 | 参考端可判 | L1 完全一致 | 仅无 tbody 表格行组差异 | 失真（排除） |');
  push('|---|---:|---:|---:|---:|---:|');
  for (const h of hosts) {
    const rs = results.filter((/** @type {any} */ r) => r.host === h);
    if (rs.length === 0) continue;
    const snap = rs.filter((/** @type {any} */ r) => r.snapshot).length;
    const ref = rs.filter((/** @type {any} */ r) => r.reference).length;
    const exact = rs.filter((/** @type {any} */ r) => r.fidelity === 'exact').length;
    const tbl = rs.filter((/** @type {any} */ r) => r.fidelity === 'table-rowgroup').length;
    const bad = rs.filter((/** @type {any} */ r) => r.fidelity === 'mismatch').length;
    push(`| ${HOST_LABELS[h]} | ${snap}/${rs.length} | ${ref}/${snap} | ${exact} | ${tbl} | ${bad} |`);
  }
  push();
  /** @type {Record<string, number>} */
  const badKinds = {};
  for (const r of results.filter((/** @type {any} */ r) => r.fidelity === 'mismatch')) {
    for (const [k, n] of Object.entries(r.fidelityKinds)) bump(badKinds, safeToken(k), Number(n));
  }
  if (Object.keys(badKinds).length) {
    const bad = results.filter((/** @type {any} */ r) => r.fidelity === 'mismatch');
    const nested = bad.filter((/** @type {any} */ r) => r.nestedAnchors > 0).length;
    push(`失真用例的差异类型：${Object.entries(badKinds).map(([k, n]) => `${k} ${n}`).join('，')}。`);
    const split = bad.filter((/** @type {any} */ r) => r.nestedAnchors > 0 && r.nestedAnchorSplit === true).length;
    push(`其中 ${nested}/${bad.length} 个含嵌套 \`<a>\`，${split} 个观察到内层链接变为外层链接的相邻兄弟，另 ${nested - split} 个未确认此结构变化（含旧结果未检测的用例）。快照用占位标签在两端恢复链接，保真仍以原始宿主 DOM 对照为准；该结构变化不一定是唯一原因，仍按失真排除。`);
    push();
  }
  /** @type {Record<string, number>} */
  const refErr = {};
  for (const r of results.filter((/** @type {any} */ r) => r.snapshot && !r.reference)) bump(refErr, safeToken(r.referenceError ?? 'missing'));
  if (Object.keys(refErr).length) {
    push(`参考端不可判（不计入引擎基线）：${Object.entries(refErr).map(([k, n]) => `${k} ${n}`).join('，')}。`);
    push('`font-fallback` = 条目里有锁定字体栈（含表情、数学、符号与扩展 B–F/I 后备）未能覆盖的文字，Chromium 落到系统字体。');
    /** @type {Record<string, number>} */
    const fb = {};
    for (const r of results) for (const f of r.referenceFallbackFonts ?? []) bump(fb, safeToken(f));
    if (Object.keys(fb).length) {
      push(`落到的系统字体（推断缺的字符区块；一个用例可落多个）：${Object.entries(fb).sort((a, b) => b[1] - a[1]).map(([k, n]) => `${k} ${n}`).join('，')}。`);
      push('（Cambria Math ≈ 数学符号区块，Segoe UI Symbol ≈ 杂项符号 / 装饰符号，SimSun-ExtB ≈ CJK 扩展 B 区汉字。）');
    }
    push();
  }
  const timeouts = results.filter((/** @type {any} */ r) => r.timedOut).length;
  const fixed = results.filter((/** @type {any} */ r) => r.parserFixCount > 0).length;
  push(`旧快照中渲染 20 秒内未稳定：${timeouts} 个；含脚本生成的无 tbody 表格（离线快照在排版前恢复原始行关系）：${fixed} 个。`);
  push();
  const withFrames = results.filter((/** @type {any} */ r) => r.snapshot && r.frames > 0);
  push(
    `**iframe 内部不参与比对**：fl-tree 提取只走主文档，iframe 只比外层盒。带 iframe（沙箱执行脚本的 MDX 条目）的用例 ${withFrames.length} 个` +
      `（${hosts.map((h) => `${HOST_LABELS[h]} ${withFrames.filter((/** @type {any} */ r) => r.host === h).length}`).join('，')}），它们的 iframe 内部排版不在本基线里。`,
  );
  const errCases = results.filter((/** @type {any} */ r) => r.snapshot && r.pageErrors > 0);
  push(
    `页面脚本错误（原宿主页面 window error 事件，主文档）：${errCases.length} 个用例共 ${errCases.reduce((a, r) => a + r.pageErrors, 0)} 次；` +
      `按宿主 ${hosts.map((h) => `${HOST_LABELS[h]} ${errCases.filter((/** @type {any} */ r) => r.host === h).length}`).join('，')}。`,
  );
  const cssom = results.filter((/** @type {any} */ r) => r.snapshot && r.cssomStyles > 0);
  push(
    `快照里的 \`<style>\` 保留原始 CSS 文本（不经 CSSOM 规整，引擎的 CSS 解析容错照样受测）；只有页面脚本经 CSSOM 改过规则、原文本已表达不了的样式表才退回 CSSOM 序列化：` +
      `${cssom.length} 个用例共 ${cssom.reduce((a, r) => a + r.cssomStyles, 0)} 个样式表。`,
  );
  push();

  // ---- 引擎基线 ----
  push('## 引擎基线（L1 0 差异通过数）');
  push();
  push(`| 来源格式 | ${hosts.map((h) => HOST_LABELS[h]).join(' | ')} |`);
  push(`|---|${hosts.map(() => '---:').join('|')}|`);
  for (const fm of formats) {
    const cells = hosts.map((h) => {
      const rs = results.filter((/** @type {any} */ r) => r.host === h && r.format === fm && r.judged);
      return rs.length ? ratio(rs.filter((/** @type {any} */ r) => r.pass).length, rs.length) : '—';
    });
    push(`| ${FORMAT_LABELS[fm]} | ${cells.join(' | ')} |`);
  }
  push();

  const measured = results.filter((/** @type {any} */ r) => r.pixels);
  if (measured.length) {
    const painters = new Set(measured.map((row) => row.pixels.painter ?? 'tiny-skia'));
    if (painters.size !== 1) throw new Error('同一轮 L2 报告中混入了多个绘制端');
    const painter = painters.has('windows-skia') ? 'windows-skia' : painters.has('tiny-skia') ? 'tiny-skia' : '未知';
    push('## 引擎 CPU 绘制 L2（' + painter + '）');
    push();
    push('只比较原宿主与快照 L1 完全一致的页面。参考图来自 Chromium 快照，CPU 绘制结果不能替代 Flutter 实机验收。');
    push();
    push('| 宿主 | 通过 / 总数 | 未能出图 | 失败像素数合计 |');
    push('|---|---:|---:|---:|');
    for (const h of hosts) {
      const rows = measured.filter((r) => r.host === h);
      if (!rows.length) continue;
      const passed = rows.filter((r) => r.pixels.pass).length;
      const missing = rows.filter((r) => r.pixels.failedPixels === null).length;
      const failed = rows.reduce((count, r) => count + (r.pixels.failedPixels ?? 0), 0);
      push('| ' + HOST_LABELS[h] + ' | ' + passed + '/' + rows.length + ' | ' + missing + ' | ' + failed + ' |');
    }
    push();
  }

  // ---- 机制分布 ----
  const failing = results.filter((/** @type {any} */ r) => r.judged && !r.pass);
  /** @param {any[]} rs @returns {Array<[string, number]>} */
  const tally = (rs) => {
    /** @type {Record<string, number>} */
    const m = {};
    for (const r of rs) bump(m, r.mechanism);
    return Object.entries(m).sort((a, b) => b[1] - a[1]);
  };
  const mechLabel = (/** @type {string} */ k) =>
    k.startsWith('engine-error:') ? `引擎报错退出：${safeToken(k.slice(13))}` : labelOf(safeToken(k));
  push('## 失败机制分布（每个失败用例按差异起因节点归一个机制）');
  push();
  push('起因节点：从根沿「子树里有差异的第一个子元素」下钻，停在自身位置 / 宽度不同、结构不同或自身文本排版不同的节点；');
  push('机制：该节点自身的计算样式特征（按优先级取一个），没有则取最近祖先上会改变子树排版的机制，再没有按差异形态兜底。');
  push();
  for (const fm of formats) {
    for (const h of hosts) {
      const rs = failing.filter((/** @type {any} */ r) => r.format === fm && r.host === h);
      if (rs.length === 0) continue;
      push(`### ${FORMAT_LABELS[fm]} × ${HOST_LABELS[h]}（失败 ${rs.length}）`);
      push();
      push('| 机制 | 用例数 |');
      push('|---|---:|');
      for (const [k, n] of tally(rs)) push(`| ${mechLabel(k)} | ${n} |`);
      push();
    }
  }
  push('### 全部宿主合计');
  push();
  push('| 机制 | 失败用例数 | 其中 Yomitan | 其中 MDX | 其中正常查词 |');
  push('|---|---:|---:|---:|---:|');
  for (const [k, n] of tally(failing)) {
    const c = (/** @type {string} */ fm) => failing.filter((/** @type {any} */ r) => r.mechanism === k && r.format === fm).length;
    push(`| ${mechLabel(k)} | ${n} | ${c('yomitan')} | ${c('mdx')} | ${c('lookup')} |`);
  }
  push();

  // ---- 词典内容相对对照 ----
  push('## 词典内容相对对照（辅助归因：排除弹窗外框的连带偏移）');
  push();
  push('外框一错，后面的坐标全跟着偏，上面的「第一个起因」几乎都落在外框上。这里对每个词典内容根（带 `data-dictionary` 的最外层元素），');
  push('两边宽度相同时把整棵子树平移到内容根原点，按同一容差重比，再对内容里的第一个起因归机制。只用于排修复顺序，不改变上面的 L1 通过判定。');
  push();
  const contentLabel = (/** @type {string} */ k) =>
    k === 'content-pass' ? '内容子树相对一致（只差外框偏移）' : k === 'content-width-differs' ? '内容根宽度就不同（外框给的可用宽度不同，不可比）' : mechLabel(k);
  for (const fm of formats) {
    for (const h of hosts) {
      const rs = failing.filter((/** @type {any} */ r) => r.format === fm && r.host === h && r.contentMechanism);
      if (rs.length === 0) continue;
      /** @type {Record<string, number>} */
      const m = {};
      for (const r of rs) bump(m, r.contentMechanism);
      push(`### ${FORMAT_LABELS[fm]} × ${HOST_LABELS[h]}（有内容根的失败用例 ${rs.length}）`);
      push();
      push('| 内容里的第一个起因 | 用例数 |');
      push('|---|---:|');
      for (const [k, n] of Object.entries(m).sort((a, b) => b[1] - a[1])) push(`| ${contentLabel(k)} | ${n} |`);
      push();
      const blocked = rs.filter((/** @type {any} */ r) => r.blockerMechanism);
      if (blocked.length) {
        /** @type {Record<string, number>} */
        const b = {};
        for (const r of blocked) bump(b, r.blockerMechanism);
        push(`内容根宽度不同的 ${blocked.length} 个用例，外框里第一个宽度不同的那一层的机制：${Object.entries(b).sort((x, y) => y[1] - x[1]).map(([k, n]) => `${mechLabel(k)} ${n}`).join('，')}。`);
        push();
      }
    }
  }

  // ---- 每部词典（匿名） ----
  push('## 每部词典（匿名编号，查词弹窗）');
  push();
  push('| 词典 | 来源格式 | 条目 | 参考端可判且保真 | 通过 | 主要失败机制 |');
  push('|---|---|---:|---:|---:|---|');
  for (const d of entryDicts) {
    const rs = results.filter((/** @type {any} */ r) => r.host === 'popup' && r.id.startsWith(`${d.anon}-`));
    const j = rs.filter((/** @type {any} */ r) => r.judged);
    const top = tally(j.filter((/** @type {any} */ r) => !r.pass))[0];
    push(`| ${d.anon} | ${FORMAT_LABELS[d.format] ?? d.format} | ${rs.length} | ${j.length} | ${j.filter((/** @type {any} */ r) => r.pass).length} | ${top ? `${mechLabel(top[0])}（${top[1]}）` : '—'} |`);
  }
  push();

  // ---- 正常查词 ----
  push('## 正常查词（Fushi 默认设置，全部启用词典按 order 混排，真实去变形 / 排序 / 去重管线）');
  push();
  const lk = results.filter((/** @type {any} */ r) => r.format === 'lookup' && r.host === 'popup');
  const lkJ = lk.filter((/** @type {any} */ r) => r.judged);
  push(`- 查询数 ${lk.length}（日文常用词 + 活用形 + 英文；查询词不入报告）；参考端可判且保真 ${lkJ.length}；引擎通过 ${ratio(lkJ.filter((/** @type {any} */ r) => r.pass).length, lkJ.length)}。`);
  const lkRefErr = {};
  for (const r of lk.filter((/** @type {any} */ r) => r.snapshot && !r.reference)) bump(lkRefErr, safeToken(r.referenceError ?? 'missing'));
  if (Object.keys(lkRefErr).length) push(`- 参考端不可判：${Object.entries(lkRefErr).map(([k, n]) => `${k} ${n}`).join('，')}。`);
  push(`- 失真排除：${lk.filter((/** @type {any} */ r) => r.fidelity === 'mismatch').length}；含无 tbody 表格：${lk.filter((/** @type {any} */ r) => r.parserFixCount > 0).length}。`);
  push();
  push('| 机制 | 失败查询数 | 起因落在 Yomitan 词典内容 | 起因落在 MDX 词典内容 | 起因在弹窗外框 / 条目头部 |');
  push('|---|---:|---:|---:|---:|');
  const fmtOf = Object.fromEntries(entryDicts.map((/** @type {any} */ d) => [d.anon, d.format]));
  for (const [k, n] of tally(lkJ.filter((/** @type {any} */ r) => !r.pass))) {
    const rs = lkJ.filter((/** @type {any} */ r) => !r.pass && r.mechanism === k);
    const y = rs.filter((/** @type {any} */ r) => r.causeDict && fmtOf[r.causeDict] === 'yomitan').length;
    const m = rs.filter((/** @type {any} */ r) => r.causeDict && fmtOf[r.causeDict] === 'mdx').length;
    const chrome = rs.filter((/** @type {any} */ r) => !r.causeDict).length;
    push(`| ${mechLabel(k)} | ${n} | ${y} | ${m} | ${chrome} |`);
  }
  push();

  // ---- Yomitan SC CSS 特性 ----
  const scTable = (/** @type {Record<string, any>} */ src, /** @type {number} */ denom) => {
    const rows = Object.entries(src)
      .flatMap(([k, v]) => {
        const t = scCssToken(k);
        return t === null ? [] : [/** @type {[string, any]} */ ([t, v])];
      })
      .filter(([k]) => k !== 'redacted')
      .sort((a, b) => b[1].cases - a[1].cases || b[1].count - a[1].count);
    push('| 特性 | 用到的用例数 | 出现次数 |');
    push('|---|---:|---:|');
    for (const [k, v] of rows) push(`| \`${k}\` | ${ratio(v.cases, denom)} | ${v.count} |`);
    push();
  };
  push('## Yomitan structured-content 用到的 CSS 特性（查词弹窗快照的生效样式统计）');
  push();
  push('统计范围：Yomitan 词典 glossary 里 `gloss-sc-*` 元素的计算样式（`display:*` 等取值类）、内联 style 属性名（`inline:*`，来自 SC JSON 的 style）、');
  push('以及词典 styles.css 里出现的属性名（`styles.css:*`）。只有属性名与关键字取值类，不含选择器与内容。');
  push();
  const nY = results.filter((/** @type {any} */ r) => r.host === 'popup' && r.format === 'yomitan' && r.snapshot).length;
  push(`### 按词典逐条抽样（${nY} 个 Yomitan 条目）`);
  push();
  scTable(scTotals, nY);
  push(`### 正常查词（${lk.filter((/** @type {any} */ r) => r.snapshot).length} 个查询）`);
  push();
  scTable(scLookup, lk.filter((/** @type {any} */ r) => r.snapshot).length);

  // ---- 修复顺序 ----
  push('## 建议修复顺序（按受影响的失败用例数，Yomitan 与正常查词优先）');
  push();
  const weight = (/** @type {string} */ k) =>
    failing.filter((/** @type {any} */ r) => r.mechanism === k && (r.format === 'yomitan' || r.format === 'lookup')).length * 2 +
    failing.filter((/** @type {any} */ r) => r.mechanism === k).length;
  const ranked = [...new Set(failing.map((/** @type {any} */ r) => r.mechanism))].sort((a, b) => weight(b) - weight(a));
  ranked.forEach((k, i) => push(`${i + 1}. ${mechLabel(k)}：失败 ${failing.filter((/** @type {any} */ r) => r.mechanism === k).length}（Yomitan ${failing.filter((/** @type {any} */ r) => r.mechanism === k && r.format === 'yomitan').length}，正常查词 ${failing.filter((/** @type {any} */ r) => r.mechanism === k && r.format === 'lookup').length}，MDX ${failing.filter((/** @type {any} */ r) => r.mechanism === k && r.format === 'mdx').length}）`));
  push();
  push('> 归因是「第一个起因」：修掉一个机制后，同一用例可能暴露下一个机制，通过数不会按表里的数字线性上涨。');
  push();

  // ---- 宿主替身与已知偏差 ----
  push('## 宿主替身与已知偏差');
  push();
  push('- 字体：Fushi 走系统字体（Hiragino / Yu Gothic / Meiryo…），对照只认锁定字体。宿主样式表末尾一条 `:is(*, #id)` + `!important` 的 font-family 覆盖，原页面与快照同样生效；词典自带字体（@font-face）也被覆盖。');
  push('- 动画 / 过渡时长归零（终态不变），否则快照重新加载会重放入场动画。');
  push('- `image://` 图片由导出的 data: URL 代替（取不到的同为坏图）；`dictmedia://` 词典样式表按原字节内联成 `<style>`（取不到的为空 `<style>`，等价于 Fushi 回 notFound），原页面与快照同为此形态；`getDictAsset` 桥返回导出的脚本文本，`_fushiLockBridge` 返回约定串。');
  push('- 静态设置段按 Fushi 默认偏好重写（浅色、M3E、玻璃宿主、列数 3、最大词头 10、折叠词典、界面缩放 1、词典字号 16）；主题色取 M3 基线色（颜色不影响 L1）。');
  push('- `__fushiDictionaryLanguages` 留空（Fushi 按 index.json 的语言字段填）：lang 标注退回 popup.js 的字符检测。');
  push('- 查词弹窗与阅读器内查词是同一个 DictionaryPopupWebView、同一默认尺寸（480×480），未单列宿主。');
  push('- 沙箱 iframe（带脚本的 MDX）：原页面里 iframe 内部受沙箱 CSP 限制用不了锁定字体（只影响 iframe 自报的高度）；快照把 iframe 内部定格进 srcdoc 并换成锁定字体，外层 iframe 盒的尺寸保持原页面的值。');
  push('- 离线宿主的直接行会在隔离副本上记录解析器补出的行组。两端先校验数字路径、父表格和行组内容，再在样式计算前还原为直接行，按原始页面完整比对。');
  push('- 非离线旧模式中，脚本直接挂在 `<table>` 下的 `<tr>`：HTML 语法表达不了，快照写成显式 `<tbody>`，Blink 在折叠边框下行 / 单元格几何差半个到一个边框。只有差异全是 `box_rect` / `cluster_rect`、全落在补出 tbody 的那一层（表格的行及其后代，不含表格自身与表格外），且每个坐标 / 尺寸差不超过 1px 时，才单列为「仅无 tbody 表格行组差异」，引擎对照以快照为准；超出的一律算失真。');
  push();

  // ---- WebKit 计划 ----
  push('## 后续：Mac 上的 WKWebView 对照计划（本阶段未做）');
  push();
  push('1. `ssh mac`：在 Mac 上跑同一套 export（Fushi 的 macOS fushidicts 动态库）或直接复用本机导出物（导出物只在本机目录，经 scp 拷过去，不入库）。');
  push('2. 宿主：Fushi macOS 弹窗走 `fushi-popup://` scheme + WKWebView；在真 app 里用 itest 驱动同一批 case，取 WebKit 侧 L1（同一提取脚本注入）。');
  push('3. 快照在 Safari / WKWebView 里重放，对比原页面 L1，验证快照对 WebKit 同样保真；再与 Chromium 参考答案对比，量化两个参考引擎的分歧，分歧大的机制在 divergences.toml 登记。');
  push('4. 不用本机 Playwright WebKit 代替。');
  push();

  mkdirSync(dirname(opt.reportOut), { recursive: true });
  writeFileSync(opt.reportOut, L.join('\n'));
  console.log(`[report] 写入 ${opt.reportOut}`);
  void MECHANISMS;
}
