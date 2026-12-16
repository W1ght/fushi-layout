#!/usr/bin/env node
// L1 逐例几何、L2 CPU 画面、L3 引擎自绘 WPT。核心矩阵默认全跑，--full 增加两两覆盖。--jobs N 并发运行 N 个组合的引擎比对（默认 1）。
// --output-dir 把参考、转储、格子结果和报告放进同一目录，多轮对照互不覆盖；未给 --reference / --results 时取该目录下的默认位置。
// --glyph-metrics 指定参考答案来自哪个平台的字形度量后端；不给时取 FL_GLYPH_METRICS，再不给时本轮提取的参考答案
// 按本机平台推断，--skip-extract 复用的参考答案必须显式指定（见 glyph_metrics.mjs）。
// --extract-only 只提取参考答案（只构建 fl-conformance 以展开矩阵），--shard i/n 只提取矩阵第 i 片组合，
// 供 CI 把浏览器提取分到多台机器；之后在一处用 --skip-extract 对全部组合比对。
// 退出码 0 全过，1 对照失败，2 前置条件或工具错误。用法见 ../README.md。
import { Worker, isMainThread, parentPort, workerData } from 'node:worker_threads';
import { painterFeatures } from './painter.mjs';
import { markdown } from './report.mjs';
import { orderedJobs, parseBatch } from './ordered_jobs.mjs';
import { spawnSync } from 'node:child_process';
import { copyFileSync, mkdtempSync, existsSync, mkdirSync, readdirSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { formatVariantId } from '../../../conformance/reference/matrix_inject.mjs';
import { stepVariantId } from '../../../conformance/reference/steps.mjs';
import { resolveExecutable } from '../../../conformance/reference/proc.mjs';
import { loadCases } from '../../../conformance/corpus/wpt/wpt_manifest.mjs';
import { outputPaths } from './conformance_output.mjs';
import { referencePointers } from './reference_pointers.mjs';
import { resolveGlyphMetrics } from './glyph_metrics.mjs';
import { parseShard, shardVariants } from './shard.mjs';

const repo = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
const corpus = join(repo, 'conformance/corpus');
const regressionRoot = join(repo, 'crates/fl_engine/tests/corpus');
const SUITES = ['smoke', 'features', 'dict'];

/** @param {string} msg @returns {never} */
function fail(msg) {
  throw new Error(msg);
}

function parseArgs(argv) {
  const opt = {
    jobs: 1,
    painter: 'tiny-skia',
    chrome: null,
    extractor: join(repo, 'conformance', 'reference', 'extract.mjs'),
    reference: null,
    outputDir: null,
    injection: 'layer',
    hyphenData: null,
    concurrency: '1',
    skipExtract: false,
    extractOnly: false,
    shard: null,
    results: null,
    glyphMetrics: null,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => argv[++i] ?? fail(`${a} 缺参数`);
    if (a === '--chrome') opt.chrome = resolve(next());
    else if (a === '--extractor') opt.extractor = resolve(next());
    else if (a === '--reference') opt.reference = resolve(next());
    else if (a === '--matrix-injection') opt.injection = next();
    else if (a === '--hyphen-data') opt.hyphenData = resolve(next());
    else if (a === '--concurrency') opt.concurrency = next();
    else if (a === '--jobs') {
      const value = next();
      if (!/^[1-9]\d*$/.test(value) || !Number.isSafeInteger(Number(value))) fail('--jobs 必须是正整数：' + value);
      opt.jobs = Number(value);
    }
    else if (a === '--painter') opt.painter = next();
    else if (a === '--full') opt.full = true;
    else if (a === '--geometry-only') opt.geometryOnly = true;
    else if (a === '--skip-extract') opt.skipExtract = true;
    else if (a === '--extract-only') opt.extractOnly = true;
    else if (a === '--shard') opt.shard = parseShard(next());
    else if (a === '--output-dir') opt.outputDir = resolve(next());
    else if (a === '--results') opt.results = resolve(next());
    else if (a === '--glyph-metrics') opt.glyphMetrics = next();
    else fail(`未知参数 ${a}`);
  }
  if (opt.injection !== 'layer') fail('七维对照必须使用 layer，旧版注入只适用于单页重放');
  if (!/^[1-9]\d*$/.test(opt.concurrency)) fail(`--concurrency 必须是正整数：${opt.concurrency}`);
  if (!opt.skipExtract && !opt.chrome) fail('需要 --chrome（或 --skip-extract 复用已有参考答案）');
  if (opt.extractOnly && opt.skipExtract) fail('--extract-only 与 --skip-extract 不能同时使用');
  // 引擎比对、批量格子与只升不降守卫都要覆盖全部组合，分片只用于提取。
  if (opt.shard && !opt.extractOnly) fail('--shard 只能与 --extract-only 一起使用');
  // 本轮提取的参考答案由本机 Chrome 生成，参考端平台即本机平台。
  opt.glyphMetrics = resolveGlyphMetrics({ explicit: opt.glyphMetrics, env: process.env.FL_GLYPH_METRICS,
    referencePlatform: opt.skipExtract ? null : process.platform });
  if (!opt.hyphenData && opt.chrome) {
    const d = join(dirname(opt.chrome), 'hyphen-data');
    if (existsSync(d)) opt.hyphenData = d;
  }
  return { ...opt, ...outputPaths(join(repo, 'conformance', 'out'), opt) };
}

/** 列出 root 下（限 dirs 子目录）全部 .html，返回相对 root 的 POSIX 路径。 */
function listCases(root, dirs) {
  const out = [];
  const walk = (dir) => {
    for (const name of readdirSync(dir).sort()) {
      const p = join(dir, name);
      if (statSync(p).isDirectory()) walk(p);
      else if (name.endsWith('.html')) out.push(relative(root, p).split(sep).join('/'));
    }
  };
  for (const d of dirs) if (existsSync(d)) walk(d);
  return out;
}

function run(cmd, args, quiet = false) {
  const r = spawnSync(cmd, args, { cwd: repo, encoding: 'utf8', maxBuffer: 32*1024*1024, stdio: quiet ? 'pipe' : 'inherit' });
  if (r.error) fail(`${cmd} 启动失败：${r.error.message}`);
  return r;
}

function compare(differ, args) {
  const result = run(differ,args,true);
  if (![0,1].includes(result.status)) fail(args.join(' ') + '\n' + result.stderr);
  return result;
}

/** 每个组合仅启动步骤读取、渲染、对照三个进程。完整性按行数、索引和退出码三重核对。 */
function bulk(cmd, requests, engine = false) {
  if (!requests.length) return [];
  const input = requests.map(args => JSON.stringify(args)).join('\n') + '\n';
  const r = spawnSync(cmd,['--batch-jsonl'],{cwd:repo,encoding:'utf8',input,maxBuffer:32*1024*1024});
  if (r.error) fail(cmd + ' 启动失败：' + r.error.message);
  if (![0,engine ? 2 : 1].includes(r.status)) fail(cmd + ' 批处理失败 ' + r.stderr);
  const rows = parseBatch(r.stdout,requests.length,r.status,engine);
  return rows;
}

function checkVariant({v, opt, groups, engine, differ, root, wpt}) {
  const failures = [];
  const vid = v.id;
  const common = matrixArgs(v);
  common.push('--pointers',opt.pointers[vid] ?? 'none','--matrix-injection',opt.injection,'--glyph-metrics',opt.glyphMetrics);
  const frames = [];
  const checks = [];
  const dicts = groups.filter(g => g.root === corpus).flatMap(g => g.cases.filter(id => id.startsWith('dict/')));
  const counts = bulk(engine,dicts.map(id => [join(corpus,id),'--scripts','--step-count',...common]),true);
  const steps = new Map(dicts.map((id,i) => {
    if (counts[i].status || !Number.isSafeInteger(counts[i].count) || counts[i].count < 0) {
      fail(id + ' 交互步骤读取失败 ' + (counts[i].error ?? '步数非法'));
    }
    return [id,counts[i].count];
  }));

  function plan(g,id,step = 0) {
    const variant = stepVariantId(vid,step);
    const stem = join(g.out,id.slice(0,-5),variant);
    mkdirSync(dirname(stem),{recursive:true});
    for (const ext of ['.json','.png','.diff','.pixel.json']) rmSync(stem+ext,{force:true});
    const args = [join(g.root,id),'--case-id',id,...common,'--out',stem+'.json'];
    if (id.startsWith('dict/') && g.root === corpus) args.push('--scripts');
    if (step) args.push('--step',String(step));
    if (!opt.geometryOnly) args.push('--painter',opt.painter,'--png-out',stem+'.png');
    if (opt.hyphenData) args.push('--hyphen-data',opt.hyphenData);
    const frame = {stem,id,variant,args};
    frames.push(frame);
    return frame;
  }

  for (const g of groups) {
    for (const id of g.cases) {
      // 步数取自脚本加载后的 DOM，缺失最后一步时也报错。
      const count = g.root === corpus ? (steps.get(id) ?? 0) : 0;
      for (let step=0; step<=count; step++) {
        const variant = stepVariantId(vid,step);
        const ref = join(g.reference,id.slice(0,-5),variant);
        if (!existsSync(ref+'.json') || (!opt.geometryOnly && !existsSync(ref+'.png'))) fail('缺参考答案 ' + ref);
        // plan 会先删掉本组合的旧产物；被测输出与参考答案是同一个文件时直接报错，不能删掉参考答案。
        const act = join(g.out,id.slice(0,-5),variant)+'.json';
        if (existsSync(act) && realpathSync(act) === realpathSync(ref+'.json')) fail('被测输出与参考答案指向同一个文件 ' + ref);
        const frame = plan(g,id,step);
        const group = step ? 'interaction' : g.root === corpus ? id.split('/')[0] : g.name;
        const stem = frame.stem;
        checks.push({level:'L1', group,id,variant, frames:[frame],
          args:['diff',ref+'.json',stem+'.json','--report',stem+'.diff']});
        if (!opt.geometryOnly) checks.push({level:'L2',group,id,variant,frames:[frame],
          args:['pixel-diff',ref+'.png',stem+'.png','--layout',ref+'.json','--report',stem+'.pixel.json']});
      }
    }
  }
  if (!opt.geometryOnly) {
    const g = {root:corpus,out:join(root,'engine')};
    const pages = new Map();
    for (const c of wpt) {
      if (c.match_type !== 'match') fail('未知 WPT 关系 ' + c.id);
      const [test,ref] = [c.test,c.reference].map(path => {
        const id = 'wpt/'+path;
        if (!pages.has(id)) pages.set(id,plan(g,id));
        return pages.get(id);
      });
      // 浏览器自身的已知失败不豁免引擎。
      checks.push({level:'L3',group:'wpt',id:c.id,variant:vid,frames:[test,ref],
        args:['pixel-diff',ref.stem+'.png',test.stem+'.png','--exact']});
    }
  }

  const rendered = bulk(engine,frames.map(f => f.args),true);
  frames.forEach((frame,i) => {
    const {id,variant,stem} = frame;
    const {status,error} = rendered[i];
    frame.ok = status === 0;
    if (!frame.ok) {
      failures.push({id,variant,status});
      writeFileSync(stem+'.diff',error + '\n');
    } else if (!existsSync(stem+'.json') || (!opt.geometryOnly && !existsSync(stem+'.png'))) {
      fail('渲染器未写出完整结果 ' + stem);
    }
  });
  const ready = checks.filter(c => c.frames.every(frame => frame.ok));
  const compared = bulk(differ, ready.map(c => c.args));
  ready.forEach((check,i) => {check.row = compared[i];});
  const results = checks.map(({level,group,id,variant,row}) => {
    const record = {level,group,id,variant,pass:row?.status===0};
    if (level !== 'L1') {
      if (row && (!Number.isSafeInteger(row.failedPixels) || row.failedPixels<0 ||
            (row.failedPixels===0) !== record.pass)) fail('像素报告与退出码不符 ' + id);
      record.failedPixels = row?.failedPixels ?? null;
    }
    return record;
  });
  return {results,failures};
}

/** 展开本轮矩阵（核心或两两覆盖）。 */
function expandMatrix(opt,differ) {
  const matrix = run(differ, ['matrix', 'conformance/matrix.toml', '--json', ...(opt.full ? [] : ['--core-only'])], true);
  if (matrix.status !== 0) fail(matrix.stderr);
  const variants = JSON.parse(matrix.stdout);
  if (!variants.length) fail('矩阵为空');
  return variants;
}

/** 组合编号不重复，且与参考端按七个维度拼出的编号一致。 */
function validateVariants(variants) {
  const ids = new Set();
  for (const v of variants) {
    if (ids.has(v.id)) fail('重复的组合编号 ' + v.id);
    ids.add(v.id);
    if (v.id !== formatVariantId({ vw:v.viewport_width, vh:v.viewport_height, dpr:v.device_pixel_ratio,
        fontSize:v.font_size_px, lineHeight:v.line_height, writingMode:v.writing_mode, theme:v.theme, uiScale:v.ui_scale })) {
      fail('参考端与矩阵的组合编号不一致 ' + v.id);
    }
  }
}

/** 语料与引擎回归样例两组；root 只决定被测输出位置，提取只用到 reference。 */
function caseGroups(opt,root) {
  const groups = [
    { name: 'corpus', root: corpus, inputs: SUITES.map(s => join(corpus,s)), reference: opt.reference, out: join(root,'engine') },
    { name: 'regression', root: regressionRoot, inputs: [regressionRoot], reference: join(opt.reference,'fl_engine-regression'), out: join(root,'engine-regression') },
  ];
  for (const g of groups) {
    g.cases = listCases(g.root,g.inputs);
    if (!g.cases.length) fail(g.name + ' 没有用例');
  }
  return groups;
}

/** 浏览器端逐组合提取。--jobs 仅并发引擎侧，不放大 --concurrency。 */
function extractReferences(opt,variants,groups) {
  for (const v of variants) {
    for (const g of groups) {
      const caseRoot = g.root === regressionRoot ? ['--case-root',g.root] : [];
      const r = run(process.execPath,[opt.extractor,'--chrome',opt.chrome,'--out',g.reference,'--record-pointers',...caseRoot,
        '--concurrency',opt.concurrency,...matrixArgs(v),...g.inputs]);
      if (r.status !== 0) fail('提取失败 ' + v.id + ' ' + g.name);
    }
  }
}

/** --extract-only：只把（本片）组合的参考答案写进 --reference，不运行引擎。 */
function extractOnly(opt,differ) {
  const all = expandMatrix(opt,differ);
  validateVariants(all);
  const variants = shardVariants(all,opt.shard);
  const label = opt.shard ? `第 ${opt.shard.index}/${opt.shard.count} 片` : '全部';
  console.log(`提取${label}组合：${variants.map(v => v.id).join(' ') || '（无）'}`);
  extractReferences(opt,variants,caseGroups(opt,dirname(opt.results)));
  return 0;
}

async function checkAll(opt,engine,differ) {
  const variants = expandMatrix(opt,differ);
  // 与 outputPaths 一致：给了 --output-dir 时产物都在该目录，只给 --results 时沿用其父目录。
  const root = opt.outputDir ?? dirname(opt.results);
  mkdirSync(root,{recursive:true});
  mkdirSync(dirname(opt.results),{recursive:true});
  const report = join(root,'engine-checks.json');
  const scope = { painter:opt.geometryOnly ? null : opt.painter, matrix: opt.full ? 'pairwise' : 'core', geometryOnly: Boolean(opt.geometryOnly), glyphMetrics: opt.glyphMetrics, variants: variants.map(v => v.id) };
  // 先使本轮报告处于未完成状态。中断时不能把旧的通过结果当成本次结果。
  const progress = (complete, summary = {}, failures = [], results = []) => {
    writeFileSync(report, JSON.stringify({scope,complete,summary,failures,results},null,2)+'\n');
  };
  progress(false);
  const groups = caseGroups(opt,root);

  const wpt = loadCases();
  if (!wpt.length) fail('没有 WPT 用例');
  validateVariants(variants);
  if (!opt.skipExtract) extractReferences(opt,variants,groups);
  opt.pointers = Object.fromEntries(variants.map(v => [v.id,
    referencePointers(groups.map(g => g.reference),v.id,opt.skipExtract)]));
  const missing = variants.filter(v => opt.pointers[v.id] === null);
  if (missing.length && missing.length !== variants.length) fail('参考目录混用了有指针记录和无记录的组合');
  if (missing.length) console.warn('旧参考没有指针记录，沿用无设备环境。请重新提取以重放实际输入能力。');
  scope.pointers = opt.pointers;

  const summary = {};
  const failures = [];
  const results = [];
  await orderedJobs(variants, opt.jobs, v => dispatch({v, opt, groups, engine, differ, root, wpt}), (part, v) => {
    failures.push(...part.failures);
    for (const row of part.results) {
      results.push(row);
      const count = summary[row.level + '/' + row.group] ??= { pass: 0, total: 0 };
      count.total++;
      if (row.pass) count.pass++;
      else console.log('FAIL', row.level, row.group, row.id, row.variant);
    }
    console.log(v.id, JSON.stringify(summary));
    progress(false,summary,failures,results);
  });

  const batchArgs = ['batch',corpus,opt.reference,groups[0].out];
  for (const v of variants) batchArgs.push('--variant',v.id);
  for (const s of SUITES) batchArgs.push('--scope',join(corpus,s));
  batchArgs.push('--baseline',join(repo,'conformance/ratchet.json'),'--ratchet-out',opt.results,
    '--report-out',opt.report);
  const batch = compare(differ, batchArgs);
  console.table(summary);
  if (failures.length) fail('引擎运行错误 ' + failures.length + ' 项，详见 engine-checks.json');
  writeFileSync(join(root,'engine-summary.md'), markdown(variants,results,scope.painter));
  progress(true,summary,failures,results);
  return batch.status === 0 && results.every(r => r.pass) ? 0 : 1;
}

/** @param {object} data 本轮只读配置与单个组合 */
function dispatch(data) {
  return new Promise((accept, reject) => {
    const worker = new Worker(new URL(import.meta.url), { workerData: data });
    let response, error;
    worker.once('message', message => { response = message; });
    worker.once('error', cause => { error = cause; });
    worker.once('exit', code => {
      if (error || code !== 0 || !response) {
        reject(error ?? new Error(data.v.id + ' 工作线程异常退出 ' + code));
      } else accept(response);
    });
  });
}

function matrixArgs(v) {
  return ['--viewport',v.viewport,'--dpr',String(v.device_pixel_ratio),'--font-size',String(v.font_size_px),
    '--line-height',v.line_height,'--writing-mode',v.writing_mode,'--theme',v.theme,'--ui-scale',String(v.ui_scale)];
}

async function main() {
  const opt = parseArgs(process.argv.slice(2));
  if (!existsSync(join(repo, 'conformance', 'fonts', 'files'))) fail('缺锁定字体：先跑 node conformance/fonts/fetch_fonts.mjs');
  if (opt.geometryOnly && opt.painter !== 'tiny-skia') fail('--geometry-only 不执行绘制，不能指定其它绘制端');
  // 只提取时引擎用不到，只构建展开矩阵用的 fl-conformance。
  const packages = opt.extractOnly ? ['-p', 'fl_conformance'] : ['-p', 'fl_engine', '-p', 'fl_conformance', ...painterFeatures(opt.painter)];
  if (run(resolveExecutable('cargo'), ['build', '--locked', '--release', '-q', ...packages]).status !== 0) fail('cargo build 失败');
  // Windows 进程会锁定正在使用的二进制。每轮只复制一次，避免期间重新编译改变比对结果。
  const release = resolve(repo, process.env.CARGO_TARGET_DIR || 'target', 'release');
  const temp = mkdtempSync(join(release, 'fl-run-'));
  const binary = name => {
    const file = name + (process.platform === 'win32' ? '.exe' : '');
    const path = join(temp, file);
    copyFileSync(join(release, file), path);
    return path;
  };
  try {
    if (opt.extractOnly) return extractOnly(opt, binary('fl-conformance'));
    return await checkAll(opt, binary('fl-engine'), binary('fl-conformance'));
  } finally {
    rmSync(temp, { recursive: true, force: true, maxRetries: 5 });
  }
}

if (isMainThread) {
  try {
    process.exitCode = await main();
  } catch (error) {
    console.error(error.message);
    process.exitCode = 2;
  }
} else {
  parentPort.postMessage(checkVariant(workerData));
}
