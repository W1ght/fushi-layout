#!/usr/bin/env node
// fushi-layout 自动认领 PR 跑本机门的常驻进程（对应 Fushi 的 fushi/tool/sched/sched_auto_gate.dart）。
//
// 职责：定期列出开着的 PR，对符合全部安全与去重条件的头提交自动拉起 `node tools/local_gate.mjs --pr=<N>`，
// 与 GitHub Actions 托管 CI 并行竞跑并按工作单元分摊负载；PR 推送新提交 / 关闭 / 转草稿时自动终止旧头提交的进程树。
// 跑什么、怎么判、写什么状态全部归 local_gate.mjs，本文件只决定「起不起 / 停不停」。
//
// 四层 fork 安全边界（失败关闭，与 Fushi sched_auto_gate_fork_guard_test.dart 同口径）：
// 1. 解析层（parsePullRequest）：读不出明确同仓标识（isCrossRepository === false 或同 repo id + 非 fork）一律判 fork；
// 2. 跳过规则层（autoGateSkipReason）：fork 判定排在第一且任何标签/作者/分支名均不可绕过；
// 3. 调度计划层（autoGatePlan）：再次拒绝 fork PR；
// 4. 启动层（launchLocalGate）：spawn 前最后一次硬拒绝 fork PR。
//
// 用法：
//   node tools/auto_gate.mjs [--config <path>] [--repo=hajisensai/fushi-layout] [--base=main]
//     [--poll-seconds=120] [--max-running=1] [--wsl-distro=fl-local-ref] [--wsl-user=<user>] [--jobs=4]
//     [--enable] [--once] [--dry-run] [--status]

