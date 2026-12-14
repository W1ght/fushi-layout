#!/usr/bin/env node
// Fushi 宿主对照（本机工具）：用本机 Fushi 里已导入的真实词典，测 fushi-layout 引擎与 Fushi 弹窗
// WebView 渲染的 L1 一致性。四步，均可单独跑：
//
//   export    走 Fushi 真实查词管线（export.dart，Fushi 工作区的 fushi_dictionary + fushidicts FFI）
//             从每部词典确定性抽样 N 条 + 抽 M 个「正常查词」查询，导出 popupJson / 词典 CSS / 媒体。
//   snapshot  在 Chromium 里按 Fushi 的方式加载 popup.html 注入条目、等渲染完，定格成静态 HTML 快照
//             （去脚本、iframe 内容就地定格），并验证「快照渲染」与「原宿主页面渲染」的 L1 一致。
//   engine    对快照跑参考端 extract.mjs 得 L1，再用 fl-engine 渲染快照、fl-conformance diff 比对。
//   report    按「词典来源格式 × 宿主 × 失败机制」汇总，脱敏输出（不含条目正文、词头、标签名、文件名）。
//
// 用法（仓库根目录）：
//   node conformance/hosts/fushi/run.mjs <export|snapshot|engine|report|all> [选项]
// 选项：
//   --fushi-repo <dir>      Fushi 主仓库（develop）；或环境变量 FUSHI_REPO
//   --packages <file>      可选的 Dart package_config.json（默认取 Fushi 仓库 .dart_tool 下的配置）
//   --article-repo <dir>    带「词典翻阅整条阅读」的 Fushi 工作树（mdx-browse）；或 FUSHI_ARTICLE_REPO
//   --data <dir>            Fushi 用户数据根（正式版 documents/ + support/，测试版 app-documents/ + app-support/）；或 FUSHI_DATA
//   --fushidicts-lib <dll>  与 --fushi-repo 同版本构建的 fushidicts_ffi 动态库；或 FUSHIDICTS_LIB
//   --chrome <exe>          chrome-headless-shell 可执行文件；或 CHROME
//   --work <dir>            工作目录，默认 conformance/local-dict/fushi（已 gitignore，导出物只落这里）
//   --per-dict <N>          每部词典抽样条目数，默认 20
//   --queries <M>           正常查词的查询数，默认 50
//   --seed <n>              抽样种子，默认 20261211
//   --offline               仅执行受信宿主脚本，禁止词典脚本、联网和 iframe
//   --painter <name>        tiny-skia（默认）或 windows-skia，同时启用 --pixels
//   --pixels                engine / all 同时验证 CPU 绘制的 L2（只统计完全保真的页面）
//   --glyph-metrics <名>    directwrite / freetype；默认取 FL_GLYPH_METRICS，再按本机（参考端）平台推断
//   --concurrency <n>       并发页数，默认 4
//   --only <id,...>         只处理这些 case（调试用）
//   --report-out <file>     report 的 Markdown 输出路径（默认 <work>/report.local.md）
//   --only-dicts <名,...>   export 只逐条抽样这些词典（Fushi 里的词典名；默认全部）
//   --query-ja-dict <名>    正常查词的日文常用词来源词典（默认按格式与频度自动选）
//   --query-en-dict <名>    正常查词的英文词头来源词典（默认自动选）
// --work 与 --report-out 必须在仓库外或 gitignore 忽略的位置（导出物、报告含版权内容或本机信息）。
// 引擎一律用本仓库的 crates/fl_engine（cargo build --release）。
// 退出码：0 成功；1 有步骤失败（导出、快照、参考端或引擎出错，或找不到参考答案）；2 用法错误。

import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

import { runEngine } from './engine.mjs';
import { commandLine, resolveExecutable } from '../../reference/proc.mjs';
import { writeReport } from './report.mjs';
import { runSnapshots } from './snapshot.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '..', '..', '..');

