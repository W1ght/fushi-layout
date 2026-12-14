#!/usr/bin/env node
// 断行断点矩阵探针：生成「文本 × lang × line-break × word-break」矩阵（每条文本 135 组），
// 在 Chromium 中用 Range 逐标量测量断点，再调用 `fl-engine line-breaks` 逐组比对。
//
// 文本分两组（--set）：
//   dev      开发集：原 46 条 + 第二批中的 26 条（72 条，9,720 组），调规则只看这一组；
//   holdout  留出集：第二批的其余 24 条 + 一条独立样本（3,375 组），仅在最终验证时跑；
//   white-space  `line-break: anywhere` × `white-space`（normal / pre-wrap / break-spaces / pre-line）子矩阵。
//
// 用法（仓库根目录执行）：
//   cargo build --release -p fl_engine
//   node crates/fl_engine/scripts/line_break_probe.mjs --chrome <chrome-headless-shell>
//        [--zero-width] [--set dev|holdout|white-space] [--engine <fl-engine>]
//        [--baseline <修复前引擎输出.txt> | --baseline-engine <修复前 fl-engine>]
//        [--reuse-chrome <已有chrome输出.txt>] [--dump-chrome <输出.txt>]
//        [--dump-engine <输出.txt>] [--verbose]
//
// --zero-width 附加独立的行首复查：用同一份 Chromium width:0 结果对照 LB20a 重判后的断点，
// 并在有 --chrome 时对所有原始不一致的边界逐个做前缀宽度复测。保留默认的整段候选、
// --dump-engine、基线比较与退出码。此处不测量引擎字形；真实行结构另跑 layout_probe.mjs。
// --baseline-engine 指向另一份支持 `line-breaks --input <tsv>` 的可执行文件（旧版适配见 README），
// 与当前引擎读同一份 TSV，用来统计相对它的断点退步。
//
// 退步判定：先按 width:0 逐标量测量比对；退步边界再做定宽复测（见 verifyFitWidth），复测显示
// Chromium 在该处的断点与引擎一致的，归为 width:0 排版层差异单独列出（LAYOUT），其余为确认退步（REG）。
// 只给 --reuse-chrome 时无法复测，全部按退步计。
//
// 退出码：0 无确认退步（未给基线时恒为 0）；1 相对基线存在确认断点退步；2 用法或运行错误。

import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '..', '..', '..');

/** 46 条覆盖 CJK 禁则、UAX #14 LB19a、loose/CJ、拉丁/西里尔/阿拉伯/泰/韩/Emoji 的探针文本。 */
export const TEXTS = [
  '少女〜少年',
  '少女゠少年',
  'English“中文”English',
  '中“English”文字',
  '汉字“A”汉字',
  '中文“”中文',
  '‘单引号’测试',
  '测试——断行',
  'ぁあぃいっ',
  '略……略',
  '々々ゝゞヽヾ',
  'あ・い：う；え！お？か‼⁉',
  '価格￥100円',
  '100％の',
  '100°C',
  '日‐本–語',
  '中文”English',
  '中文’English',
  'English‘中文’测试',
  '「中文」“引号”（括号）',
  'He said “hello” to ‘them’ there.',
  'a“b”c',
  'x “y” z',
  '«Привет» мир — «да»',
  'Привет“мир”тест',
  'word,break.a(b)c',
  '1,000.50$ (USD) 25% [x]',
  'قال «مرحبا» للعالم',
  'قال“مرحبا”للعالم',
  'ภาษาไทย“คำ”ไทย',
  'ภาษาไทยเขียนติดกัน',
  '한국어“문장”입니다',
  '한국어〜문장',
  '「한국」어',
  '한국어 ‘문장’ 입니다',
  '中文 “English” 中文',
  '👨‍👩‍👧中文',
  '日本“A”語',
  'ア“イ”ウ',
  '中“文',
  '中”文',
  '“中文”',
  'English”中文',
  'a’s “quoted”',
  'co-operate re‐enter',
  'ﾀﾞｲｽ“ｶﾅ”ﾃｽﾄ',
];

/**
 * 第二批 50 条探针文本（希伯来、天城文、泰文组合标记、emoji 修饰符 / 旗帜、全角符号、
 * NBSP、ZWSP、软连字符、全角空格等），按下标奇偶分入开发集 / 留出集。
 * 例外：审查报告中已点名的 `น้ำใจดีมาก`、`שלום-עולם` 视为已见样本，与相邻条目对调后放进开发集。
 */