import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  statSync,
  unlinkSync,
} from 'node:fs';
import { spawn, spawnSync } from 'node:child_process';
import { dirname, isAbsolute, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { resolveExecutable } from '../conformance/reference/proc.mjs';
import { mergeNotPermittedReason } from './gate_policy.mjs';
import { readBaseAllowlist } from './local_gate.mjs';
import {
  EXIT_ALREADY_RUNNING,
  EXIT_NOT_PERMITTED,
  EXIT_SETUP,
  gateClaimsDir,
  gateCodeHash,
  gateLocksDir,
  gateRecordsDir,
  gateStateDir,
  isGateLockHeld,
  isPidAlive,
  plainPath,
  readGateConclusion,
  resolveGitCommonDir,
  writeJsonAtomic,
} from './local_gate_lock.mjs';
import {
  DEFAULT_REPO,
  fetchCombinedStatuses,
  GATE_CONTEXT,
  githubApi,
  isValidSha,
  resolveGitHubToken,
  validateRepo,
} from './unit_status.mjs';

const REPO_ROOT = plainPath(resolve(dirname(fileURLToPath(import.meta.url)), '..'));
const LOCAL_GATE_SCRIPT = resolve(dirname(fileURLToPath(import.meta.url)), 'local_gate.mjs');

/** 默认轮询间隔（秒）。 */
export const DEFAULT_POLL_SECONDS = 120;

/** 最小允许轮询间隔（秒）。 */
export const MIN_POLL_SECONDS = 30;

/** GitHub 不可达时的最大退避间隔（秒，30 分钟）。 */
export const MAX_BACKOFF_SECONDS = 1800;

/** 同一头提交在未得出结论时的最大自动启动次数。 */
export const MAX_STARTS_PER_HEAD = 2;

/** 认领账本保留天数。 */
export const CLAIM_RETENTION_DAYS = 14;

/** 集成 PR 分支前缀（优先认领）。 */
export const INTEG_BRANCH_PREFIXES = Object.freeze(['integ/', 'integration/']);

/**
 * 解析一条 PR 记录（同时兼容 GitHub REST API `/pulls` 与 `gh pr list --json` 两种格式）。
 * 失败关闭：
 * - 非法/缺 number 或 40 位 hex head SHA 返回 null；
 * - 无法明确证明「同仓非 fork」一律 `fork: true`；
 * - 无法明确证明「非草稿」一律 `draft: true`。
 * @param {unknown} raw
 * @param {{ repo: string }} opts
 * @returns {{
 *   number: number,
 *   sha: string,
 *   headRef: string,
 *   baseRef: string,
 *   author: string,
 *   labels: string[],
 *   draft: boolean,
 *   fork: boolean,
 *   gateGreen: boolean,
 * } | null}
 */
export function parsePullRequest(raw, { repo }) {
  if (!raw || typeof raw !== 'object') return null;
  const r = /** @type {any} */ (raw);
  const number = r.number;
  if (!Number.isInteger(number) || number <= 0) return null;

  // 格式 A：gh pr list --json（含 headRefOid / isCrossRepository）
  if ('headRefOid' in r || 'isCrossRepository' in r) {
    const sha = r.headRefOid;
    if (!isValidSha(sha)) return null;
    const labels = Array.isArray(r.labels)
      ? r.labels.map((l) => (l && typeof l.name === 'string' ? l.name : '')).filter(Boolean)
      : [];
    const rollup = Array.isArray(r.statusCheckRollup) ? r.statusCheckRollup : [];
    const gateGreen = rollup.some(
      (s) => s && typeof s === 'object' && s.context === GATE_CONTEXT && String(s.state).toUpperCase() === 'SUCCESS',
    );
    return {
      number,
      sha,
      headRef: typeof r.headRefName === 'string' ? r.headRefName : '',
      baseRef: typeof r.baseRefName === 'string' ? r.baseRefName : '',
      author: r.author && typeof r.author.login === 'string' ? r.author.login : '',
      labels,
      draft: r.isDraft !== false,
      // 只有字面量 false 才认为不是 fork
      fork: r.isCrossRepository !== false,
      gateGreen,
    };
  }

  // 格式 B：GitHub REST API GET /repos/<repo>/pulls
  const sha = r.head?.sha;
  if (!isValidSha(sha)) return null;
  const headRepo = r.head?.repo;
  const baseRepo = r.base?.repo;
  const sameRepo =
    Boolean(headRepo && baseRepo) &&
    typeof headRepo.id === 'number' &&
    typeof baseRepo.id === 'number' &&
    headRepo.id === baseRepo.id &&
    typeof headRepo.full_name === 'string' &&
    headRepo.full_name === repo &&
    headRepo.fork === false;
  const labels = Array.isArray(r.labels)
    ? r.labels.map((l) => (l && typeof l.name === 'string' ? l.name : '')).filter(Boolean)
    : [];
  return {
    number,
    sha,
    headRef: typeof r.head?.ref === 'string' ? r.head.ref : '',
    baseRef: typeof r.base?.ref === 'string' ? r.base.ref : '',
    author: r.user && typeof r.user.login === 'string' ? r.user.login : '',
    labels,
    draft: r.draft !== false,
    fork: !sameRepo,
    gateGreen: r.gateGreen === true,
  };
}

/**
 * 第 2 层安全守卫：判断单条 PR 本身是否应跳过（允许认领返回 null）。
 * fork 判定始终排在第一位，任何白名单作者、标签或分支名都不可绕过。
 * @param {{
 *   number: number,
 *   sha: string,
 *   headRef: string,
 *   baseRef: string,
 *   author: string,
 *   labels: string[],
 *   draft: boolean,
 *   fork: boolean,
 *   gateGreen: boolean,
 * }} pr
 * @param {{ base: string, allowlist: readonly string[] | null }} policy
 * @returns {string | null}
 */
export function autoGateSkipReason(pr, { base, allowlist }) {
  if (!pr || pr.fork !== false) return 'fork PR 永不自动认领（安全边界）';
  if (pr.baseRef !== base) return `目标分支是 ${pr.baseRef}，非 ${base}`;
  if (pr.draft !== false) return '草稿 PR 不自动认领';
  const denied = mergeNotPermittedReason({ author: pr.author, labels: pr.labels, allowlist });
  if (denied) return denied;
  if (pr.gateGreen) return `${GATE_CONTEXT} 已绿`;
  return null;
}

/** @param {string} headRef */
export function isIntegrationBranch(headRef) {
  return INTEG_BRANCH_PREFIXES.some((p) => headRef.startsWith(p));
}

/**
 * 纯函数调度器（第 3 层守卫）：根据开着的 PR 列表、当前运行中的子进程与已知账本，决定本轮要停止与启动的任务。
 * @param {{
 *   prs: Array<ReturnType<typeof parsePullRequest>>,
 *   active: Array<{ number: number, sha: string, headRef: string }>,
 *   base: string,
 *   allowlist: readonly string[] | null,
 *   maxRunning: number,
 *   enabled: boolean,
 *   isSettled: (sha: string) => string | null,
 * }} input
 * @returns {{
 *   cancel: Array<{ number: number, sha: string, reason: string }>,
 *   start: Array<NonNullable<ReturnType<typeof parsePullRequest>>>,
 *   waiting: Array<NonNullable<ReturnType<typeof parsePullRequest>>>,
 *   skipped: Record<number, string>,
 * }}
 */
export function autoGatePlan({ prs, active, base, allowlist, maxRunning, enabled, isSettled }) {
  /** @type {Array<{ number: number, sha: string, reason: string }>} */
  const cancel = [];
  /** @type {Record<number, string>} */
  const skipped = {};
  const validPrs = prs.filter((p) => p !== null);
  const byNumber = new Map(validPrs.map((p) => [p.number, p]));

  // 1. 先核对正在运行的任务：关闭 / 推了新提交 / 转草稿 / 已绿 / 开关关闭 / 变 fork → 立刻终止
  const survivingActive = [];
  for (const run of active) {
    if (!enabled) {
      cancel.push({ number: run.number, sha: run.sha, reason: 'autoGate 已关闭' });
      continue;
    }
    const pr = byNumber.get(run.number);
    if (!pr) {
      cancel.push({ number: run.number, sha: run.sha, reason: 'PR 已关闭或不再针对目标分支' });
      continue;
    }
    if (pr.fork !== false) {
      cancel.push({ number: run.number, sha: run.sha, reason: 'fork PR 永不自动认领（安全边界）' });
      continue;
    }
    if (pr.sha !== run.sha) {
      cancel.push({ number: run.number, sha: run.sha, reason: `PR 已推送新提交 ${pr.sha.slice(0, 10)}` });
      continue;
    }
    const skip = autoGateSkipReason(pr, { base, allowlist });
    if (skip) {
      cancel.push({ number: run.number, sha: run.sha, reason: skip });
      continue;
    }
    survivingActive.push(run);
  }

  if (!enabled) {
    return { cancel, start: [], waiting: [], skipped };
  }

  const activeShas = new Set(survivingActive.map((r) => r.sha));
  /** @type {Array<NonNullable<ReturnType<typeof parsePullRequest>>>} */
  const candidates = [];

  for (const pr of validPrs) {
    // 第 3 层显式再挡一次 fork
    if (pr.fork !== false) {
      skipped[pr.number] = 'fork PR 永不自动认领（安全边界）';
      continue;
    }
    const skip = autoGateSkipReason(pr, { base, allowlist });
    if (skip) {
      skipped[pr.number] = skip;
      continue;
    }
    if (activeShas.has(pr.sha)) {
      skipped[pr.number] = '正在运行';
      continue;
    }
    const settledReason = isSettled(pr.sha);
    if (settledReason) {
      skipped[pr.number] = settledReason;
      continue;
    }
    candidates.push(pr);
  }

  // 集成分支优先，其余按最新 PR 编号降序
  candidates.sort((a, b) => {
    const ai = isIntegrationBranch(a.headRef) ? 0 : 1;
    const bi = isIntegrationBranch(b.headRef) ? 0 : 1;
    if (ai !== bi) return ai - bi;
    return b.number - a.number;
  });

  const cap = Math.max(1, Math.min(2, maxRunning));
  const freeSlots = Math.max(0, cap - survivingActive.length);
  const start = [];
  const waiting = [];
  const claimedShas = new Set(activeShas);

  for (const pr of candidates) {
    if (claimedShas.has(pr.sha)) {
      skipped[pr.number] = '同一 head SHA 已被另一条 PR 认领';
      continue;
    }
    if (start.length < freeSlots) {
      start.push(pr);
      claimedShas.add(pr.sha);
    } else {
      waiting.push(pr);
    }
  }

  return { cancel, start, waiting, skipped };
}

/**
 * 读取认领账本 `<claimsDir>/<sha>.json`。
 * @param {string} claimsDir
 * @param {string} sha
 */
export function readClaimEntry(claimsDir, sha) {
  if (!isValidSha(sha)) return null;
  const p = join(claimsDir, `${sha}.json`);
  if (!existsSync(p)) return null;
  try {
    const j = JSON.parse(readFileSync(p, 'utf8'));
    if (!j || typeof j !== 'object') return null;
    return {
      sha,
      pr: Number(j.pr) || 0,
      starts: Number(j.starts) || 0,
      concluded: Boolean(j.concluded),
      lastExit: typeof j.lastExit === 'number' ? j.lastExit : null,
      updatedAt: typeof j.updatedAt === 'string' ? j.updatedAt : '',
    };
  } catch {
    return null;
  }
}

/** 写入认领账本。 */
export function writeClaimEntry(claimsDir, entry) {
  if (!isValidSha(entry.sha)) throw new Error(`sha 非法：${entry.sha}`);
  writeJsonAtomic(join(claimsDir, `${entry.sha}.json`), {
    ...entry,
    updatedAt: new Date().toISOString(),
  });
}

/** 清理超过 14 天的旧认领账本。 */
export function pruneOldClaims(claimsDir, nowMs = Date.now()) {
  if (!existsSync(claimsDir)) return 0;
  const cutoff = nowMs - CLAIM_RETENTION_DAYS * 86400 * 1000;
  let removed = 0;
  for (const name of readdirSync(claimsDir)) {
    if (!name.endsWith('.json')) continue;
    const p = join(claimsDir, name);
    try {
      if (statSync(p).mtimeMs < cutoff) {
        unlinkSync(p);
        removed++;
      }
    } catch {
      // ignore
    }
  }
  return removed;
}

/**
 * 读取自动认领配置（默认读取 `<stateDir>/auto-gate.json`，命令行参数可覆盖）。
 * 默认关闭，防止未显式开启时意外在后台跑；传 `--enable` 或配置里 `"enabled": true` 时开启。
 * @param {string[]} argv
 * @param {string} defaultConfigPath
 */
export function loadAutoGateConfig(argv, defaultConfigPath) {
  /** @type {Record<string, string>} */
  const cli = {};
  /** @type {Set<string>} */
  const flags = new Set();
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (['--once', '--dry-run', '--status', '--enable'].includes(a)) {
      flags.add(a.slice(2));
    } else if (a.startsWith('--')) {
      const eq = a.indexOf('=');
      if (eq > 2) {
        cli[a.slice(2, eq)] = a.slice(eq + 1);
      } else {
        const val = argv[++i];
        if (val === undefined) throw new Error(`参数 ${a} 缺少取值`);
        cli[a.slice(2)] = val;
      }
    } else {
      throw new Error(`未知参数：${a}`);
    }
  }

  const configPath = cli.config ? resolve(cli.config) : defaultConfigPath;
  /** @type {Record<string, any>} */
  let fileCfg = {};
  if (existsSync(configPath)) {
    const parsed = JSON.parse(readFileSync(configPath, 'utf8'));
    if (parsed && typeof parsed === 'object') {
      fileCfg = parsed.autoGate && typeof parsed.autoGate === 'object' ? parsed.autoGate : parsed;
    }
  }

  const enabled = flags.has('enable') ? true : fileCfg.enabled === true;
  const repo = validateRepo(cli.repo || fileCfg.repo || DEFAULT_REPO);
  const base = String(cli.base || fileCfg.base || 'main').trim();
  const rawPoll = Number(cli['poll-seconds'] ?? fileCfg.pollSeconds ?? DEFAULT_POLL_SECONDS);
  const pollSeconds = Number.isFinite(rawPoll) ? Math.max(MIN_POLL_SECONDS, Math.floor(rawPoll)) : DEFAULT_POLL_SECONDS;
  const rawMax = Number(cli['max-running'] ?? fileCfg.maxRunning ?? 1);
  const maxRunning = Number.isFinite(rawMax) ? Math.max(1, Math.min(2, Math.floor(rawMax))) : 1;
  const wslDistro = String(cli['wsl-distro'] ?? fileCfg.wslDistro ?? process.env.FL_LOCAL_GATE_WSL_DISTRO ?? 'fl-local-ref');
  const wslUser = String(cli['wsl-user'] ?? fileCfg.wslUser ?? process.env.FL_LOCAL_GATE_WSL_USER ?? '');
  const rawJobs = Number(cli.jobs ?? fileCfg.jobs ?? process.env.FL_LOCAL_JOBS ?? 4);
  const jobs = Number.isFinite(rawJobs) && rawJobs > 0 ? Math.floor(rawJobs) : 4;
  const checkout = String(fileCfg.checkout || REPO_ROOT);
  if (!isAbsolute(checkout)) throw new Error(`checkout 须为绝对路径：${checkout}`);

  return {
    configPath,
    enabled,
    repo,
    base,
    pollSeconds,
    maxRunning,
    wslDistro,
    wslUser,
    jobs,
    checkout,
    once: flags.has('once'),
    dryRun: flags.has('dry-run'),
    showStatus: flags.has('status'),
  };
}