/**
 * @typedef {{
 *   cmd: string, offline: boolean, pixels: boolean, painter: string, glyphMetrics: string | null, packages: string, fushiRepo: string, articleRepo: string, data: string, lib: string, chrome: string,
 *   work: string, perDict: number, queries: number, seed: number, concurrency: number,
 *   only: string[], reportOut: string, maxTerms: number,
 *   onlyDicts: string[], queryJaDict: string, queryEnDict: string
 * }} Options
 */

/** @param {string} msg @returns {never} */
function usage(msg) {
  console.error(`${msg}\n用法：node conformance/hosts/fushi/run.mjs <export|snapshot|engine|report|all> [选项]（见文件头）`);
  process.exit(2);
}

/** @param {string[]} argv @returns {Options} */
export function parseArgs(argv) {
  const [cmd, ...rest] = argv;
  if (!['export', 'snapshot', 'engine', 'report', 'all'].includes(cmd ?? '')) usage(`未知命令：${cmd ?? '（空）'}`);
  /** @type {Options} */
  const opt = {
    cmd,
    offline: false,
    pixels: false,
    painter: 'tiny-skia',
    glyphMetrics: null,
    packages: '',
    fushiRepo: process.env.FUSHI_REPO ?? '',
    articleRepo: process.env.FUSHI_ARTICLE_REPO ?? '',
    data: process.env.FUSHI_DATA ?? '',
    lib: process.env.FUSHIDICTS_LIB ?? '',
    chrome: process.env.CHROME ?? '',
    work: join(repo, 'conformance', 'local-dict', 'fushi'),
    perDict: 20,
    queries: 50,
    seed: 20261211,
    concurrency: 4,
    only: [],
    reportOut: '',
    maxTerms: 10,
    onlyDicts: [],
    queryJaDict: '',
    queryEnDict: '',
  };
  for (let i = 0; i < rest.length; i++) {
    const a = rest[i];
    const next = () => rest[++i] ?? usage(`${a} 缺参数`);
    if (a === '--fushi-repo') opt.fushiRepo = resolve(next());
    else if (a === '--article-repo') opt.articleRepo = resolve(next());
    else if (a === '--offline') opt.offline = true;
    else if (a === '--painter') { opt.painter = next(); opt.pixels = true; }
    else if (a === '--pixels') opt.pixels = true;
    else if (a === '--glyph-metrics') opt.glyphMetrics = next();
    else if (a === '--packages') opt.packages = resolve(next());
    else if (a === '--data') opt.data = resolve(next());
    else if (a === '--fushidicts-lib') opt.lib = resolve(next());
    else if (a === '--chrome') opt.chrome = resolve(next());
    else if (a === '--work') opt.work = resolve(next());
    else if (a === '--per-dict') opt.perDict = Number(next());
    else if (a === '--queries') opt.queries = Number(next());
    else if (a === '--seed') opt.seed = Number(next());
    else if (a === '--concurrency') opt.concurrency = Number(next());
    else if (a === '--only') opt.only = next().split(',').filter(Boolean);
    else if (a === '--report-out') opt.reportOut = resolve(next());
    else if (a === '--only-dicts') opt.onlyDicts = next().split(',').filter(Boolean);
    else if (a === '--query-ja-dict') opt.queryJaDict = next();
    else if (a === '--query-en-dict') opt.queryEnDict = next();
    else usage(`未知参数 ${a}`);
  }
  for (const [flag, value, min] of /** @type {const} */ ([
    ['--concurrency', opt.concurrency, 1], ['--per-dict', opt.perDict, 0], ['--queries', opt.queries, 0],
  ])) {
    if (!Number.isSafeInteger(value) || value < min) usage(`${flag} 必须是 ≥ ${min} 的整数`);
  }
  if (!opt.reportOut) opt.reportOut = join(opt.work, 'report.local.md');
  for (const [flag, p] of /** @type {const} */ ([['--work', opt.work], ['--report-out', opt.reportOut]])) {
    const why = trackedLocation(p);
    if (why) usage(`${flag} 必须在仓库外或 gitignore 忽略的位置（${why}）：导出物与报告不得进入版本库`);
  }
  const needs = (/** @type {string[]} */ steps) => cmd === 'all' || steps.includes(cmd);
  if (needs(['export', 'snapshot']) && !opt.fushiRepo) usage('缺 --fushi-repo');
  if (needs(['export']) && (!opt.data || !opt.lib)) usage('export 需要 --data 与 --fushidicts-lib');
  // 只有实际需要整条阅读时才要求翻阅资源，runSnapshots 会验证对应接口。
  if (needs(['snapshot', 'engine']) && !opt.chrome) usage('缺 --chrome');
  return opt;
}

