// X1 文档级 CSS 用量与 G3 诊断汇总。默认只读 FL_CORPUS_ROOT 下的 HTML。
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync, realpathSync, statSync } from 'node:fs';
import { isAbsolute, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { documents } from './dom_usage.mjs';

const repo = fileURLToPath(new URL('../', import.meta.url));
const max = 8 * 1024 * 1024;
const tags = text => new Set(text.trim().split(/\s+/));
const properties = tags(readFileSync(resolve(repo, 'crates/fl_engine/examples/css_properties.txt'), 'utf8') + ' custom other');
const rules = tags('charset import namespace media layer scope supports container font-face page keyframes -webkit-keyframes counter-style font-feature-values property document -moz-document starting-style viewport font-palette-values other');
const selectors = tags('before after marker first-letter pseudo-element child descendant sibling class id attribute tag universal has is where not nth hover focus root checked inactive pseudo-class');
const values = tags('inherit initial unset revert revert-layer none auto normal block inline inline-block flex inline-flex grid inline-grid table contents absolute relative fixed sticky static left right center justify hidden visible scroll clip ellipsis pre pre-wrap pre-line nowrap break-word break-all keep-all anywhere bold italic underline vertical-rl vertical-lr horizontal-tb pointer transparent currentcolor solid dotted dashed text both all 0 string url variable gradient calc color function compound percent px rem em number other opaque');
const categories = tags('popup reader srs lyrics manga tools');

function requireValid(ok) {
  if (!ok) throw new Error('无法验证 CSS 汇总');
}

function allowed(key) {
  const parts = key.split(':');
  const [kind, name, value] = parts;
  if (parts.length === 3) {
    if (kind === 'value') return properties.has(name) && values.has(value);
    if (kind !== 'gap') return false;
    if (name === 'selector') return value === 'unparsed';
    if (name === 'at') return rules.has(value);
    return ['property', 'value'].includes(name) && properties.has(value);
  }
  if (parts.length !== 2) return false;
  return (kind === 'property' && properties.has(name)) ||
    (kind === 'selector' && selectors.has(name)) || (kind === 'at' && rules.has(name)) ||
    (kind === 'resource' && ['external', 'import', 'invalid'].includes(name)) ||
    (kind === 'declaration' && name === 'important');
}

export function summarize(category, { measured, failed, totals }) {
  requireValid(categories.has(category) && [measured, failed].every(n => Number.isSafeInteger(n) && n >= 0));
  const gaps = [], usage = [];
  for (const [key, counts] of Object.entries(totals)) {
    requireValid(allowed(key) && Array.isArray(counts) && counts.length === 2 &&
      counts.every(n => Number.isSafeInteger(n) && n > 0));
    const [documents, occurrences] = counts;
    requireValid(documents <= measured && occurrences >= documents);
    (key.startsWith('gap:') ? gaps : usage).push({ key, documents, occurrences });
  }
  const compare = (a, b) => b.documents - a.documents || b.occurrences - a.occurrences ||
    (a.key < b.key ? -1 : a.key === b.key ? 0 : 1);
  return { category, measured, failed, gaps: gaps.sort(compare), usage: usage.sort(compare) };
}

export function scan(root, category, probe) {
  requireValid(isAbsolute(root) && categories.has(category));
  const seen = new Set(), totals = Object.create(null);
  let duplicates = 0, failed = 0, measured = 0;
  for (const path of documents(realpathSync(root))) {
    if (statSync(path).size > max) { failed++; continue; }
    const bytes = readFileSync(path);
    if (!bytes.length) { failed++; continue; }
    const hash = createHash('sha256').update(bytes).digest('hex');
    if (seen.has(hash)) { duplicates++; continue; }
    seen.add(hash);
    let response;
    try { response = probe(new TextDecoder('utf-8', { fatal: true }).decode(bytes)); }
    catch { failed++; continue; }
    if (!response || typeof response !== 'object' || Array.isArray(response)) { failed++; continue; }
    for (const [key, n] of Object.entries(response)) {
      requireValid(allowed(key) && Number.isSafeInteger(n) && n > 0);
      const pair = totals[key] ??= [0, 0];
      pair[0]++;
      pair[1] += n;
    }
    measured++;
  }
  return { ...summarize(category, { measured, failed, totals }), duplicates };
}

async function main(args) {
  if (args[0] === '--srs') {
    requireValid(args.length === 2 && /^\d+$/.test(args[1]));
    const { measureSrsCss } = await import('../conformance/hosts/srs/run.mjs');
    const perTemplate = Number(args[1]);
    const result = await measureSrsCss(perTemplate);
    const { available, selected, templates } = result;
    return { ...summarize('srs', result), available, selected, templates, perTemplate };
  }
  requireValid(args.length === 1);
  const mdx = args[0] === '--mdx';
  const root = mdx ? resolve(repo, 'conformance/corpus/dict/mdx') : process.env.FL_CORPUS_ROOT;
  const target = realpathSync(process.env.CARGO_TARGET_DIR || resolve(repo, 'target'));
  const exe = realpathSync(resolve(target, 'release/examples', process.platform === 'win32' ? 'css_usage.exe' : 'css_usage'));
  const rel = relative(target, exe);
  requireValid(rel && !isAbsolute(rel) && rel.split(sep)[0] !== '..' && statSync(exe).isFile());
  return scan(root, mdx ? 'popup' : args[0], html => {
    const input = JSON.stringify(html) + '\n';
    if (Buffer.byteLength(input) > max) return null;
    const child = spawnSync(exe, [], { input, timeout: 10000, maxBuffer: 1024 * 1024, windowsHide: true });
    if (child.status !== 0 || child.error) return null;
    return JSON.parse(child.stdout.toString('utf8'));
  });
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const report = await main(process.argv.slice(2));
    console.log(JSON.stringify(report, null, 2));
    if (!report.measured || report.failed) process.exitCode = 2;
  } catch {
    console.error('CSS 扫描失败，请检查语料、程序版本和本机目录。');
    process.exitCode = 2;
  }
}