/** 结束整棵子进程树（Windows taskkill /T /F；POSIX 进程组 kill）。 */
export function killProcessTree(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return;
  if (process.platform === 'win32') {
    const taskkill = resolveExecutable('taskkill');
    spawnSync(taskkill, ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
    return;
  }
  try {
    process.kill(-pid, 'SIGTERM');
  } catch {
    try {
      process.kill(pid, 'SIGTERM');
    } catch {
      // already exited
    }
  }
}

/**
 * 第 4 层安全守卫：真正启动 `local_gate.mjs` 前最后一次强制拦截 fork PR。
 * @param {NonNullable<ReturnType<typeof parsePullRequest>>} pr
 * @param {ReturnType<typeof loadAutoGateConfig>} cfg
 * @param {typeof spawn} [spawnFn]
 */
export function launchLocalGate(pr, cfg, spawnFn = spawn) {
  if (!pr || pr.fork !== false) {
    throw new Error(`安全守卫拒绝：PR #${pr?.number ?? '?'} 为 fork PR，禁止自动启动本机门`);
  }
  const node = resolveExecutable('node');
  const args = [
    LOCAL_GATE_SCRIPT,
    `--pr=${pr.number}`,
    `--repo=${cfg.repo}`,
    `--base=${cfg.base}`,
    `--wsl-distro=${cfg.wslDistro}`,
    `--jobs=${cfg.jobs}`,
    ...(cfg.wslUser ? [`--wsl-user=${cfg.wslUser}`] : []),
  ];
  return spawnFn(node, args, {
    cwd: cfg.checkout,
    stdio: 'inherit',
    detached: process.platform !== 'win32',
    windowsHide: true,
  });
}

/** 拉取仓库开着的 PR，并补充每个候选同仓非草稿 PR 的 `gate` 状态。 */
async function pollOpenPullRequests(token, cfg) {
  /** @type {any[]} */
  const rawPrs = [];
  for (let page = 1; page <= 5; page++) {
    const r = await githubApi(
      token,
      'GET',
      `/repos/${cfg.repo}/pulls?state=open&base=${encodeURIComponent(cfg.base)}&sort=updated&direction=desc&per_page=100&page=${page}`,
    );
    if (r.status >= 300 || !Array.isArray(r.data)) {
      throw new Error(`查询开着的 PR 失败：HTTP ${r.status} ${r.data?.message ?? ''}`);
    }
    rawPrs.push(...r.data);
    if (r.data.length < 100) break;
  }
  const parsed = rawPrs.map((raw) => parsePullRequest(raw, { repo: cfg.repo })).filter((p) => p !== null);

  // 只为同仓非草稿 PR 查一次 combined status，避免消耗过多 API 配额
  for (const pr of parsed) {
    if (pr.fork || pr.draft) continue;
    const combined = await fetchCombinedStatuses(token, cfg.repo, pr.sha);
    if (combined[GATE_CONTEXT] === 'success') {
      pr.gateGreen = true;
    }
  }
  return parsed;
}

/** 判断 local_gate 退出码是否意味着该头提交已得出最终结论（0 绿 / 1 红 / 77 不许合）。 */
export function isConclusiveExitCode(code) {
  return code === 0 || code === 1 || code === EXIT_NOT_PERMITTED;
}

async function main() {
  const commonDir = resolveGitCommonDir(REPO_ROOT);
  const stateDir = gateStateDir(commonDir);
  const locksDir = gateLocksDir(commonDir);
  const recordsDir = gateRecordsDir(commonDir);
  const claimsDir = gateClaimsDir(commonDir);
  const statusFile = join(stateDir, 'auto-gate-status.json');
  const defaultConfigPath = join(stateDir, 'auto-gate.json');

  let cfg;
  try {
    cfg = loadAutoGateConfig(process.argv.slice(2), defaultConfigPath);
  } catch (e) {
    console.error(`参数或配置错误：${e.message}`);
    return 64;
  }

  if (cfg.showStatus) {
    if (!existsSync(statusFile)) {
      console.log(`auto-gate: 未运行（无状态文件 ${statusFile}；配置文件 ${cfg.configPath}）`);
      return 0;
    }
    const st = JSON.parse(readFileSync(statusFile, 'utf8'));
    const alive = Number.isInteger(st.pid) && isPidAlive(st.pid);
    console.log(JSON.stringify({ ...st, daemonAlive: alive }, null, 2));
    return 0;
  }

  if (!cfg.enabled && !cfg.dryRun) {
    console.log(
      `auto-gate: 默认未启用。请在 ${cfg.configPath} 写入 {"enabled": true}，或带 --enable 启动（--dry-run 可只读演练）。`,
    );
    return 0;
  }

  const token = resolveGitHubToken();
  if (!token) {
    console.error('auto-gate: 缺少 GitHub 令牌（GH_TOKEN / GITHUB_TOKEN 或 gh auth login）');
    return EXIT_SETUP;
  }

  mkdirSync(stateDir, { recursive: true });
  pruneOldClaims(claimsDir);

  /** @type {Map<number, { number: number, sha: string, headRef: string, child: import('node:child_process').ChildProcess }>} */
  const active = new Map();
  let backoffSeconds = cfg.pollSeconds;
  let inOutage = false;
  let stopped = false;

  const stopAll = () => {
    stopped = true;
    for (const run of active.values()) {
      killProcessTree(run.child.pid);
    }
    active.clear();
  };
  process.on('SIGINT', () => {
    stopAll();
    process.exit(0);
  });
  process.on('SIGTERM', () => {
    stopAll();
    process.exit(0);
  });

  const tick = async () => {
    const currentCfg = cfg.once ? cfg : loadAutoGateConfig(process.argv.slice(2), defaultConfigPath);
    const gateCode = gateCodeHash(LOCAL_GATE_SCRIPT);
    const allowlist = readBaseAllowlist(currentCfg.checkout, currentCfg.base);
    let prs;
    try {
      prs = await pollOpenPullRequests(token, currentCfg);
      if (inOutage) {
        console.log(`[${new Date().toISOString()}] auto-gate: GitHub 轮询已恢复`);
        inOutage = false;
      }
      backoffSeconds = currentCfg.pollSeconds;
    } catch (e) {
      if (!inOutage) {
        console.error(`[${new Date().toISOString()}] auto-gate: GitHub 不可达，开始退避：${e.message}`);
        inOutage = true;
      }
      backoffSeconds = Math.min(MAX_BACKOFF_SECONDS, backoffSeconds * 2);
      writeJsonAtomic(statusFile, {
        pid: process.pid,
        enabled: currentCfg.enabled,
        repo: currentCfg.repo,
        base: currentCfg.base,
        lastPollAt: new Date().toISOString(),
        outage: e.message,
        nextPollSeconds: backoffSeconds,
        active: [...active.values()].map((a) => ({ pr: a.number, sha: a.sha, headRef: a.headRef })),
      });
      return;
    }

    const plan = autoGatePlan({
      prs,
      active: [...active.values()].map((a) => ({ number: a.number, sha: a.sha, headRef: a.headRef })),
      base: currentCfg.base,
      allowlist,
      maxRunning: currentCfg.maxRunning,
      enabled: currentCfg.enabled || currentCfg.dryRun,
      isSettled: (sha) => {
        if (isGateLockHeld(locksDir, sha)) return '本机门锁已被持有';
        const concluded = readGateConclusion(recordsDir, sha, { gateCode });
        if (concluded) return `本机门已得出结论（${concluded}）`;
        const claim = readClaimEntry(claimsDir, sha);
        if (claim?.concluded) return `认领账本已结案（exit=${claim.lastExit}）`;
        if (claim && claim.starts >= MAX_STARTS_PER_HEAD) {
          return `该头提交已尝试启动 ${claim.starts} 次无结论，不再自动重试`;
        }
        return null;
      },
    });

    if (currentCfg.dryRun) {
      console.log(
        JSON.stringify(
          {
            repo: currentCfg.repo,
            base: currentCfg.base,
            start: plan.start.map((p) => ({ pr: p.number, sha: p.sha.slice(0, 10), headRef: p.headRef, author: p.author })),
            waiting: plan.waiting.map((p) => ({ pr: p.number, sha: p.sha.slice(0, 10), headRef: p.headRef })),
            skipped: plan.skipped,
          },
          null,
          2,
        ),
      );
      return;
    }

    for (const c of plan.cancel) {
      const running = active.get(c.number);
      if (running) {
        console.log(`[${new Date().toISOString()}] auto-gate: 终止 PR #${c.number} (${c.sha.slice(0, 10)})：${c.reason}`);
        killProcessTree(running.child.pid);
        active.delete(c.number);
      }
    }

    for (const pr of plan.start) {
      const prev = readClaimEntry(claimsDir, pr.sha);
      const starts = (prev?.starts ?? 0) + 1;
      writeClaimEntry(claimsDir, {
        sha: pr.sha,
        pr: pr.number,
        starts,
        concluded: false,
        lastExit: null,
      });
      console.log(
        `[${new Date().toISOString()}] auto-gate: 认领 PR #${pr.number} (${pr.headRef} @ ${pr.sha.slice(0, 10)})，第 ${starts} 次启动`,
      );
      const child = launchLocalGate(pr, currentCfg);
      active.set(pr.number, { number: pr.number, sha: pr.sha, headRef: pr.headRef, child });
      child.on('close', (code) => {
        const cur = active.get(pr.number);
        if (cur?.child === child) active.delete(pr.number);
        const exitCode = typeof code === 'number' ? code : 1;
        const concluded = isConclusiveExitCode(exitCode);
        // 75（锁忙）不算一次失败尝试
        const curClaim = readClaimEntry(claimsDir, pr.sha);
        writeClaimEntry(claimsDir, {
          sha: pr.sha,
          pr: pr.number,
          starts: exitCode === EXIT_ALREADY_RUNNING ? Math.max(0, (curClaim?.starts ?? starts) - 1) : curClaim?.starts ?? starts,
          concluded: concluded || Boolean(curClaim?.concluded),
          lastExit: exitCode,
        });
        console.log(
          `[${new Date().toISOString()}] auto-gate: PR #${pr.number} (${pr.sha.slice(0, 10)}) 结束 exit=${exitCode}（${concluded ? '已结案' : '未结案'}）`,
        );
      });
    }

    writeJsonAtomic(statusFile, {
      pid: process.pid,
      enabled: currentCfg.enabled,
      repo: currentCfg.repo,
      base: currentCfg.base,
      lastPollAt: new Date().toISOString(),
      outage: null,
      nextPollSeconds: backoffSeconds,
      active: [...active.values()].map((a) => ({ pr: a.number, sha: a.sha, headRef: a.headRef })),
      waiting: plan.waiting.map((p) => ({ pr: p.number, sha: p.sha.slice(0, 10), headRef: p.headRef })),
    });
  };

  if (cfg.once || cfg.dryRun) {
    await tick();
    // --once 时等待已启动的子进程结束
    if (!cfg.dryRun && active.size > 0) {
      await Promise.all(
        [...active.values()].map(
          (a) =>
            new Promise((r) => {
              a.child.once('close', () => r(undefined));
            }),
        ),
      );
    }
    return 0;
  }

  console.log(
    `auto-gate: 启动轮询（repo=${cfg.repo} base=${cfg.base} poll=${cfg.pollSeconds}s maxRunning=${cfg.maxRunning} wsl=${cfg.wslDistro}）`,
  );
  while (!stopped) {
    await tick();
    if (stopped) break;
    await new Promise((r) => setTimeout(r, backoffSeconds * 1000));
  }
  return 0;
}

if (resolve(process.argv[1] ?? '') === fileURLToPath(import.meta.url)) {
  main().then(
    (code) => process.exit(code),
    (e) => {
      console.error(`auto_gate 异常：${e.message}`);
      process.exit(1);
    },
  );
}