const SECOND_BATCH = [
  'สวัสดีครับ', 'น้ำใจดีมาก', 'กำลังเรียน', 'foo-bar/baz', 'x:y;z!w?', "it's fine", 'e.g.,test',
  '50%off', '$5.00USD', 'a[b]c{d}', 'abc…def', 'a—b—c', 'α-βγ', 'שלום-עולם', 'नमस्ते दुनिया',
  'क्षत्रियों', '👍🏽👍🏽中', '🇯🇵🇨🇳中', '안녕하세요', '100%입니다', '가나“다라”마', 'ーーー中', 'ゃゅょ',
  '中、文。字', '１２３円中', '€100中', '¥100中', '±5中', '中±5', '℃中', '10℃中', '《书名》中', '…中文',
  '中‥中', '中〜〜中', '"straight"中', '„German“text', '»x«中', '中「“A”」中', 'a\u00A0b\u00A0c',
  'a\u200Bb', 'co\u00ADop', '中\u3000文', '(中)A', 'A(中)', '中)A', '12:30中', '3.14中', '中・ア・イ',
  '日本語ｶﾀｶﾅﾃｽﾄ',
];
const SEEN_IN_REVIEW = new Set([1, 13]);
// 行结构探针已经测过的天城文不能再充当留出样本。保留所有原样本，另补一条独立文本。
const isDevIndex = (i) =>
  SECOND_BATCH[i] === 'क्षत्रियों' || SEEN_IN_REVIEW.has(i) || (i % 2 === 0 && !SEEN_IN_REVIEW.has(i + 1));

/** 开发集含审查和行结构验证中已经用过的样本。 */
export const DEV_TEXTS = [...TEXTS, ...SECOND_BATCH.filter((_, i) => isDevIndex(i))];
/** 独立留出集，仅用于最终验证。 */
export const HOLDOUT_TEXTS = [...SECOND_BATCH.filter((_, i) => !isDevIndex(i)), 'विद्यालय में पुस्तकें'];

/**
 * `line-break: anywhere` × `white-space` 子矩阵（--set white-space）：空白、U+3000 与其他
 * `Zs` 空格分隔符在可折叠 / 保留 / break-spaces 下是否悬挂。不含零宽字符：`width: 0` 时
 * 零宽字符本身放得下，测得的是排版层而非断点层。
 */
const WS_SEPARATORS = [' ', '\t', '\u3000', '\u00A0', '\u2002', '\u2009'];
export const WHITE_SPACE_TEXTS = [
  ...WS_SEPARATORS.flatMap((x) => [`a${x}b`, `a ${x}${x}b`, `a${x} b`, `中${x}文`]),
  'a\u3000 \u3000b',
  '中 \u3000文',
  '中\u3000 文',
];
export const WHITE_SPACES = ['normal', 'pre-wrap', 'break-spaces', 'pre-line'];

export const LANGS = ['zh-CN', 'zh-HK', 'ja', 'ko', 'en', 'ru', 'ar', 'th', ''];
export const LINE_BREAKS = ['auto', 'normal', 'strict', 'loose', 'anywhere'];
export const WORD_BREAKS = ['normal', 'break-all', 'keep-all'];

/** @param {string} msg @returns {never} */
function fail(msg) {
  console.error(msg);
  process.exit(2);
}

function parseArgs(argv) {
  const opt = {
    chrome: null,
    engine: null,
    baseline: null,
    baselineEngine: null,
    set: 'dev',
    reuseChrome: null,
    dumpChrome: null,
    dumpEngine: null,
    verbose: false,
    zeroWidth: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => argv[++i] ?? fail(`${a} 缺少参数`);
    if (a === '--chrome') opt.chrome = resolve(next());
    else if (a === '--engine') opt.engine = resolve(next());
    else if (a === '--baseline') opt.baseline = resolve(next());
    else if (a === '--baseline-engine') opt.baselineEngine = resolve(next());
    else if (a === '--set') opt.set = next();
    else if (a === '--reuse-chrome') opt.reuseChrome = resolve(next());
    else if (a === '--dump-chrome') opt.dumpChrome = resolve(next());
    else if (a === '--dump-engine') opt.dumpEngine = resolve(next());
    else if (a === '--verbose') opt.verbose = true;
    else if (a === '--zero-width') opt.zeroWidth = true;
    else fail(`未知参数：${a}`);
  }
  if (!['dev', 'holdout', 'white-space'].includes(opt.set)) fail(`--set 取值无效：${opt.set}`);
  if (opt.set === 'white-space' && (opt.baseline || opt.baselineEngine)) {
    fail('--set white-space 不支持基线（main 的引擎没有 line-break: anywhere 与 white-space 列）');
  }
  if (opt.baseline && opt.baselineEngine) fail('--baseline 与 --baseline-engine 只能给一个');
  if (!opt.chrome && !opt.reuseChrome) {
    fail('需要 --chrome <chrome-headless-shell>（或 --reuse-chrome <文件>）');
  }
  return opt;
}

