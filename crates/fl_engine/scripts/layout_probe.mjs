#!/usr/bin/env node
// 排版层探针：与 line_break_probe.mjs（断点层）互补，比较真实排版后的行结构与盒尺寸。
//
// 两类用例：
//   l1     只用锁定字体：参考端 extract.mjs 提取 → fl-engine 渲染 → fl-conformance diff（L1 全量比对，
//          三个 [[core]] 变体）。覆盖泰文 break-all / normal、line-break: anywhere 与 U+3000、正交流内在尺寸。
//   lines  文字没有锁定字体（天城文、希伯来文、emoji），无法过 extract.mjs 的字体守卫：Chromium 用系统字体、
//          引擎用锁定字体栈，只比较 `width: 0` 下每个字素簇占用的行和总行数，不比较像素宽度。
//
// 用法（仓库根目录执行）：
//   cargo build --release -p fl_engine -p fl_conformance
//   node crates/fl_engine/scripts/layout_probe.mjs --chrome <chrome-headless-shell> [--verbose]
//
// 用例、参考答案与引擎输出写在 conformance/out/layout-probe/ 下的独立目录。
//
// 退出码：0 全部一致；1 有不一致；2 用法或运行错误。

import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { resolveGlyphMetrics } from './glyph_metrics.mjs';


const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '..', '..', '..');
const exe = process.platform === 'win32' ? '.exe' : '';
// 参考端由本机 Chrome 提取，引擎按本机平台对应的字形度量后端对齐，并显式传 --glyph-metrics。
const glyphMetrics = resolveGlyphMetrics({ env: process.env.FL_GLYPH_METRICS, referencePlatform: process.platform });

function matrixArgs(v) {
  return [
    '--viewport', v.viewport, '--dpr', String(v.device_pixel_ratio),
    '--font-size', String(v.font_size_px), '--line-height', v.line_height,
    '--writing-mode', v.writing_mode, '--theme', v.theme, '--ui-scale', String(v.ui_scale),
  ];
}