/**
 * 读 fushi.db 的 dictionary_metadata（只读）。
 * @param {string} dbPath
 * @returns {Array<{name: string, type: string, order: number, metadata: Record<string, string>, languageOverride: string | null, hidden: boolean}>}
 */
async function readDictionaryMetadata(dbPath) {
  const { DatabaseSync } = await import('node:sqlite');
  const db = new DatabaseSync(dbPath, { readOnly: true });
  try {
    const rows = db
      .prepare('select name, type, "order" as ord, metadata_json, hidden_languages_json, language_override from dictionary_metadata')
      .all();
    return rows.map((r) => {
      /** @type {Record<string, string>} */
      let metadata = {};
      try {
        metadata = JSON.parse(String(r.metadata_json));
      } catch {
        metadata = {};
      }
      /** @type {string[]} */
      let hiddenLangs = [];
      try {
        hiddenLangs = JSON.parse(String(r.hidden_languages_json));
      } catch {
        hiddenLangs = [];
      }
      return {
        name: String(r.name),
        type: String(r.type),
        order: Number(r.ord),
        metadata,
        languageOverride: r.language_override == null ? null : String(r.language_override),
        // 默认查词语言（日语）下被用户关掉的词典；当前数据全是 []。
        hidden: hiddenLangs.includes('ja'),
      };
    });
  } finally {
    db.close();
  }
}

/**
 * 正式版 data_root 和测试目录分别使用成对的文档、支持目录。禁止跨配置混搭。
 * @param {string} data
 * @returns {{ database: string, resourceRoot: string }}
 */
export function dictionaryPaths(data) {
  const roots = ['', 'app-'].map((prefix) => ({
    database: join(data, prefix + 'support', 'fushi.db'),
    resourceRoot: join(data, prefix + 'documents', 'dictionaryResources'),
  })).filter((r) => existsSync(r.database) && existsSync(r.resourceRoot));
  if (roots.length !== 1) throw new Error('--data 必须恰好包含一套 Fushi 数据库及对应的词典资源目录');
  return roots[0];
}

