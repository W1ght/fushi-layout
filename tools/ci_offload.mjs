#!/usr/bin/env node
// 把 PR 的跨平台检查（determinism 矩阵、determinism-compare、webkit-host）转到维护者 fork 上跑。
//
// 背景：Actions 的并发名额按仓库所有者计算，主仓库同时只能跑约 20 个 job（macOS 最多 5 个），
// 所有 PR 都在那里排队。主仓库的 PR 只跑必需检查（rust、reference、windows-painter），
// 维护者用本脚本把 PR head 提交推到 fork 的 `pr-<编号>` 分支，fork 的 ci.yml 在 push 时跑全矩阵。
// 合并条件：主仓库的必需检查通过，且 fork 上同一 SHA 的 determinism-compare 与 webkit-host 通过。
//
//   GH_TOKEN=$(gh auth token) node tools/ci_offload.mjs push <pr>
//   GH_TOKEN=$(gh auth token) node tools/ci_offload.mjs status <pr>
//
// 只经 GitHub REST API 操作（fork 与主仓库共享对象库，直接把 fork 的分支指向 PR head SHA），
// 不调用 git / gh 等外部命令。令牌只在维护者本机使用，主仓库 CI 不持有 fork 的凭据。
// 环境变量：GH_TOKEN 或 GITHUB_TOKEN（需能写 fork 的 contents）；FL_CI_UPSTREAM（默认
// hajisensai/fushi-layout）；FL_CI_FORK（默认 W1ght/fushi-layout）。
// 退出码：0 通过（push：已推送）；1 有检查失败；2 用法 / 网络 / 权限错误；3 还没跑完或还没有运行。
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';

/** fork 上要看的 job（名字与 ci.yml 的 job 名一致）。 */
export const OFFLOADED_JOBS = Object.freeze(['determinism-compare', 'webkit-host']);
const WORKFLOW_PATH = '.github/workflows/ci.yml';

/** @param {string} s @returns {string} */
function repoName(s) {
  if (!/^[A-Za-z0-9-]+\/[A-Za-z0-9._-]+$/.test(s)) throw new Error(`仓库名不合法：${s}`);
  return s;
}

/** @param {string} s @returns {number} */
export function prNumber(s) {
  if (!/^[1-9][0-9]{0,6}$/.test(s ?? '')) throw new Error(`PR 编号不合法：${s}`);
  return Number(s);
}

/** @param {number} pr @returns {string} fork 上的分支名 */
export function forkBranch(pr) {
  return `pr-${pr}`;
}

/**
 * 由 fork 上的运行与 job 得出结论。
 * @param {{status: string, conclusion: string | null} | null} run
 * @param {{name: string, status: string, conclusion: string | null}[]} jobs
 * @returns {{state: 'success' | 'failure' | 'pending', jobs: Record<string, string>}}
 */
export function summarize(run, jobs) {
  /** @type {Record<string, string>} */
  const out = {};
  for (const name of OFFLOADED_JOBS) {
    const j = jobs.find((x) => x.name === name);
    out[name] = !j ? 'missing' : j.status === 'completed' ? (j.conclusion ?? 'unknown') : j.status;
  }
  if (!run) return { state: 'pending', jobs: out };
  const vals = Object.values(out);
  if (vals.some((v) => ['failure', 'cancelled', 'timed_out', 'action_required', 'startup_failure', 'skipped', 'neutral', 'stale', 'unknown'].includes(v))) {
    return { state: 'failure', jobs: out };
  }
  if (vals.every((v) => v === 'success')) return { state: 'success', jobs: out };
  // 运行已结束但 job 缺失，也算失败（例如 workflow 被改坏、job 改名）。
  if (run.status === 'completed') return { state: 'failure', jobs: out };
  return { state: 'pending', jobs: out };
}

/**
 * @param {string} token
 * @param {string} method
 * @param {string} path 以 `/` 开头的 REST 路径
 * @param {unknown} [body]
 * @returns {Promise<{status: number, data: any}>}
 */