/** L1 用例：只用锁定字体。 */
const L1_CASES = [
  {
    id: 'thai-break-all-w0',
    lang: 'th',
    css: 'body{margin:8px;font-family:var(--fl-font-thai)} div{width:0;word-break:break-all}',
    body: '<div>ภาษาไทยเขียน</div><div>น้ำใจดีมาก</div><div>กำลังเรียน</div>',
  },
  {
    id: 'thai-break-all-narrow',
    lang: 'th',
    css: 'body{margin:8px;font-family:var(--fl-font-thai)} p{width:70px;word-break:break-all}',
    body: '<p>ภาษาไทยเขียนติดกันโดยไม่มีช่องว่าง</p><p>น้ำใจดีมากกำลังเรียนหนังสือ</p>',
  },
  {
    id: 'thai-normal-narrow',
    lang: 'th',
    css: 'body{margin:8px;font-family:var(--fl-font-thai)} p{width:70px}',
    body: '<p>ภาษาไทยเขียนติดกันโดยไม่มีช่องว่าง</p><p>น้ำใจดีมากกำลังเรียนหนังสือ</p>',
  },
  {
    id: 'anywhere-ideographic-space',
    lang: 'zh-CN',
    css:
      'body{margin:8px;font-family:var(--fl-font-han-simplified)} div{line-break:anywhere} .w0{width:0} .n{width:40px}',
    body:
      '<div class="w0">中　文　字</div><div class="w0">中 　文</div>' +
      '<div class="n">中文　　字词句段</div><div class="n">一二三　四五六七</div>',
  },
  {
    id: 'orthogonal-horizontal-in-vertical',
    lang: 'zh-CN',
    css:
      'body{margin:8px;font-family:var(--fl-font-han-simplified)} section{writing-mode:vertical-rl}' +
      ' .h{writing-mode:horizontal-tb;width:50px} .hp{writing-mode:horizontal-tb;width:50px;padding:4px 6px;border:2px solid #333;margin:10px 3px}',
    body:
      '<section><div class="h">窗前风雨灯火微明</div><p>她低声</p></section><div>后续</div>' +
      '<section><div class="hp">窗前风雨灯火微明</div><p>她低声说</p></section><div>后续</div>',
  },
  {
    id: 'orthogonal-horizontal-auto-width',
    lang: 'zh-CN',
    css:
      'body{margin:8px;font-family:var(--fl-font-han-simplified)} section{writing-mode:vertical-rl}' +
      ' .h{writing-mode:horizontal-tb} .pct{writing-mode:horizontal-tb;width:50%}',
    body:
      '<section><div class="h">短句</div><p>竖排段落文字</p></section>' +
      '<section style="height:200px"><div class="h">窗前风雨灯火微明夜深人静</div></section>' +
      '<div style="width:300px"><section><div class="pct">窗前风雨灯火微明</div></section></div>',
  },
  {
    id: 'orthogonal-vertical-in-shrink-to-fit',
    lang: 'zh-CN',
    css:
      'body{margin:8px;font-family:var(--fl-font-han-simplified)} .v{writing-mode:vertical-rl;height:80px}' +
      ' .ib{display:inline-block;border:1px solid #333} .fx{display:flex}',
    body:
      '<div class="ib"><div class="v">窗前风雨灯火微明夜深</div></div>' +
      '<div class="fx"><div class="v">竖排一</div><div class="v">竖排文字二号</div></div>',
  },
  {
    // UAX #14 LB20a：行首连字符与后面的非 ASCII 字母同排；两侧都是 ASCII 时 Chromium 走 ASCII 表可断。
    id: 'hyphen-initial-break-all-w0',
    lang: 'ru',
    css:
      'body{margin:8px;font-family:var(--fl-font-cyrillic)} div{width:0;word-break:break-all}' +
      ' .th{font-family:var(--fl-font-thai),var(--fl-font-latin)}',
    body:
      '<div>аб-вг</div><div lang="en">ab-cd</div><div lang="en">ab-éc</div><div lang="en">a-1</div>' +
      '<div lang="en">ab-§c</div><div lang="en">\u2010éc</div><div lang="en">\u2010cd</div>' +
      '<div class="th" lang="th">ab-กขค</div>',
  },
  {
    id: 'cluster-split-zero-line-height',
    lang: 'th',
    css: 'body{margin:8px;font-family:var(--fl-font-thai)} div{width:0;word-break:break-all;line-height:0}',
    body: '<div>น้ำใจดีมาก</div>',
  },
  {
    id: 'ruby-line-cluster-split',
    lang: 'th',
    css: 'body{margin:8px;font-family:var(--fl-font-japanese),var(--fl-font-thai)} div{width:300px;word-break:break-all}',
    body: '<div><ruby>漢<rt>かん</rt></ruby>น้ำใจดีมาก</div>',
  },
  {
    id: 'ideographic-space-hang-normal',
    lang: 'ja',
    css: 'body{margin:8px;font-family:var(--fl-font-japanese)} p{width:64px}',
    body: '<p>日本語\u3000\u3000文章です</p><p>あいう\u3000えおかき</p>',
  },
];

/** 行结构用例：没有锁定字体的文字，只比 width:0 下的断行位置与行数。 */
const LINE_TEXTS = [
  ['thai', 'ภาษาไทยเขียน'],
  ['thai', 'น้ำใจดีมาก'],
  ['devanagari', 'नमस्ते दुनिया'],
  ['devanagari', 'क्षत्रियों'],
  ['hebrew', 'שלום-עולם'],
  ['hebrew', 'אב-גד שלום'],
  ['arabic-hyphen', 'ab-ثم'],
  ['khmer', 'ក្កខ្មែរ'],
  ['khmer', 'សួស្តី'],
  ['myanmar', 'ကျွန်တော်'],
  ['myanmar', 'မြန်မာ'],
  ['lao', 'ນ້ຳໃຈ'],
  ['lao', 'ພາສາລາວ'],
  ['emoji-zwj', '👨‍👩‍👧中文'],
  ['emoji-zwj', '🏳️‍🌈a👩🏽‍💻b'],
  ['emoji-modifier', '👍🏽👍🏽中'],
];
const LINE_MODES = [
  { name: 'normal', css: '' },
  { name: 'break-all', css: 'word-break:break-all' },
  { name: 'keep-all', css: 'word-break:keep-all' },
  { name: 'anywhere', css: 'line-break:anywhere' },
];

/** @param {string} msg @returns {never} */
function fail(msg) {
  console.error(msg);
  process.exit(2);
}

function parseArgs(argv) {
  const opt = { chrome: null, verbose: false };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => argv[++i] ?? fail(`${a} 缺少参数`);
    if (a === '--chrome') opt.chrome = resolve(next());
    else if (a === '--verbose') opt.verbose = true;
    else fail(`未知参数：${a}`);
  }
  if (!opt.chrome) fail('需要 --chrome <chrome-headless-shell>');
  return opt;
}

