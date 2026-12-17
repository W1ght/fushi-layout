#!/usr/bin/env node
// 托管 CI 与本机门共享的工作单元状态协议（对应 Fushi 的 unit_status.dart + unit_status_ci.dart + local_gate_status.dart）。
//
// 设计：
// - PR 检查拆为 7 个原子工作单元（PR_UNITS），每个单元在 HEAD_SHA 上对应一个 GitHub Commit Status：
//   `fl-unit/<unit>`，描述里携带确定性摘要 `digest=<16hex>`（由方案版本 + 单元名 + HEAD^{tree} 计算）。
// - 托管 CI（.github/workflows/ci.yml）与本机门（tools/local_gate.mjs）共用这套状态：
//   - 开跑某单元前先 check：HEAD_SHA 上已有匹配 digest 的 success 时直接跳过，不重复跑；
//   - 跑绿后立刻 post：只写 success，永不往 `fl-unit/*` 或 `gate` 写 pending / failure
//     （否则慢的一边会盖掉快的一边先到的绿；失败归执行方，看托管 job 或 `local-gate/<unit>`）。
// - 全部 7 个单元对同一 `HEAD^{tree}` 都拿到匹配 digest 的 success 后，先观察到全绿的一侧写 `gate = success`。
// - 信任边界：fork PR、dependabot 与 main push 传 `--read-only`，既不跳过也不写任何状态。
//
// CLI 用法：
//   node tools/unit_status.mjs check --unit <name> [--covered-by <u1,u2>] [--read-only]
//   node tools/unit_status.mjs post --unit <name> --digest <d> --by <hosted|local> [--detail <text>] [--target-url <url>]
//   node tools/unit_status.mjs gate-check --sha <sha> [--tree <treeSha>]
//   node tools/unit_status.mjs post-gate --sha <sha> --by <hosted|local> [--detail <text>] [--target-url <url>]
//
// 环境变量：GITHUB_REPOSITORY（默认 hajisensai/fushi-layout）、HEAD_SHA、GH_TOKEN 或 GITHUB_TOKEN。