/** 构造指定文本集的全部矩阵用例。 */
export function buildCases(set) {
  if (set === 'white-space') {
    // 可折叠模式下连续空白会先被折叠（CSS Text 3 §4.1.1），引擎断点函数只见到折叠后的文本，
    // 这类组合不比对。
    const collapsesRun = (t, ws) => (ws === 'normal' || ws === 'pre-line') && /[ \t]{2}/.test(t);
    return WHITE_SPACE_TEXTS.flatMap((t) =>
      WHITE_SPACES.filter((ws) => !collapsesRun(t, ws)).map((ws) => ({
        t,
        l: '',
        lb: 'anywhere',
        wb: 'normal',
        ws,
      })),
    );
  }
  const texts = set === 'holdout' ? HOLDOUT_TEXTS : DEV_TEXTS;
  const cases = [];
  for (const t of texts) {
    for (const l of LANGS) {
      for (const lb of LINE_BREAKS) {
        for (const wb of WORD_BREAKS) {
          cases.push({ t, l, lb, wb, ws: 'normal' });
        }
      }
    }
  }
  return cases;
}

/** @param {string} raw @returns {Set<number>} */
function parseBreaks(raw) {
  return new Set(raw.split(',').filter(Boolean).map(Number));
}

/** 将文本按标量下标断点集合拼成可读字符串（如 `a|b`）。 */
function formatBreaks(text, raw) {
  const cps = Array.from(text);
  const set = parseBreaks(raw);
  return cps.map((ch, i) => (set.has(i) ? '|' : '') + ch).join('');
}

/** 读取按行存储的断点文本（去除末尾空行与 CR）。 */
function readLines(path) {
  const raw = readFileSync(path, 'utf8').replace(/\r/g, '');
  const lines = raw.split('\n');
  if (lines.length > 0 && lines[lines.length - 1] === '') lines.pop();
  return lines;
}

/** 在 Chromium 无头进程中用 Range 逐标量测量全部用例断点。 */
function probeChrome(chromePath, cases, workDir) {
  const html = `<!DOCTYPE html><html><head><meta charset="utf-8"></head><body><pre id="out"></pre><script>
const cases=${JSON.stringify(cases)};
const res=[];
for (const c of cases){
  const d=document.createElement('div');
  d.style.cssText='width:0;font-size:16px;white-space:'+c.ws+';line-break:'+c.lb+';word-break:'+c.wb;
  if(c.l) d.lang=c.l;
  d.textContent=c.t;
  document.body.appendChild(d);
  const tn=d.firstChild;
  const cps=Array.from(c.t);
  let u=0;
  let prevTop=null;
  const br=[];
  cps.forEach((ch,i)=>{
    const r=document.createRange();
    r.setStart(tn,u);
    r.setEnd(tn,u+ch.length);
    const rs=r.getClientRects();
    if(rs.length){
      const top=rs[0].top;
      if(prevTop!==null && top>prevTop+0.5) br.push(i);
      prevTop=top;
    }
    u+=ch.length;
  });
  res.push(br.join(','));
  d.remove();
}
document.getElementById('out').textContent=res.join('\\n');
</script></body></html>`;
  return runChromePage(chromePath, html, workDir, 'probe.html', cases.length);
}

