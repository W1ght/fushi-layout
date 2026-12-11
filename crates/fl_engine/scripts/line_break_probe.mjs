#!/usr/bin/env node
// 断行断点矩阵探针：生成「文本 × lang × line-break × word-break」矩阵（6,210 组），
// 在 Chromium 中用 Range 逐标量测量断点，再调用 `fl-engine line-breaks` 逐组比对。
//
// 用法（仓库根目录执行）：
//   node crates/fl_engine/scripts/line_break_probe.mjs --chrome <chrome-headless-shell>
//        [--engine <fl-engine>] [--baseline <修复前引擎输出.txt>]
//        [--reuse-chrome <已有chrome输出.txt>] [--dump-chrome <输出.txt>]
//        [--dump-engine <输出.txt>] [--verbose]
//
// 退出码：0 无退步（未传 --baseline 时恒为 0）；1 相对 --baseline 存在断点退步；2 用法或运行错误。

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
    reuseChrome: null,
    dumpChrome: null,
    dumpEngine: null,
    verbose: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => argv[++i] ?? fail(`${a} 缺少参数`);
    if (a === '--chrome') opt.chrome = resolve(next());
    else if (a === '--engine') opt.engine = resolve(next());
    else if (a === '--baseline') opt.baseline = resolve(next());
    else if (a === '--reuse-chrome') opt.reuseChrome = resolve(next());
    else if (a === '--dump-chrome') opt.dumpChrome = resolve(next());
    else if (a === '--dump-engine') opt.dumpEngine = resolve(next());
    else if (a === '--verbose') opt.verbose = true;
    else fail(`未知参数：${a}`);
  }
  if (!opt.chrome && !opt.reuseChrome) {
    fail('需要 --chrome <chrome-headless-shell>（或 --reuse-chrome <文件>）');
  }
  return opt;
}

/** 构造全部矩阵用例。 */
export function buildCases() {
  const cases = [];
  for (const t of TEXTS) {
    for (const l of LANGS) {
      for (const lb of LINE_BREAKS) {
        for (const wb of WORD_BREAKS) {
          cases.push({ t, l, lb, wb });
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
  d.style.cssText='width:0;font-size:16px;white-space:normal;line-break:'+c.lb+';word-break:'+c.wb;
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
  const pagePath = join(workDir, 'probe.html');
  writeFileSync(pagePath, html, 'utf8');
  const r = spawnSync(
    chromePath,
    ['--headless', '--disable-gpu', '--dump-dom', pathToFileURL(pagePath).href],
    { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 },
  );
  if (r.error) fail(`启动 Chromium 失败：${r.error.message}`);
  if (r.status !== 0) fail(`Chromium 退出码 ${r.status}：\n${r.stderr}`);
  const match = r.stdout.match(/<pre id="out">([\s\S]*?)<\/pre>/);
  if (!match) fail('Chromium 输出中未找到 #out 节点');
  const lines = match[1].replace(/\r/g, '').split('\n');
  if (lines.length !== cases.length) {
    fail(`Chromium 输出行数（${lines.length}）与用例数（${cases.length}）不一致`);
  }
  return lines;
}

/** 调用 `fl-engine line-breaks` 计算全部用例断点。 */
function probeEngine(enginePath, cases, workDir) {
  const tsvPath = join(workDir, 'cases.tsv');
  const tsv = cases.map((c) => [c.l, c.lb, c.wb, c.t].join('\t')).join('\n') + '\n';
  writeFileSync(tsvPath, tsv, 'utf8');
  const r = spawnSync(enginePath, ['line-breaks', '--input', tsvPath], {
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
  if (explicitPath) {
    if (!existsSync(explicitPath)) fail(`找不到引擎可执行文件：${explicitPath}`);
    return explicitPath;
  }
  const b = spawnSync('cargo', ['build', '--release', '-q', '-p', 'fl_engine'], {
    cwd: repo,
    stdio: 'inherit',
  });
  if (b.status !== 0) fail('cargo build -p fl_engine 失败');
  const exe = process.platform === 'win32' ? '.exe' : '';
  return join(repo, 'target', 'release', `fl-engine${exe}`);
}

function writeOut(path, lines) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, lines.join('\n') + '\n', 'utf8');
}

function main() {
  const opt = parseArgs(process.argv.slice(2));
  const cases = buildCases();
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

    const engineLines = probeEngine(enginePath, cases, workDir);
    if (opt.dumpEngine) writeOut(opt.dumpEngine, engineLines);

    const baselineLines = opt.baseline ? readLines(opt.baseline) : null;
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
    const regBoundaries = new Map();
    let regBoundaryCount = 0;
    let fixBoundaryCount = 0;

    for (let i = 0; i < cases.length; i++) {
      const c = cases[i];
      const ch = chromeLines[i];
      const en = engineLines[i];
      const bf = baselineLines ? baselineLines[i] : null;
      const ok = en === ch;
      const baseOk = bf !== null && bf === ch;

      const bucket = c.lb === 'anywhere' ? `anywhere/${c.wb}` : c.wb;
      addStat(bucket, ok, baseOk);
      addStat(c.lb === 'anywhere' ? 'anywhere(合计)' : '非anywhere(合计)', ok, baseOk);
      addStat('总计', ok, baseOk);

      if (!ok) {
        const mk = `${bucket}\t${c.t}\tchrome=${formatBreaks(c.t, ch)}\tengine=${formatBreaks(c.t, en)}`;
        if (!misses.has(mk)) misses.set(mk, []);
        misses.get(mk).push(`${c.l || '-'}/${c.lb}`);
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
            regBoundaryCount++;
            const key = `${c.wb}\t${cps[k - 1]}${cb ? '|' : '×'}${cps[k]}\t(${c.t})`;
            if (!regBoundaries.has(key)) regBoundaries.set(key, new Set());
            regBoundaries.get(key).add(`${c.l || '-'}/${c.lb}`);
          } else if (bb !== cb && eb === cb) {
            fixBoundaryCount++;
          }
        }
      }
    }

    console.log(`=== 断行矩阵探针汇总（共 ${cases.length} 组）===`);
    const order = [
      'normal',
      'keep-all',
      'break-all',
      '非anywhere(合计)',
      'anywhere/normal',
      'anywhere/keep-all',
      'anywhere/break-all',
      'anywhere(合计)',
      '总计',
    ];
    for (const k of order) {
      const s = stats[k];
      if (!s) continue;
      const baseStr = baselineLines ? `（基线 ${s.baseMatch}/${s.total}）` : '';
      console.log(`  ${k.padEnd(20)} ${s.match}/${s.total}${baseStr}`);
    }

    if (opt.verbose && misses.size > 0) {
      console.log('\n=== 与 Chromium 不一致的分组 ===');
      for (const [k, langs] of misses) {
        const preview = langs.slice(0, 6).join(', ') + (langs.length > 6 ? ' ...' : '');
        console.log(`  [${langs.length}] ${k}  {${preview}}`);
      }
    }

    if (baselineLines) {
      console.log(`\n相对基线边界变化：退步 ${regBoundaryCount} 处，修复 ${fixBoundaryCount} 处`);
      if (regBoundaryCount > 0) {
        for (const [k, tags] of regBoundaries) {
          console.log(`  REG ${k}  ${[...tags].join(' ')}`);
        }
        process.exit(1);
      }
    }
  } finally {
    rmSync(workDir, { recursive: true, force: true });
  }
}

main();