import { createHash } from 'node:crypto';
import { appendFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { resolveExecutable } from '../conformance/reference/proc.mjs';

/** 摘要方案版本：改变工作单元口径或校验语义时递增，旧状态自动失效。 */
export const UNIT_SCHEME = 'fl-unit-v1';

/** 工作单元 commit status 上下文前缀。 */
export const UNIT_PREFIX = 'fl-unit/';

/** 本机门逐项进展 status 上下文前缀。 */
export const LOCAL_GATE_PREFIX = 'local-gate/';

/** 统一门禁 commit status（托管与本机任选其一，只写 success）。 */
export const GATE_CONTEXT = 'gate';

/** 摘要十六进制长度。 */
export const DIGEST_LENGTH = 16;

/** GitHub Commit Status description 最大字符数（超过会返回 422）。 */
export const STATUS_DESCRIPTION_MAX = 140;

/** 状态写入重试次数。 */
export const STATUS_WRITE_ATTEMPTS = 4;

/** 默认仓库名。 */
export const DEFAULT_REPO = 'hajisensai/fushi-layout';

/** PR 门禁涵盖的 7 个原子工作单元（顺序与托管 CI 对应，本机门会按托管实时状态动态调整顺序）。 */
export const PR_UNITS = Object.freeze([
  'rust',
  'script-engine-bench',
  'windows-painter',
  'reference-tests',
  'reference-extract/horizontal-wpt',
  'reference-extract/vertical-dark',
  'reference',
]);

const SHA_RE = /^[0-9a-f]{40}$/;
const DIGEST_RE = /^[0-9a-f]{16}$/;
const DIGEST_FIELD_RE = /(?:^|\s)digest=([0-9a-f]{16})(?=\s|$)/;
const REPO_RE = /^[\w.-]+\/[\w.-]+$/;

/** @param {string} sha @returns {boolean} */
export function isValidSha(sha) {
  return typeof sha === 'string' && SHA_RE.test(sha);
}

/** @param {string} repo @returns {string} */
export function validateRepo(repo) {
  if (typeof repo !== 'string' || !REPO_RE.test(repo)) {
    throw new Error(`仓库名格式不合法：${repo}`);
  }
  return repo;
}

/** @param {string} unit @returns {boolean} */
export function isValidUnit(unit) {
  return typeof unit === 'string' && PR_UNITS.includes(unit);
}

/** @param {string} unit @returns {string} */
export function unitContext(unit) {
  if (!isValidUnit(unit)) throw new Error(`未知工作单元：${unit}`);
  return `${UNIT_PREFIX}${unit}`;
}

/** @param {string} context @returns {string | null} */
export function parseUnitContext(context) {
  if (typeof context !== 'string' || !context.startsWith(UNIT_PREFIX)) return null;
  const unit = context.slice(UNIT_PREFIX.length);
  return isValidUnit(unit) ? unit : null;
}

/**
 * 计算工作单元在指定 Git 树下的确定性摘要（16 位小写 hex）。
 * 两端检出同一 HEAD_SHA 时 `HEAD^{tree}` 完全一致，任何源码 / 语料 / 字体锁 / workflow / action 变更都会改 treeSha。
 * @param {string} unit
 * @param {string} treeSha 40 位 hex Git tree SHA
 * @returns {string}
 */
export function unitDigest(unit, treeSha) {
  if (!isValidUnit(unit)) throw new Error(`未知工作单元：${unit}`);
  if (!isValidSha(treeSha)) throw new Error(`treeSha 须为 40 位十六进制：${treeSha}`);
  return createHash('sha256')
    .update(`${UNIT_SCHEME}\n${unit}\n${treeSha}\n`, 'utf8')
    .digest('hex')
    .slice(0, DIGEST_LENGTH);
}

/**
 * 从状态描述中提取 `digest=<16hex>`，不存在或格式不符返回 null。
 * @param {string | null | undefined} description
 * @returns {string | null}
 */
export function extractDigest(description) {
  if (typeof description !== 'string') return null;
  const m = description.match(DIGEST_FIELD_RE);
  return m ? m[1] : null;
}

/**
 * 裁剪单行状态描述至 140 字符以内。
 * @param {string} text
 * @returns {string}
 */
export function clipDescription(text) {
  const oneLine = String(text ?? '').replace(/\s+/g, ' ').trim();
  if (oneLine.length <= STATUS_DESCRIPTION_MAX) return oneLine;
  return `${oneLine.slice(0, STATUS_DESCRIPTION_MAX - 1)}…`;
}

/**
 * 构造携带 `digest=<16hex>` 的工作单元成功描述，确保 `digest=` 永不被截断。
 * @param {{ digest: string, by: 'hosted' | 'local', detail?: string }} params
 * @returns {string}
 */
export function unitDescription({ digest, by, detail = '' }) {
  if (!DIGEST_RE.test(digest)) throw new Error(`digest 格式不合法：${digest}`);
  if (by !== 'hosted' && by !== 'local') throw new Error(`by 须为 hosted 或 local：${by}`);
  const prefix = `${by}: `;
  const suffix = ` digest=${digest}`;
  const cleanDetail = String(detail).replace(/\s+/g, ' ').trim();
  const budget = STATUS_DESCRIPTION_MAX - prefix.length - suffix.length;
  if (!cleanDetail) return `${prefix}green${suffix}`;
  if (cleanDetail.length <= budget) return `${prefix}${cleanDetail}${suffix}`;
  return `${prefix}${cleanDetail.slice(0, Math.max(0, budget - 1))}…${suffix}`;
}

/**
 * 严格校验 GitHub statuses 响应条目；异常记录直接抛错（失败关闭）。
 * @param {unknown} rawList
 * @returns {Array<{ id: number, context: string, state: string, description: string }>}
 */
export function parseStatusRecords(rawList) {
  if (!Array.isArray(rawList)) throw new Error('GitHub statuses 响应不是数组');
  return rawList.map((item) => {
    if (!item || typeof item !== 'object') throw new Error('非法 status 条目');
    const { id, context, state, description } = /** @type {any} */ (item);
    if (!Number.isInteger(id) || typeof context !== 'string' || typeof state !== 'string') {
      throw new Error(`status 条目缺少合法字段：${JSON.stringify(item)}`);
    }
    if (description !== null && description !== undefined && typeof description !== 'string') {
      throw new Error(`status description 类型非法：${typeof description}`);
    }
    return { id, context, state, description: description ?? '' };
  });
}

/**
 * 检查某个单元（或覆盖它的上级单元）是否已在给定 treeSha 上获得匹配 digest 的 success 状态。
 * @param {Array<{ id: number, context: string, state: string, description: string }>} statuses
 * @param {{ unit: string, treeSha: string, coveredBy?: string[] }} params
 * @returns {{ context: string, unit: string, digest: string, description: string } | null}
 */
export function findGreenUnit(statuses, { unit, treeSha, coveredBy = [] }) {
  const candidates = [unit, ...coveredBy.filter((u) => u !== unit)];
  for (const cand of candidates) {
    const ctx = unitContext(cand);
    const wantDigest = unitDigest(cand, treeSha);
    const hit = statuses.find(
      (s) => s.context === ctx && s.state === 'success' && extractDigest(s.description) === wantDigest,
    );
    if (hit) {
      return { context: ctx, unit: cand, digest: wantDigest, description: hit.description };
    }
  }
  return null;
}

/**
 * 检查全部 7 个 PR_UNITS 是否在给定 treeSha 上全部拥有匹配 digest 的 success 状态。
 * @param {Array<{ id: number, context: string, state: string, description: string }>} statuses
 * @param {string} treeSha
 * @returns {{ ok: boolean, missing: string[], matched: Record<string, string> }}
 */
export function allUnitsGreen(statuses, treeSha) {
  /** @type {string[]} */
  const missing = [];
  /** @type {Record<string, string>} */
  const matched = {};
  for (const unit of PR_UNITS) {
    const hit = findGreenUnit(statuses, { unit, treeSha });
    if (hit) matched[unit] = hit.description;
    else missing.push(unit);
  }
  return { ok: missing.length === 0, missing, matched };
}

/**
 * 检查 commit statuses 中是否已有 `gate = success`。
 * @param {Array<{ context: string, state: string }>} statuses
 * @returns {boolean}
 */
export function hasGateSuccess(statuses) {
  return statuses.some((s) => s.context === GATE_CONTEXT && s.state === 'success');
}

/**
 * 比较期望与 GitHub 实际组合状态，返回未对齐的 context 排序列表。
 * @param {Record<string, string>} want
 * @param {Record<string, string>} got
 * @returns {string[]}
 */
export function statusMismatches(want, got) {
  return Object.entries(want)
    .filter(([ctx, state]) => got[ctx] !== state)
    .map(([ctx]) => ctx)
    .sort();
}

/**
 * 读取当前工作区的 `HEAD^{tree}`（40 位 hex）。
 * @param {string} [cwd]
 * @returns {string}
 */
export function gitHeadTreeSha(cwd = process.cwd()) {
  const git = resolveExecutable('git');
  const out = execFileSync(git, ['rev-parse', 'HEAD^{tree}'], { cwd, encoding: 'utf8' }).trim();
  if (!isValidSha(out)) throw new Error(`git rev-parse HEAD^{tree} 返回非法值：${out}`);
  return out;
}

/**
 * 解析 GitHub 令牌：优先 GH_TOKEN / GITHUB_TOKEN，缺省时本机回退调用 `gh auth token`。
 * @param {NodeJS.ProcessEnv} [env]
 * @returns {string}
 */
export function resolveGitHubToken(env = process.env) {
  const direct = (env.GH_TOKEN || env.GITHUB_TOKEN || '').trim();
  if (direct) return direct;
  try {
    const gh = resolveExecutable('gh', env);
    const out = execFileSync(gh, ['auth', 'token'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
    if (out) return out;
  } catch {
    // 交给调用方报错
  }
  return '';
}

/**
 * 调用 GitHub REST API。
 * @param {string} token
 * @param {string} method
 * @param {string} path
 * @param {unknown} [body]
 * @returns {Promise<{ status: number, data: any, headers: Headers }>}
 */
export async function githubApi(token, method, path, body) {
  const url = path.startsWith('https://') ? path : `https://api.github.com${path}`;
  const res = await fetch(url, {
    method,
    headers: {
      accept: 'application/vnd.github+json',
      authorization: `Bearer ${token}`,
      'x-github-api-version': '2022-11-28',
      'user-agent': 'fushi-layout-ci-gate',
      ...(body === undefined ? {} : { 'content-type': 'application/json' }),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await res.text();
  let data = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = text;
    }
  }
  return { status: res.status, data, headers: res.headers };
}

/**
 * 拉取指定提交对应的 Git tree SHA（不需要检出代码）。
 * @param {string} token
 * @param {string} repo
 * @param {string} sha
 * @returns {Promise<string>}
 */
export async function fetchCommitTreeSha(token, repo, sha) {
  validateRepo(repo);
  if (!isValidSha(sha)) throw new Error(`sha 非法：${sha}`);
  const r = await githubApi(token, 'GET', `/repos/${repo}/git/commits/${sha}`);
  if (r.status >= 300) throw new Error(`读取提交 ${sha} 失败：HTTP ${r.status} ${r.data?.message ?? ''}`);
  const treeSha = r.data?.tree?.sha;
  if (!isValidSha(treeSha)) throw new Error(`提交 ${sha} 缺少合法 tree.sha：${treeSha}`);
  return treeSha;
}

/**
 * 分页拉取指定提交的全部 commit statuses 历史记录。
 * @param {string} token
 * @param {string} repo
 * @param {string} sha
 * @returns {Promise<Array<{ id: number, context: string, state: string, description: string }>>}
 */
export async function fetchCommitStatuses(token, repo, sha) {
  validateRepo(repo);
  if (!isValidSha(sha)) throw new Error(`sha 非法：${sha}`);
  /** @type {Array<{ id: number, context: string, state: string, description: string }>} */
  const all = [];
  for (let page = 1; page <= 20; page++) {
    const r = await githubApi(token, 'GET', `/repos/${repo}/commits/${sha}/statuses?per_page=100&page=${page}`);
    if (r.status >= 300) throw new Error(`读取 ${sha} statuses 失败：HTTP ${r.status} ${r.data?.message ?? ''}`);
    const batch = parseStatusRecords(r.data);
    all.push(...batch);
    if (batch.length < 100) break;
  }
  return all;
}

/**
 * 分页拉取指定提交各 context 的最新组合状态（context -> state）。
 * @param {string} token
 * @param {string} repo
 * @param {string} sha
 * @returns {Promise<Record<string, string>>}
 */
export async function fetchCombinedStatuses(token, repo, sha) {
  validateRepo(repo);
  if (!isValidSha(sha)) throw new Error(`sha 非法：${sha}`);
  /** @type {Record<string, string>} */
  const map = {};
  for (let page = 1; page <= 20; page++) {
    const r = await githubApi(token, 'GET', `/repos/${repo}/commits/${sha}/status?per_page=100&page=${page}`);
    if (r.status >= 300) throw new Error(`读取 ${sha} combined status 失败：HTTP ${r.status} ${r.data?.message ?? ''}`);
    const list = Array.isArray(r.data?.statuses) ? r.data.statuses : [];
    for (const s of list) {
      if (s && typeof s.context === 'string' && typeof s.state === 'string') {
        map[s.context] = s.state;
      }
    }
    if (list.length < 100) break;
  }
  return map;
}

/**
 * 幂等写入 commit status，网络/5xx 失败时按指数退避重试。
 * @param {{
 *   token: string,
 *   repo: string,
 *   sha: string,
 *   context: string,
 *   state: 'pending' | 'success' | 'failure' | 'error',
 *   description: string,
 *   targetUrl?: string,
 *   attempts?: number,
 *   delayMs?: (attempt: number) => number,
 *   log?: (line: string) => void,
 *   apiFn?: typeof githubApi,
 * }} opts
 * @returns {Promise<boolean>}
 */
export async function postCommitStatusWithRetry(opts) {
  const {
    token,
    repo,
    sha,
    context,
    state,
    description,
    targetUrl,
    attempts = STATUS_WRITE_ATTEMPTS,
    delayMs = (n) => 1000 * (1 << (n - 1)),
    log = (line) => console.error(line),
    apiFn = githubApi,
  } = opts;
  validateRepo(repo);
  if (!isValidSha(sha)) throw new Error(`sha 非法：${sha}`);
  const payload = {
    state,
    context,
    description: clipDescription(description),
    ...(targetUrl ? { target_url: targetUrl } : {}),
  };
  for (let n = 1; n <= attempts; n++) {
    if (n > 1) await new Promise((r) => setTimeout(r, delayMs(n)));
    try {
      const r = await apiFn(token, 'POST', `/repos/${repo}/statuses/${sha}`, payload);
      if (r.status >= 200 && r.status < 300) return true;
      log(`status ${context}=${state} 写入失败（第 ${n}/${attempts} 次）：HTTP ${r.status} ${r.data?.message ?? ''}`);
      // 4xx（除 429）通常不是瞬时网络错，不必继续空等
      if (r.status >= 400 && r.status < 500 && r.status !== 429) return false;
    } catch (e) {
      log(`status ${context}=${state} 写入异常（第 ${n}/${attempts} 次）：${e.message}`);
    }
  }
  return false;
}

/**
 * 状态账本（对应 Fushi local_gate_status.dart 的 GateStatusBook）：
 * 记录本轮写过的每个 context 期望状态，退出前回读核对并补写不一致项。
 */
export class GateStatusBook {
  /**
   * @param {{
   *   token: string,
   *   repo: string,
   *   sha: string,
   *   attempts?: number,
   *   delayMs?: (n: number) => number,
   *   log?: (line: string) => void,
   *   apiFn?: typeof githubApi,
   *   fetchCombinedFn?: typeof fetchCombinedStatuses,
   * }} opts
   */
  constructor(opts) {
    this.token = opts.token;
    this.repo = validateRepo(opts.repo);
    this.sha = opts.sha;
    this.attempts = opts.attempts ?? STATUS_WRITE_ATTEMPTS;
    this.delayMs = opts.delayMs ?? ((n) => 1000 * (1 << (n - 1)));
    this.log = opts.log ?? ((line) => console.error(line));
    this.apiFn = opts.apiFn ?? githubApi;
    this.fetchCombinedFn = opts.fetchCombinedFn ?? fetchCombinedStatuses;
    /** @type {Map<string, { state: 'pending'|'success'|'failure'|'error', description: string, targetUrl?: string }>} */
    this.want = new Map();
    /** @type {Set<string>} */
    this.failed = new Set();
  }

  /**
   * @param {string} context
   * @param {'pending'|'success'|'failure'|'error'} state
   * @param {string} description
   * @param {string} [targetUrl]
   * @returns {Promise<boolean>}
   */
  async write(context, state, description, targetUrl) {
    this.want.set(context, { state, description, targetUrl });
    const ok = await postCommitStatusWithRetry({
      token: this.token,
      repo: this.repo,
      sha: this.sha,
      context,
      state,
      description,
      targetUrl,
      attempts: this.attempts,
      delayMs: this.delayMs,
      log: this.log,
      apiFn: this.apiFn,
    });
    if (ok) this.failed.delete(context);
    else this.failed.add(context);
    return ok;
  }

  /**
   * 回读 GitHub 组合状态，对与期望不一致的 context 补写一次并再次核对。
   * 返回仍不一致的 context 列表（空数组表示完全一致），无法读取返回 null。
   * @returns {Promise<string[] | null>}
   */
  async reconcile() {
    if (this.want.size === 0) return [];
    const wantMap = Object.fromEntries([...this.want.entries()].map(([k, v]) => [k, v.state]));
    const readOnce = async () => {
      for (let n = 1; n <= this.attempts; n++) {
        if (n > 1) await new Promise((r) => setTimeout(r, this.delayMs(n)));
        try {
          return await this.fetchCombinedFn(this.token, this.repo, this.sha);
        } catch (e) {
          this.log(`回读 commit status 失败（第 ${n}/${this.attempts} 次）：${e.message}`);
        }
      }
      return null;
    };
    const first = await readOnce();
    if (!first) return null;
    const differ = statusMismatches(wantMap, first);
    if (differ.length === 0) return [];
    for (const ctx of differ) {
      const entry = this.want.get(ctx);
      if (!entry) continue;
      this.log(`GitHub 上的 ${ctx} 尚未显示为 ${entry.state}，重新补写`);
      await this.write(ctx, entry.state, entry.description, entry.targetUrl);
    }
    const again = await readOnce();
    if (!again) return null;
    return statusMismatches(wantMap, again);
  }
}

/** @param {Record<string, string>} kv */
function writeGitHubOutput(kv) {
  const outPath = process.env.GITHUB_OUTPUT;
  const lines = Object.entries(kv)
    .map(([k, v]) => `${k}=${v}\n`)
    .join('');
  if (outPath) appendFileSync(outPath, lines, 'utf8');
  else process.stdout.write(lines);
}

/** @param {string[]} argv */
function parseCliArgs(argv) {
  const [cmd, ...rest] = argv;
  /** @type {Record<string, string>} */
  const opts = {};
  /** @type {Set<string>} */
  const flags = new Set();
  for (let i = 0; i < rest.length; i++) {
    const a = rest[i];
    if (a === '--read-only') {
      flags.add('read-only');
    } else if (a.startsWith('--')) {
      const eq = a.indexOf('=');
      if (eq > 2) {
        opts[a.slice(2, eq)] = a.slice(eq + 1);
      } else {
        const val = rest[++i];
        if (val === undefined) throw new Error(`参数 ${a} 缺少取值`);
        opts[a.slice(2)] = val;
      }
    } else {
      throw new Error(`未知参数：${a}`);
    }
  }
  return { cmd, opts, flags };
}

async function main() {
  const { cmd, opts, flags } = parseCliArgs(process.argv.slice(2));
  const repo = validateRepo(opts.repo || process.env.GITHUB_REPOSITORY || DEFAULT_REPO);
  const sha = opts.sha || process.env.HEAD_SHA || '';
  const readOnly = flags.has('read-only');

  if (cmd === 'check') {
    const unit = opts.unit;
    if (!isValidUnit(unit)) throw new Error(`--unit 必须是合法工作单元（${PR_UNITS.join(', ')}）`);
    const coveredBy = (opts['covered-by'] || '')
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    for (const c of coveredBy) {
      if (!isValidUnit(c)) throw new Error(`--covered-by 包含非法工作单元：${c}`);
    }
    const treeSha = opts.tree || gitHeadTreeSha();
    const digest = unitDigest(unit, treeSha);
    if (readOnly) {
      console.log(`工作单元 ${unitContext(unit)}（只读模式，不跳过）：tree=${treeSha.slice(0, 12)} digest=${digest}`);
      writeGitHubOutput({ digest, tree: treeSha, run: 'true' });
      return 0;
    }
    const token = resolveGitHubToken();
    if (!token) throw new Error('缺少 GITHUB_TOKEN / GH_TOKEN');
    if (!isValidSha(sha)) throw new Error(`HEAD_SHA 无效：${sha}`);
    const statuses = await fetchCommitStatuses(token, repo, sha);
    const hit = findGreenUnit(statuses, { unit, treeSha, coveredBy });
    if (hit) {
      console.log(`::notice title=工作单元已绿::${hit.context} 在 ${sha.slice(0, 10)} 上已有匹配摘要的通过记录（${hit.description}），跳过重复执行`);
      writeGitHubOutput({ digest, tree: treeSha, run: 'false' });
      return 0;
    }
    console.log(`工作单元 ${unitContext(unit)} 尚未通过（digest=${digest}），继续执行`);
    writeGitHubOutput({ digest, tree: treeSha, run: 'true' });
    return 0;
  }

  if (cmd === 'post') {
    const unit = opts.unit;
    if (!isValidUnit(unit)) throw new Error(`--unit 无效：${unit}`);
    const expected = opts.digest;
    if (!expected || !DIGEST_RE.test(expected)) throw new Error(`--digest 无效：${expected}`);
    const by = opts.by === 'local' ? 'local' : opts.by === 'hosted' ? 'hosted' : null;
    if (!by) throw new Error(`--by 须为 hosted 或 local`);
    const treeSha = opts.tree || gitHeadTreeSha();
    const actual = unitDigest(unit, treeSha);
    if (actual !== expected) {
      throw new Error(`工作区在运行期间发生变化：期望 digest=${expected}，实际 ${actual}，拒绝写入状态`);
    }
    const token = resolveGitHubToken();
    if (!token) throw new Error('缺少 GITHUB_TOKEN / GH_TOKEN');
    if (!isValidSha(sha)) throw new Error(`HEAD_SHA 无效：${sha}`);
    const desc = unitDescription({ digest: actual, by, detail: opts.detail || `${unit} passed` });
    const ok = await postCommitStatusWithRetry({
      token,
      repo,
      sha,
      context: unitContext(unit),
      state: 'success',
      description: desc,
      targetUrl: opts['target-url'],
    });
    if (!ok) throw new Error(`写入 ${unitContext(unit)}=success 失败`);
    console.log(`${unitContext(unit)}: success (${desc})`);
    return 0;
  }

  if (cmd === 'gate-check' || cmd === 'post-gate') {
    const token = resolveGitHubToken();
    if (!token) throw new Error('缺少 GITHUB_TOKEN / GH_TOKEN');
    if (!isValidSha(sha)) throw new Error(`--sha / HEAD_SHA 无效：${sha}`);
    const treeSha = opts.tree || (await fetchCommitTreeSha(token, repo, sha));
    const statuses = await fetchCommitStatuses(token, repo, sha);
    const check = allUnitsGreen(statuses, treeSha);
    if (!check.ok) {
      console.error(`::error title=工作单元未全绿::提交 ${sha.slice(0, 10)}（tree=${treeSha.slice(0, 12)}）尚缺：${check.missing.join(', ')}`);
      return 1;
    }
    console.log(`提交 ${sha.slice(0, 10)} 的全部 ${PR_UNITS.length} 个工作单元均已匹配 tree=${treeSha.slice(0, 12)} 通过`);
    if (cmd === 'gate-check') return 0;
    const by = opts.by === 'local' ? 'local' : opts.by === 'hosted' ? 'hosted' : null;
    if (!by) throw new Error(`--by 须为 hosted 或 local`);
    const desc = clipDescription(`${by}: ${opts.detail || `all ${PR_UNITS.length} units green (tree=${treeSha.slice(0, 12)})`}`);
    const ok = await postCommitStatusWithRetry({
      token,
      repo,
      sha,
      context: GATE_CONTEXT,
      state: 'success',
      description: desc,
      targetUrl: opts['target-url'],
    });
    if (!ok) throw new Error(`写入 ${GATE_CONTEXT}=success 失败`);
    console.log(`${GATE_CONTEXT}: success (${desc})`);
    return 0;
  }

  console.error(
    '用法：node tools/unit_status.mjs (check --unit <name> [--covered-by <u1,u2>] [--read-only] | ' +
      'post --unit <name> --digest <d> --by <hosted|local> [--detail <text>] [--target-url <url>] | ' +
      'gate-check --sha <sha> [--tree <treeSha>] | post-gate --sha <sha> --by <hosted|local>)',
  );
  return 64;
}

if (resolve(process.argv[1] ?? '') === fileURLToPath(import.meta.url)) {
  main().then(
    (code) => process.exit(code),
    (e) => {
      console.error(e.message);
      process.exit(1);
    },
  );
}