/** 用 `--dump-dom` 运行一页探针，返回 `#out` 中按行输出的结果（行数必须等于 expected）。 */
function runChromePage(chromePath, html, workDir, name, expected) {
  const pagePath = join(workDir, name);
  writeFileSync(pagePath, html, 'utf8');
  const r = spawnSync(
    chromePath,
    ['--headless', '--disable-gpu', '--user-data-dir=' + join(workDir, 'profile'), '--dump-dom', pathToFileURL(pagePath).href],
    { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 },
  );
  if (r.error) fail(`启动 Chromium 失败：${r.error.message}`);
  if (r.status !== 0) fail(`Chromium 退出码 ${r.status}：\n${r.stderr}`);
  const match = r.stdout.match(/<pre id="out">([\s\S]*?)<\/pre>/);
  if (!match) fail('Chromium 输出中未找到 #out 节点');
  const lines = match[1].replace(/\r/g, '').split('\n');
  if (lines.length !== expected) {
    fail(`Chromium 输出行数（${lines.length}）与用例数（${expected}）不一致`);
  }
  return lines;
}

/**
 * 定宽复测：`width: 0` 下每一行都溢出，Blink 的断行器会把行首上下文、HarfBuzz 字形簇等
 * 排版层因素混进断点（例如行首的连字符按 UAX #14 LB20a 词首连字符处理、组合标记并入基字
 * 的字形簇）。对每个待复测边界 k，把容器宽度设为前缀 [0, k) 的实测宽度 + 0.5px，让第一行
 * 恰好在 k 处可容纳：Chromium 第一处断点落在 k 即说明 k 是断行机会，否则不是。
 * 返回与 items 等长的布尔数组。前缀之后紧跟零宽字符（如组合标记）时宽度无法区分，复测
 * 结果记为 null（不采信）。
 */
function verifyFitWidth(chromePath, items, workDir) {
  if (items.length === 0) return [];
  const html = `<!DOCTYPE html><html><head><meta charset="utf-8"></head><body><pre id="out"></pre><script>
const items=${JSON.stringify(items)};
const res=[];
for (const c of items){
  const d=document.createElement('div');
  d.style.cssText='width:max-content;font-size:16px;white-space:'+c.ws+';line-break:'+c.lb+';word-break:'+c.wb;
  if(c.l) d.lang=c.l;
  d.textContent=c.t;
  document.body.appendChild(d);
  const tn=d.firstChild;
  const cps=Array.from(c.t);
  const unit=(n)=>cps.slice(0,n).join('').length;
  const rg=(a,b)=>{const r=document.createRange(); r.setStart(tn,unit(a)); r.setEnd(tn,unit(b)); return r;};
  const w=rg(0,c.k).getBoundingClientRect().width;
  const nextW=rg(c.k,c.k+1).getBoundingClientRect().width;
  if(nextW<1){ res.push('?'); d.remove(); continue; }
  d.style.width=(w+0.5)+'px';
  let prevTop=null, first=-1;
  for(let i=0;i<cps.length;i++){
    const rs=rg(i,i+1).getClientRects();
    if(!rs.length) continue;
    const top=rs[0].top;
    if(prevTop!==null && top>prevTop+0.5){ first=i; break; }
    prevTop=top;
  }
  res.push(first===c.k?'1':'0');
  d.remove();
}
document.getElementById('out').textContent=res.join('\\n');
</script></body></html>`;
  return runChromePage(chromePath, html, workDir, 'verify.html', items.length).map((v) =>
    v === '?' ? null : v === '1',
  );
}

/** 调用 `fl-engine line-breaks` 计算全部用例断点。 */
function probeEngine(enginePath, cases, workDir, withWhiteSpace = false, zeroWidth = false) {
  const tsvPath = join(workDir, 'cases.tsv');
  const cols = (c) => (withWhiteSpace ? [c.l, c.lb, c.wb, c.ws, c.t] : [c.l, c.lb, c.wb, c.t]);
  const tsv = cases.map((c) => cols(c).join('\t')).join('\n') + '\n';
  writeFileSync(tsvPath, tsv, 'utf8');
  const args = ['line-breaks', '--input', tsvPath, ...(withWhiteSpace ? ['--with-white-space'] : [])];
  if (zeroWidth) args.push('--zero-width');
  const r = spawnSync(enginePath, args, {
    cwd: repo,
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
  });
  if (r.error) fail(`启动引擎失败：${r.error.message}`);
  if (r.status !== 0) fail(`fl-engine line-breaks 失败（退出码 ${r.status}）：\n${r.stderr}`);
  const lines = r.stdout.replace(/\r/g, '').split('\n');
  if (lines.length > 0 && lines[lines.length - 1] === '') lines.pop();
  if (lines.length !== cases.length) {
    fail(`引擎输出行数（${lines.length}）与用例数（${cases.length}）不一致`);
  }
  return lines;
}