async function api(token, method, path, body) {
  const r = await fetch(`https://api.github.com${path}`, {
    method,
    headers: {
      accept: 'application/vnd.github+json',
      authorization: `Bearer ${token}`,
      'x-github-api-version': '2022-11-28',
      'user-agent': 'fushi-layout-ci-offload',
      ...(body === undefined ? {} : { 'content-type': 'application/json' }),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await r.text();
  return { status: r.status, data: text ? JSON.parse(text) : null };
}

/** @param {{status: number, data: any}} r @param {string} what */
function must(r, what) {
  if (r.status >= 300) throw new Error(`${what} 失败：HTTP ${r.status} ${r.data?.message ?? ''}`);
  return r.data;
}

/** @param {string} token @param {string} upstream @param {number} pr @returns {Promise<string>} PR head SHA */
async function prHead(token, upstream, pr) {
  const d = must(await api(token, 'GET', `/repos/${upstream}/pulls/${pr}`), `读取 ${upstream}#${pr}`);
  return d.head.sha;
}

/** @param {string} token @param {string} fork @param {number} pr @param {string} sha */
async function pushHead(token, fork, pr, sha) {
  const ref = `heads/${forkBranch(pr)}`;
  const cur = await api(token, 'GET', `/repos/${fork}/git/ref/${ref}`);
  if (cur.status === 200 && cur.data.object?.sha === sha) return 'unchanged';
  if (cur.status === 200) {
    must(await api(token, 'PATCH', `/repos/${fork}/git/refs/${ref}`, { sha, force: true }), `更新 ${fork} 的 ${ref}`);
    return 'updated';
  }
  if (cur.status !== 404) must(cur, `读取 ${fork} 的 ${ref}`);
  must(await api(token, 'POST', `/repos/${fork}/git/refs`, { ref: `refs/${ref}`, sha }), `在 ${fork} 创建 ${ref}`);
  return 'created';
}

/** @param {string} token @param {string} fork @param {string} sha */
async function forkRun(token, fork, sha) {
  const d = must(await api(token, 'GET', `/repos/${fork}/actions/runs?head_sha=${sha}&event=push&per_page=50`), `查询 ${fork} 的运行`);
  const runs = d.workflow_runs.filter((r) => r.path === WORKFLOW_PATH).sort((a, b) => b.run_number - a.run_number);
  const run = runs[0] ?? null;
  if (!run) return { run: null, jobs: [] };
  const jobs = [];
  for (let page = 1; ; page++) {
    const j = must(await api(token, 'GET', `/repos/${fork}/actions/runs/${run.id}/jobs?per_page=100&page=${page}`), `读取运行 ${run.id} 的 job`);
    jobs.push(...j.jobs);
    if (j.jobs.length < 100) break;
  }
  return { run, jobs };
}

async function main() {
  const [cmd, arg] = process.argv.slice(2);
  const token = process.env.GH_TOKEN || process.env.GITHUB_TOKEN || '';
  if (!['push', 'status'].includes(cmd ?? '')) {
    console.error('用法：node tools/ci_offload.mjs push|status <pr>');
    return 2;
  }
  if (!token) {
    console.error('需要 GH_TOKEN（例如 GH_TOKEN=$(gh auth token)），令牌要能写 fork 的 contents');
    return 2;
  }
  const upstream = repoName(process.env.FL_CI_UPSTREAM || 'hajisensai/fushi-layout');
  const fork = repoName(process.env.FL_CI_FORK || 'W1ght/fushi-layout');
  const pr = prNumber(arg);
  const sha = await prHead(token, upstream, pr);
  if (cmd === 'push') {
    const how = await pushHead(token, fork, pr, sha);
    console.log(JSON.stringify({ pr, sha, fork, branch: forkBranch(pr), ref: how }));
    return 0;
  }
  const { run, jobs } = await forkRun(token, fork, sha);
  const s = summarize(run, jobs);
  console.log(
    JSON.stringify(
      {
        pr,
        sha,
        fork,
        branch: forkBranch(pr),
        run: run ? { id: run.id, url: run.html_url, status: run.status, conclusion: run.conclusion } : null,
        ...s,
      },
      null,
      2,
    ),
  );
  return s.state === 'success' ? 0 : s.state === 'failure' ? 1 : 3;
}

if (resolve(process.argv[1] ?? '') === fileURLToPath(import.meta.url)) {
  main().then(
    (code) => process.exit(code),
    (e) => {
      console.error(e.message);
      process.exit(2);
    },
  );
}