/** @param {Options} opt @returns {Promise<void>} */
async function runExport(opt) {
  if (!opt.lib || !existsSync(opt.lib)) usage('export 需要 --fushidicts-lib（与 --fushi-repo 同版本构建的 fushidicts_ffi）');
  const pkgcfg = opt.packages || join(opt.fushiRepo, '.dart_tool', 'package_config.json');
  if (!existsSync(pkgcfg)) usage(`缺 ${pkgcfg}：先在 Fushi 仓库跑 flutter pub get`);
  const { database, resourceRoot } = dictionaryPaths(opt.data);
  const dictionaries = await readDictionaryMetadata(database);
  const exportDir = join(opt.work, 'export');
  mkdirSync(exportDir, { recursive: true });
  const config = {
    lib: opt.lib,
    transformsDir: join(opt.fushiRepo, 'fushi', 'assets', 'transforms'),
    resourceRoot,
    outDir: exportDir,
    perDict: opt.perDict,
    queries: opt.queries,
    seed: opt.seed,
    maxTerms: opt.maxTerms,
    onlyDicts: opt.onlyDicts,
    queryJaDict: opt.queryJaDict || null,
    queryEnDict: opt.queryEnDict || null,
    dictionaries,
  };
  const cfgPath = join(opt.work, 'export-config.local.json');
  writeFileSync(cfgPath, JSON.stringify(config, null, 2));
  const dartArgs = ['run', `--packages=${pkgcfg}`, join(here, 'export.dart'), cfgPath];
  // 先把 dart 解析成绝对路径；Windows 上 Flutter 自带的是 dart.bat，commandLine 会经 cmd.exe 起它。
  const dart = commandLine('dart', dartArgs);
  const r = spawnSync(dart.cmd, dart.args, { ...dart.options, stdio: 'inherit' });
  if (r.status !== 0) {
    console.error(`export.dart 失败（退出码 ${r.status}）`);
    process.exit(1);
  }
  const git = resolveExecutable('git');
  const head = (/** @type {string} */ dir) => {
    if (!dir) return '';
    const args = (/** @type {string} */ flag) => spawnSync(git, ['-C', dir, 'rev-parse', flag], { encoding: 'utf8' }).stdout.trim();
    const root = args('--show-toplevel');
    return root && relative(realpathSync(dir), realpathSync(root)) === '' ? args('HEAD') : '';
  };
  writeFileSync(
    join(opt.work, 'provenance.local.json'),
    JSON.stringify({ fushiRepo: opt.fushiRepo, fushiCommit: head(opt.fushiRepo), articleRepo: opt.articleRepo, articleCommit: head(opt.articleRepo), lib: opt.lib }, null, 2),
  );
}

/**
 * 输出位置是否允许：仓库外一律允许；仓库内必须被 gitignore 忽略（`git check-ignore`），否则拒绝。
 * 白名单方向：新建目录（如仓库根下的 fushi-out）、大小写变体（Windows 上 Conformance/Corpus 就是
 * conformance/corpus）、相似前缀（conformance/local-dictX）都不在忽略规则里，都会被拒绝。
 * check-ignore 只看忽略规则，对尚不存在的路径同样能判；已跟踪的路径即使匹配规则也报未忽略。
 * @param {string} p 目标路径（绝对或相对当前目录）
 * @param {string} [root] 仓库根（单测可替换）
 * @returns {string | null} 拒绝原因；允许时 null
 */
export function trackedLocation(p, root = repo) {
  // Windows 上 path.relative 按不区分大小写比较，大小写变体也会被认作仓库内。
  const rel = relative(root, resolve(p));
  if (rel === '..' || rel.startsWith('..' + sep) || isAbsolute(rel)) return null;
  if (rel === '') return '仓库根目录';
  const posix = rel.split(sep).join('/');
  const r = spawnSync(resolveExecutable('git'), ['-C', root, 'check-ignore', '-q', '--', posix], { encoding: 'utf8' });
  if (r.status === 0) return null;
  return r.status === 1 ? `${posix} 不在 gitignore 里` : `git check-ignore 出错（${r.status}）：${posix}`;
}

/** @returns {Promise<void>} */
async function main() {
  const opt = parseArgs(process.argv.slice(2));
  let failures = 0;
  if (opt.cmd === 'export' || opt.cmd === 'all') await runExport(opt);
  if (opt.cmd === 'snapshot' || opt.cmd === 'all') failures += await runSnapshots(opt);
  // 本轮快照不完整时，不得拿上轮同名文件填补缺口。
  if (failures === 0 && (opt.cmd === 'engine' || opt.cmd === 'all')) failures += await runEngine(opt);
  if (failures === 0 && (opt.cmd === 'report' || opt.cmd === 'all')) writeReport(opt);
  if (failures > 0) {
    console.error(`有 ${failures} 处失败（见上方日志与报告）`);
    process.exit(1);
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main();
}