function resolveEngineBinary(explicitPath) {
  const exe = process.platform === 'win32' ? '.exe' : '';
  const engine = explicitPath ?? resolve(repo, process.env.CARGO_TARGET_DIR || 'target', 'release', `fl-engine${exe}`);
  if (!existsSync(engine)) fail(`找不到 ${engine}，请先 cargo build --release -p fl_engine 或指定 --engine`);
  return engine;
}

function writeOut(path, lines) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, lines.join('\n') + '\n', 'utf8');
}

function main() {
  if (process.argv.includes('--help')) {
    console.log('node line_break_probe.mjs --chrome <路径> [--set dev|white-space|holdout] [--baseline-engine <旧引擎>] [--zero-width]');
    console.log('默认比较整段候选与 Chromium 的零宽换行。--zero-width 额外重判行首连字符，并对原始差异逐个定宽验证。');
    console.log('使用 --reuse-chrome <文件> 且未传 --chrome 时，无法做定宽复查。留出集仅在冻结规则后运行一次。');
    return;
  }
  const opt = parseArgs(process.argv.slice(2));
  const cases = buildCases(opt.set);
  const enginePath = resolveEngineBinary(opt.engine);
  const workDir = mkdtempSync(join(tmpdir(), 'fl-lb-probe-'));

  try {
    const chromeLines = opt.reuseChrome
      ? readLines(opt.reuseChrome)
      : probeChrome(opt.chrome, cases, workDir);
    if (chromeLines.length !== cases.length) {
      fail(`Chrome 断点行数（${chromeLines.length}）与用例数（${cases.length}）不一致`);
    }
    if (opt.dumpChrome) writeOut(opt.dumpChrome, chromeLines);

    const engineLines = probeEngine(enginePath, cases, workDir, opt.set === 'white-space');
    if (opt.dumpEngine) writeOut(opt.dumpEngine, engineLines);

    const baselineLines = opt.baseline
      ? readLines(opt.baseline)
      : opt.baselineEngine
        ? probeEngine(opt.baselineEngine, cases, workDir)
        : null;
    if (baselineLines && baselineLines.length !== cases.length) {
      fail(`基线断点行数（${baselineLines.length}）与用例数（${cases.length}）不一致`);
    }

    const stats = {};
    const addStat = (key, matched, baseMatched) => {
      stats[key] ??= { total: 0, match: 0, baseMatch: 0 };
      stats[key].total++;
      if (matched) stats[key].match++;
      if (baseMatched) stats[key].baseMatch++;
    };

    const misses = new Map();
    /** @type {{ key: string, tag: string, item: object, engineBreak: boolean }[]} */
    const regItems = [];
    let fixBoundaryCount = 0;

    for (let i = 0; i < cases.length; i++) {
      const c = cases[i];
      const ch = chromeLines[i];
      const en = engineLines[i];
      const bf = baselineLines ? baselineLines[i] : null;
      const ok = en === ch;
      const baseOk = bf !== null && bf === ch;

      const bucket =
        opt.set === 'white-space' ? `anywhere/ws:${c.ws}` : c.lb === 'anywhere' ? `anywhere/${c.wb}` : c.wb;
      addStat(bucket, ok, baseOk);
      addStat(c.lb === 'anywhere' ? 'anywhere(合计)' : '非anywhere(合计)', ok, baseOk);
      addStat('总计', ok, baseOk);

      if (!ok) {
        const mk = `${bucket}\t${c.t}\tchrome=${formatBreaks(c.t, ch)}\tengine=${formatBreaks(c.t, en)}`;
        if (!misses.has(mk)) misses.set(mk, []);
        misses.get(mk).push(`${c.l || '-'}/${c.lb}/${c.ws}`);
      }

      if (bf !== null) {
        const cps = Array.from(c.t);
        const cs = parseBreaks(ch);
        const bs = parseBreaks(bf);
        const es = parseBreaks(en);
        for (let k = 1; k < cps.length; k++) {
          const cb = cs.has(k);
          const bb = bs.has(k);
          const eb = es.has(k);
          if (bb === cb && eb !== cb) {
            regItems.push({
              key: `${c.wb}\t${cps[k - 1]}${cb ? '|' : '×'}${cps[k]}\t(${c.t})`,
              tag: `${c.l || '-'}/${c.lb}`,
              item: { ...c, k },
              engineBreak: eb,
            });
          } else if (bb !== cb && eb === cb) {
            fixBoundaryCount++;
          }
        }
      }
    }

    console.log(`=== 断行矩阵探针汇总（${opt.set}，共 ${cases.length} 组）===`);
    const order = [
      'normal',
      'keep-all',
      'break-all',
      '非anywhere(合计)',
      'anywhere/normal',
      'anywhere/keep-all',
      'anywhere/break-all',
      ...WHITE_SPACES.map((ws) => `anywhere/ws:${ws}`),
      'anywhere(合计)',
      '总计',
    ];
    for (const k of order) {
      const s = stats[k];
      if (!s) continue;
      const baseStr = baselineLines ? `（基线 ${s.baseMatch}/${s.total}）` : '';
      console.log(`  ${k.padEnd(20)} ${s.match}/${s.total}${baseStr}`);
    }

    if (opt.zeroWidth) {
      const lines = probeEngine(enginePath, cases, workDir, opt.set === 'white-space', true);
      const matched = lines.filter((line, i) => line === chromeLines[i]).length;
      console.log('零宽行首复查（按组）：' + matched + '/' + cases.length);
      if (opt.chrome) {
        const checks = [];
        for (const [i, c] of cases.entries()) {
          if (chromeLines[i] === engineLines[i]) continue;
          const ch = parseBreaks(chromeLines[i]);
          const en = parseBreaks(engineLines[i]);
          for (const k of new Set([...ch, ...en])) {
            if (ch.has(k) !== en.has(k)) checks.push({ ...c, k, candidate: en.has(k) });
          }
        }
        const fit = verifyFitWidth(opt.chrome, checks, workDir);
        const same = fit.filter((value, i) => value === checks[i].candidate).length;
        const unknown = fit.filter((value) => value === null).length;
        console.log('原始差异定宽复查（按边界）：' + same + '/' + checks.length +
          ' 与整段候选一致，' + (checks.length - same - unknown) + ' 不一致，' + unknown + ' 无法判断');
      }
    }

    if (opt.verbose && misses.size > 0) {
      console.log('\n=== 与 Chromium 不一致的分组 ===');
      for (const [k, langs] of misses) {
        const preview = langs.slice(0, 6).join(', ') + (langs.length > 6 ? ' ...' : '');
        console.log(`  [${langs.length}] ${k}  {${preview}}`);
      }
    }

    if (baselineLines) {
      console.log(`\n相对基线边界变化（width:0）：退步 ${regItems.length} 处，修复 ${fixBoundaryCount} 处`);
      // 退步边界交给定宽复测区分「断点层退步」与「width:0 排版层差异」；没有 --chrome 时全部按退步计。
      const fit = opt.chrome ? verifyFitWidth(opt.chrome, regItems.map((r) => r.item), workDir) : [];
      const groups = { confirmed: new Map(), layout: new Map() };
      regItems.forEach((r, idx) => {
        const f = fit[idx];
        const kind = f !== undefined && f !== null && f === r.engineBreak ? 'layout' : 'confirmed';
        const g = groups[kind];
        if (!g.has(r.key)) g.set(r.key, new Set());
        g.get(r.key).add(r.tag);
      });
      const count = (g) => [...g.values()].reduce((n, s) => n + s.size, 0);
      if (opt.chrome) {
        console.log(
          `定宽复测：${count(groups.layout)} 处 Chromium 定宽排版与引擎一致（width:0 排版层差异，断点层无退步）；` +
            `确认断点退步 ${count(groups.confirmed)} 处`,
        );
      }
      for (const [k, tags] of groups.layout) console.log(`  LAYOUT ${k}  ${[...tags].join(' ')}`);
      for (const [k, tags] of groups.confirmed) console.log(`  REG ${k}  ${[...tags].join(' ')}`);
      if (groups.confirmed.size > 0) process.exitCode = 1;
    }
  } finally {
    rmSync(workDir, { recursive: true, force: true, maxRetries: 3 });
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) main();