function run(cmd, args) {
  const r = spawnSync(cmd, args, { cwd: repo, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
  if (r.error) fail(`${cmd} 启动失败：${r.error.message}`);
  return r;
}

function page(caseDir, lang, css, body) {
  // 与仓库语料一致，用相对路径引用锁定字体样式表。
  const fontsHref = relative(caseDir, join(repo, 'conformance', 'fonts', 'fonts.css')).split(sep).join('/');
  return `<!DOCTYPE html>
<html lang="${lang}">
<head>
<meta charset="utf-8">
<title>layout probe</title>
<link rel="stylesheet" href="${fontsHref}">
<style>${css}</style>
</head>
<body>
${body}
</body>
</html>
`;
}

function engineArgs(html, v, out) {
  return [
    html, '--case-id', html.split(/[\\/]/).pop(), ...matrixArgs(v),
    '--matrix-injection', 'layer', '--glyph-metrics', glyphMetrics, '--out', out,
  ];
}

/** L1：参考端提取 + 引擎渲染 + fl-conformance diff。 */
function runL1(opt, work, engine, differ,variants) {
  const caseRoot = join(work, 'l1');
  mkdirSync(caseRoot, { recursive: true });
  for (const c of L1_CASES) writeFileSync(join(caseRoot, `${c.id}.html`), page(caseRoot, c.lang, c.css, c.body));
  const ref = join(work, 'l1-ref');
  const results = [];
  for (const v of variants) {
    const r = run(process.execPath, [
      join(repo, 'conformance', 'reference', 'extract.mjs'), '--chrome', opt.chrome, '--out', ref,
      '--case-root', caseRoot, '--concurrency', '1', ...matrixArgs(v), caseRoot,
    ]);
    if (r.status !== 0) fail(`参考端提取失败（${v.id}）：\n${r.stdout}\n${r.stderr}`);
    for (const c of L1_CASES) {
      const vid = v.id;
      const act = join(work, 'l1-engine', c.id, `${vid}.json`);
      mkdirSync(dirname(act), { recursive: true });
      const e = run(engine, engineArgs(join(caseRoot, `${c.id}.html`), v, act));
      let pass = false;
      let detail = '';
      if (e.status !== 0) detail = `引擎报错：${e.stderr}`;
      else {
        const d = run(differ, ['diff', join(ref, c.id, `${vid}.json`), act]);
        pass = d.status === 0;
        detail = d.stdout + d.stderr;
        if (!pass) writeFileSync(act.replace(/\.json$/, '.diff'), detail);
      }
      results.push({ id: c.id, vid, pass, detail });
    }
  }
  return results;
}

/** 行结构：两端都取每个字素簇的全部矩形。标量断点另由 line_break_probe 检查。 */
function runLines(opt, work, engine,first) {
  const dir = join(work, 'lines');
  mkdirSync(dir, { recursive: true });
  const cases = [];
  for (const [script, text] of LINE_TEXTS) for (const m of LINE_MODES) cases.push({ script, text, mode: m });
  const body = cases
    .map((c) => `<div style="width:0;${c.mode.css}">${c.text}</div>`)
    .join('\n');
  const css = 'body{margin:8px;font-family:var(--fl-font-latin)} div{line-height:20px}';
  const html = join(dir, 'lines.html');
  writeFileSync(html, page(dir, 'en', css, body));

  // Chromium：整簇取 Range，跨行时同一簇的多个片段可落在不同行。
  const probe = join(dir, 'chrome.html');
  writeFileSync(
    probe,
    readFileSync(html, 'utf8').replace(
      '</body>',
      `<pre id="out"></pre><script>
document.fonts.ready.then(()=>{
const res=[];
const segmenter=new Intl.Segmenter('und',{granularity:'grapheme'});
for (const d of document.querySelectorAll('body > div')){
  const tn=d.firstChild; let prev=null; const br=[];
  for (const {index,segment} of segmenter.segment(tn.data)){
    const r=document.createRange(); r.setStart(tn,index); r.setEnd(tn,index+segment.length);
    for (const [j,rect] of Array.from(r.getClientRects()).entries()){
      if(prev!==null&&rect.top>prev+0.5)br.push(index+(j?'+'+j:''));
      prev=rect.top;
    }
  }
  res.push(br.join(',')+';'+Math.round(d.getBoundingClientRect().height/20));
}
document.getElementById('out').textContent=res.join('\\n');});
</script></body>`,
    ),
  );
  const profile = mkdtempSync(join(dir, 'profile-'));
  const r = run(opt.chrome, ['--headless', '--disable-gpu', '--user-data-dir=' + profile, '--allow-file-access-from-files', '--virtual-time-budget=5000', '--dump-dom', pathToFileURL(probe).href]);
  rmSync(profile, { recursive: true, force: true, maxRetries: 3 });
  if (r.status !== 0) fail(`Chromium 行结构探针退出码 ${r.status}：${r.stderr}`);
  const m = r.stdout.match(/<pre id="out">([\s\S]*?)<\/pre>/);
  if (!m) fail(`Chromium 行结构探针没有输出：${r.stderr}`);
  const chrome = m[1].replace(/\r/g, '').split('\n');
  if (chrome.length !== cases.length) fail(`Chromium 行结构输出 ${chrome.length} 行，应为 ${cases.length}`);

  // 引擎：用 UTF-16 起点和簇内矩形序号标记换行，行数独立取盒高 / 行高。
  const out = join(dir, 'engine.json');
  const e = run(engine, engineArgs(html, first, out));
  if (e.status !== 0) fail(`引擎渲染行结构用例失败：${e.stderr}`);
  const tree = JSON.parse(readFileSync(out, 'utf8'));
  const bodyNode = tree.root.children.find((n) => n.tag === 'body');
  const divs = bodyNode.children.filter((n) => n.tag === 'div');
  if (divs.length !== cases.length) fail(`引擎输出 ${divs.length} 个 div，应为 ${cases.length}`);

  return cases.map((c, i) => {
    const node = divs[i];
    const clusters = (node.texts?.[0]?.clusters ?? []).filter((k) => k.rects.length > 0);
    const br = [];
    let prev = null;
    for (const k of clusters) {
      for (const [j, rect] of k.rects.entries()) {
        if (prev !== null && rect.y > prev + 0.5) br.push(k.offset + (j ? '+' + j : ''));
        prev = rect.y;
      }
    }
    const engine = `${br.join(',')};${Math.round(node.rect.height / 20)}`;
    return { id: `${c.script}/${c.mode.name}`, text: c.text, chrome: chrome[i], engine, pass: chrome[i] === engine };
  });
}

function fmt(text, spec) {
  const [br, lines] = spec.split(';');
  return `${text}（${lines} 行，换行位置 [${br}]）`;
}

function main() {
  const opt = parseArgs(process.argv.slice(2));
  if (!existsSync(join(repo, 'conformance', 'fonts', 'files'))) fail('缺锁定字体：先跑 node conformance/fonts/fetch_fonts.mjs');
  const release = resolve(repo, process.env.CARGO_TARGET_DIR || 'target', 'release');
  const engine = join(release, `fl-engine${exe}`);
  const differ = join(release, `fl-conformance${exe}`);
  if (!existsSync(engine) || !existsSync(differ)) {
    fail(`缺少 ${release} 下的引擎或比对程序，请先 cargo build --release -p fl_engine -p fl_conformance`);
  }
  const matrix = run(differ, ['matrix', 'conformance/matrix.toml', '--core-only', '--json']);
  if (matrix.status !== 0) fail(matrix.stderr);
  const variants = JSON.parse(matrix.stdout);
  if (!variants.length) fail('未定义核心组合');
  const root = join(repo, 'conformance', 'out', 'layout-probe');
  mkdirSync(root, { recursive: true });
  const work = mkdtempSync(join(root, 'run-'));
  console.log(`本轮输出：${relative(repo, work)}`);
  {
    const l1 = runL1(opt, work, engine, differ,variants);
    console.log('=== L1（锁定字体，三个 core 变体）===');
    for (const r of l1) {
      console.log(`${r.pass ? 'PASS' : 'FAIL'} ${r.id} ${r.vid}`);
      if (!r.pass && opt.verbose) console.log(r.detail.split('\n').slice(0, 12).map((l) => `    ${l}`).join('\n'));
    }
    const lines = runLines(opt, work, engine,variants[0]);
    console.log('\n=== 行结构（width:0，Chromium 系统字体 vs 引擎）===');
    for (const r of lines) {
      console.log(`${r.pass ? 'PASS' : 'FAIL'} ${r.id.padEnd(26)} chrome=${fmt(r.text, r.chrome)}  engine=${fmt(r.text, r.engine)}`);
    }
    const l1Pass = l1.filter((r) => r.pass).length;
    const linePass = lines.filter((r) => r.pass).length;
    console.log(`\nL1 ${l1Pass}/${l1.length}；行结构 ${linePass}/${lines.length}`);
    process.exit(l1Pass === l1.length && linePass === lines.length ? 0 : 1);
  }
}

main();
