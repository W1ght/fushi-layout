// 本机卡面复测。输入只来自明确选定的支持目录，Dart 只打开临时副本。
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, readdirSync, realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { isAbsolute, resolve } from 'node:path';
import { DatabaseSync, backup } from 'node:sqlite';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { readTemplates } from '../../../tools/srs_templates.mjs';

const repo = fileURLToPath(new URL('../../../', import.meta.url));
function check(ok) {
  if (!ok) throw new Error('复测前提不满足');
}

export function selectCards(db, perTemplate, paint) {
  const groups = new Map();
  let available = 0, selected = 0, templates = 0;
  // 顺序取每个集合里每种模板的前 N 张。用二进制 ID 排序，跨平台可复现。
  const rows = db.prepare(`SELECT profile_uid, c.id,
    row_number() OVER (PARTITION BY c.col,c.template_id ORDER BY c.id) AS pos
    FROM cards c JOIN collections t ON c.col=t.col WHERE c.hidden=0 ORDER BY c.col,c.template_id,c.id`);
  for (const row of rows.iterate()) {
    available++;
    if (row.pos === 1) templates++;
    if (perTemplate && row.pos > perTemplate) continue;
    const cards = groups.get(row.profile_uid) ?? [];
    check(row.id instanceof Uint8Array && row.id.length === 16);
    const id = Buffer.from(row.id).toString('hex')
      .replace(/^(........)(....)(....)(....)(............)$/, '$1-$2-$3-$4-$5');
    cards.push({ id, paint: row.pos <= paint });
    selected++;
    groups.set(row.profile_uid, cards);
  }
  check(selected > 0);
  return { available, selected, templates, groups: Array.from(groups, ([profile, cards]) => ({ profile, cards })) };
}

function number(value) {
  check(/^\d+$/.test(value) && Number.isSafeInteger(Number(value)));
  return Number(value);
}

export function counts(output) {
  const line = output.split(/\r?\n/).find(s => s.startsWith('FL_COUNTS '));
  const data = JSON.parse(line.slice(10));
  const allowed = new Set(('sides oversize incomplete measured gaps reference syntax type errors ' +
    'paintRequested painted nonUniform text empty renderFailed retested resolved selected missing ' +
    'notCallable nullReceiver undefinedReceiver notConstructor readOnly invalidReceiver listener ' +
    'mediaDenied questionFailures answerFailures nativeFailures rendered native matched originals').split(' '));
  const out = {};
  for (const group of ['raw', 'filled', 'live']) {
    out[group] = {};
    for (const [key, n] of Object.entries(data[group])) {
      check(allowed.has(key) && Number.isSafeInteger(n) && n >= 0);
      out[group][key] = n;
    }
  }
  return out;
}

export function resultCode(data, selected) {
  const { raw, filled, live } = data;
  if (!selected || live.selected !== selected || raw.matched !== raw.originals ||
      !raw.originals || raw.errors !== filled.retested ||
      Object.values(data).some(r => !r.sides || r.measured !== r.sides ||
        r.oversize || r.incomplete || r.missing || r.renderFailed ||
        r.painted !== r.paintRequested)) return 2;
  if (live.errors || filled.errors || live.mediaDenied || filled.mediaDenied || live.empty || filled.empty ||
      filled.resolved !== filled.retested ||
      [filled, live].some(r => r.nonUniform !== r.painted)) return 1;
  return 0;
}

export async function measureSrsCss(perTemplate) {
  check(Number.isSafeInteger(perTemplate) && perTemplate >= 0);
  return run(perTemplate, 0, true);
}

async function run(perTemplate, paint, cssMode = false) {
  const { FL_CORPUS_ROOT, FUSHI_REPO, FL_DART, FUSHI_FSRS_LIB } = process.env;
  check([FL_CORPUS_ROOT, FUSHI_REPO, FL_DART, FUSHI_FSRS_LIB].every(p => p && isAbsolute(p)));
  const root = realpathSync(FL_CORPUS_ROOT);
  check(readdirSync(root, { withFileTypes: true }).some(e => e.isFile() && e.name === 'srs4.db'));
  const target = process.env.CARGO_TARGET_DIR || resolve(repo, 'target');
  const tool = cssMode ? 'css_usage' : 'card_probe';
  const exe = realpathSync(resolve(target, 'release/examples',
    process.platform === 'win32' ? tool + '.exe' : tool));
  const dir = mkdtempSync(resolve(tmpdir(), 'fl-card-'));
  try {
    const path = resolve(dir, 'srs4.db');
    const source = new DatabaseSync(resolve(root, 'srs4.db'), { readOnly: true });
    try { await backup(source, path); } finally { source.close(); }
    const db = new DatabaseSync(path, { readOnly: true });
    let selection;
    try {
      db.exec('PRAGMA trusted_schema=OFF');
      selection = selectCards(db, perTemplate, paint);
    } finally { db.close(); }
    const { groups, available, selected, templates } = selection;
    const { sides } = cssMode ? { sides: [] } : await readTemplates(dir, true);
    const digests = sides.map(side => createHash('sha256').update(side).digest('hex'));
    const argv = ['--packages=' + resolve(FUSHI_REPO, '.dart_tool/package_config.json'),
      resolve(repo, 'conformance/hosts/srs/render.dart')];
    const child = spawnSync(FL_DART, argv, { windowsHide: true, timeout: 3600000,
      env: { ...process.env, FL_SNAPSHOT: dir, FL_CARD_PROBE: exe },
      input: JSON.stringify({ groups, digests, cssMode }), maxBuffer: 1024 * 1024 });
    check(child.status === 0 && !child.error);
    const data = counts(child.stdout.toString('utf8'));
    check(data.live.selected === selected);
    if (cssMode) {
      const row = child.stdout.toString('utf8').split(/\r?\n/).find(s => s.startsWith('FL_CSS '));
      const measured = data.live.measured ?? 0;
      check(measured <= 2 * selected);
      return { available, selected, templates, measured, failed: 2 * selected - measured,
        totals: JSON.parse(row.slice(7)) };
    }
    console.log(JSON.stringify({ available, selected, templates, perTemplate, paint, ...data }, null, 2));
    return resultCode(data, selected);
  } finally {
    rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const args = process.argv.slice(2);
    check(args.length <= 2);
    process.exitCode = await run(number(args[0] ?? '8'), number(args[1] ?? '2'));
  }
  catch {
    console.error('卡面复测失败。检查本机目录、Fushi 构建、原生库与探针。');
    process.exitCode = 2;
  }
}
