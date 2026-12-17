// 本机门互斥锁、崩溃清理与结论记录（对应 Fushi 的 local_gate_lock.dart + local_gate_conclusion.dart）。
//
// 不变量：
// - 每个 head SHA 同时只允许一个本机门实例运行（通过 `<git common dir>/fl-local-gate/locks/<sha>.lock` 互斥）。
// - `<sha>.json` 记录持有者的 pid、启动时间、runId 与它创建的全部 worktree 绝对路径（先写账本再建 worktree）。
// - 进程崩溃留下的锁被下一次运行接管：先按账本清理已死进程留下的 worktree，再开新 worktree；
//   同时清扫其他已死头提交的孤儿账本，绝不按目录名模式误删他人 worktree。
// - `<git common dir>/fl-local-gate/records/<sha>.json` 记录全量跑完的结论（带 gateCodeHash），
//   自动认领进程据此避免对已出结论的同一提交反复重跑。

import { createHash } from 'node:crypto';
import {
  closeSync,
  existsSync,
  mkdirSync,
  openSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from 'node:fs';
import { execFileSync, spawnSync } from 'node:child_process';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { resolveExecutable } from '../conformance/reference/proc.mjs';
import { isValidSha, PR_UNITS } from './unit_status.mjs';

/** 同一头提交已有另一个本机门进程持有锁时的退出码（EX_TEMPFAIL）。 */
export const EXIT_ALREADY_RUNNING = 75;

/** 无法准备提交 / worktree / 环境时的退出码（不算提交结论）。 */
export const EXIT_SETUP = 70;

/** 本机门全绿但 GitHub commit status 回读不一致时的退出码（EX_IOERR）。 */
export const EXIT_STATUS_NOT_WRITTEN = 74;

/** 作者不在白名单且无 merge-approved 标签时的退出码（EX_NOPERM）。 */
export const EXIT_NOT_PERMITTED = 77;

/** 结论记录格式版本（字段结构变更时递增）。 */
export const RECORD_VERSION = 1;

/** 存放在 `<git common dir>` 下的状态子目录名。 */
export const LOCAL_GATE_STATE_DIR = 'fl-local-gate';

/** @param {string} commonDir */
export function gateStateDir(commonDir) {
  return join(commonDir, LOCAL_GATE_STATE_DIR);
}

/** @param {string} commonDir */
export function gateLocksDir(commonDir) {
  return join(gateStateDir(commonDir), 'locks');
}

/** @param {string} commonDir */
export function gateRecordsDir(commonDir) {
  return join(gateStateDir(commonDir), 'records');
}

/** @param {string} commonDir */
export function gateClaimsDir(commonDir) {
  return join(gateStateDir(commonDir), 'auto-claims');
}

/**
 * 解析仓库的 git common dir（绝对路径，所有 worktree 共用）。
 * @param {string} repoRoot
 * @returns {string}
 */
export function resolveGitCommonDir(repoRoot) {
  const git = resolveExecutable('git');
  const raw = execFileSync(git, ['rev-parse', '--path-format=absolute', '--git-common-dir'], {
    cwd: repoRoot,
    encoding: 'utf8',
  }).trim();
  return plainPath(raw);
}

/** 去掉 Windows verbatim 前缀 `\\?\`。 @param {string} p */
export function plainPath(p) {
  return process.platform === 'win32' ? p.replace(/^\\\\\?\\(UNC\\)?/, (_m, unc) => (unc ? '\\\\' : '')) : p;
}

/** @param {Date} [now] */
export function makeRunId(now = new Date()) {
  const rand = Math.floor(Math.random() * 0xffff)
    .toString(36)
    .padStart(3, '0');
  return `${now.getTime().toString(36)}-${rand}`;
}

/**
 * 检查进程号是否存活。`EPERM` 表示进程存活但属于其他用户；`ESRCH` 表示不存在。
 * @param {number} pid
 * @returns {boolean}
 */
export function isPidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    return e?.code === 'EPERM';
  }
}

/**
 * 读取锁账本 JSON，不存在或损坏返回 null。
 * @param {string} ledgerPath
 * @returns {{ pid: number, startedAt: string, runId: string, worktrees: string[] } | null}
 */
export function readLockLedger(ledgerPath) {
  try {
    if (!existsSync(ledgerPath)) return null;
    const j = JSON.parse(readFileSync(ledgerPath, 'utf8'));
    if (!j || typeof j !== 'object') return null;
    return {
      pid: Number.isInteger(j.pid) ? j.pid : 0,
      startedAt: typeof j.startedAt === 'string' ? j.startedAt : new Date(0).toISOString(),
      runId: typeof j.runId === 'string' ? j.runId : '',
      worktrees: Array.isArray(j.worktrees) ? j.worktrees.filter((w) => typeof w === 'string') : [],
    };
  } catch {
    return null;
  }
}

/** @param {string} targetPath @param {unknown} obj */
export function writeJsonAtomic(targetPath, obj) {
  mkdirSync(dirname(targetPath), { recursive: true });
  const tmp = `${targetPath}.${process.pid}.${Date.now()}.tmp`;
  writeFileSync(tmp, `${JSON.stringify(obj, null, 2)}\n`, 'utf8');
  renameSync(tmp, targetPath);
}

/**
 * 只读探测某头提交的锁当前是否被存活进程持有（不修改任何账本）。
 * @param {string} locksDir
 * @param {string} sha
 * @param {(pid: number) => boolean} [pidAliveFn]
 * @returns {boolean}
 */
export function isGateLockHeld(locksDir, sha, pidAliveFn = isPidAlive) {
  if (!isValidSha(sha)) return false;
  const lockPath = join(locksDir, `${sha}.lock`);
  if (!existsSync(lockPath)) return false;
  const ledger = readLockLedger(join(locksDir, `${sha}.json`)) ?? readLockLedger(lockPath);
  if (!ledger) return false;
  return pidAliveFn(ledger.pid);
}

/**
 * 清理本机门账本里登记的单个 worktree（含半删残留）。
 * @param {string} repoRoot
 * @param {string} worktreePath
 * @returns {boolean} 是否已彻底移除
 */
export function removeOwnedWorktree(repoRoot, worktreePath) {
  const git = resolveExecutable('git');
  spawnSync(git, ['worktree', 'remove', '--force', '--force', worktreePath], {
    cwd: repoRoot,
    stdio: 'pipe',
  });
  if (existsSync(worktreePath)) {
    try {
      rmSync(worktreePath, { recursive: true, force: true });
    } catch (e) {
      console.error(`local_gate: 清理 worktree ${worktreePath} 失败：${e.message}`);
    }
  }
  spawnSync(git, ['worktree', 'prune'], { cwd: repoRoot, stdio: 'pipe' });
  return !existsSync(worktreePath);
}

/**
 * 尝试独占获取 `<sha>.lock`（不阻塞等待）。
 * - 活进程持有：返回 `{ acquired: false, holder }`
 * - 成功获取（含接管已死进程遗留锁）：返回 `{ acquired: true, lock }`
 * @param {{
 *   locksDir: string,
 *   sha: string,
 *   now?: Date,
 *   pid?: number,
 *   pidAliveFn?: (pid: number) => boolean,
 * }} opts
 */
export function acquireGateRunLock(opts) {
  const { locksDir, sha, now = new Date(), pid = process.pid, pidAliveFn = isPidAlive } = opts;
  if (!isValidSha(sha)) throw new Error(`sha 非法：${sha}`);
  mkdirSync(locksDir, { recursive: true });
  const lockPath = join(locksDir, `${sha}.lock`);
  const ledgerPath = join(locksDir, `${sha}.json`);
  const runId = makeRunId(now);
  const startedAt = now.toISOString();

  /** @type {{ pid: number, startedAt: string, runId: string, worktrees: string[] } | null} */
  let died = null;
  /** @type {number | null} */
  let fd = null;

  for (let attempt = 0; attempt < 3; attempt++) {
    try {
      fd = openSync(lockPath, 'wx');
      break;
    } catch (e) {
      if (e?.code !== 'EEXIST') throw e;
      const holder = readLockLedger(ledgerPath) ?? readLockLedger(lockPath);
      if (holder && pidAliveFn(holder.pid)) {
        return { acquired: false, holder };
      }
      // 竞争接管已死锁：用单独的 .reap 锁文件确保同时只有一个进程清掉旧锁
      const reapPath = `${lockPath}.reap`;
      let reapFd = null;
      try {
        reapFd = openSync(reapPath, 'wx');
      } catch (reapErr) {
        if (reapErr?.code === 'EEXIST') {
          const reapHolder = readLockLedger(reapPath);
          if (reapHolder && pidAliveFn(reapHolder.pid)) {
            return { acquired: false, holder };
          }
          try {
            unlinkSync(reapPath);
          } catch {
            // 竞争已被另一方清掉
          }
          continue;
        }
        throw reapErr;
      }
      try {
        writeFileSync(reapFd, JSON.stringify({ pid, startedAt, runId }), 'utf8');
        // 再次确认锁持有者确实已死，防止刚建锁还没写账本就被误杀
        const latest = readLockLedger(ledgerPath) ?? readLockLedger(lockPath);
        if (latest && pidAliveFn(latest.pid)) {
          return { acquired: false, holder: latest };
        }
        died = latest;
        try {
          unlinkSync(lockPath);
        } catch (unlinkErr) {
          // Windows 上若活进程仍打开着 lockPath，unlink 会报 EBUSY/EPERM：说明对方活着
          if (unlinkErr?.code === 'EBUSY' || unlinkErr?.code === 'EPERM') {
            return { acquired: false, holder: latest };
          }
        }
      } finally {
        try {
          closeSync(reapFd);
        } catch {
          // ignore
        }
        try {
          unlinkSync(reapPath);
        } catch {
          // ignore
        }
      }
    }
  }

  if (fd === null) {
    return { acquired: false, holder: readLockLedger(ledgerPath) };
  }

  // 上一次运行若未清完 worktree，会在 release() 后保留 ledgerPath（不含 lockPath）；
  // 必须在覆写新账本前读出，交由本次运行 reapDied() 清理。
  died = died ?? readLockLedger(ledgerPath);

  // 把元数据写进 lock 文件本身并保持 fd 打开（Windows 上同时起到操作系统级防删保护）
  writeFileSync(fd, `${JSON.stringify({ pid, startedAt, runId })}\n`, 'utf8');

  /** @type {string[]} */
  const owned = [];
  let released = false;

  const flushLedger = () => {
    writeJsonAtomic(ledgerPath, { pid, startedAt, runId, worktrees: owned });
  };
  flushLedger();

  const lock = {
    sha,
    runId,
    startedAt,
    died,
    get owned() {
      return [...owned];
    },
    /** 在创建 worktree 之前登记归属。 @param {string} wt */
    own(wt) {
      if (!owned.includes(wt)) owned.push(wt);
      flushLedger();
    },
    /** 解除归属（已删除或 --keep 保留时调用）。 @param {string} wt */
    disown(wt) {
      const idx = owned.indexOf(wt);
      if (idx >= 0) owned.splice(idx, 1);
      flushLedger();
    },
    /** 清理已死前任持有的 worktree；清不掉的转入本次账本。 @param {string} repoRoot */
    reapDied(repoRoot) {
      const removed = [];
      for (const wt of died?.worktrees ?? []) {
        if (removeOwnedWorktree(repoRoot, wt)) removed.push(wt);
        else this.own(wt);
      }
      return removed;
    },
    /** 释放锁：无残留 worktree 时删除账本，有残留时保留账本待下次接管清理。 */
    release() {
      if (released) return;
      released = true;
      try {
        if (owned.length === 0) {
          if (existsSync(ledgerPath)) unlinkSync(ledgerPath);
        } else {
          flushLedger();
        }
      } finally {
        try {
          closeSync(fd);
        } catch {
          // ignore
        }
        try {
          if (existsSync(lockPath)) unlinkSync(lockPath);
        } catch {
          // ignore
        }
      }
    },
  };

  return { acquired: true, lock };
}

/**
 * 顺手清扫 locksDir 中其他已死头提交的孤儿账本与 worktree。
 * @param {{ locksDir: string, repoRoot: string, exceptSha: string, pidAliveFn?: (pid: number) => boolean }} opts
 */
export function reapDeadGateRuns({ locksDir, repoRoot, exceptSha, pidAliveFn = isPidAlive }) {
  if (!existsSync(locksDir)) return [];
  const reaped = [];
  for (const name of readdirSync(locksDir)) {
    if (!name.endsWith('.json')) continue;
    const sha = name.slice(0, -'.json'.length);
    if (!isValidSha(sha) || sha === exceptSha) continue;
    const attempt = acquireGateRunLock({ locksDir, sha, pidAliveFn });
    if (!attempt.acquired) continue;
    try {
      if (attempt.lock.died) {
        attempt.lock.reapDied(repoRoot);
        reaped.push({ sha, died: attempt.lock.died });
      }
    } finally {
      attempt.lock.release();
    }
  }
  return reaped;
}

/**
 * 计算本机门自身代码的内容哈希（递归覆盖所有相对 `.mjs` 导入）。
 * 门逻辑变化后，旧记录自动不作数。
 * @param {string} [entryPath]
 * @returns {string}
 */
export function gateCodeHash(entryPath = resolve(dirname(fileURLToPath(import.meta.url)), 'local_gate.mjs')) {
  const seen = new Set();
  const digests = [];
  const queue = [resolve(entryPath)];
  const relImportRe = /(?:from|import)\s+['"](\.\.?\/[^'"]+\.mjs)['"]/g;
  while (queue.length > 0) {
    const filePath = queue.pop();
    if (!filePath || seen.has(filePath)) continue;
    seen.add(filePath);
    if (!existsSync(filePath)) throw new Error(`gateCodeHash 找不到被导入文件：${filePath}`);
    const text = readFileSync(filePath, 'utf8');
    const hash = createHash('sha256').update(text, 'utf8').digest('hex');
    digests.push(`${hash}:${filePath.replace(/\\/g, '/').split('/').slice(-2).join('/')}`);
    for (const m of text.matchAll(relImportRe)) {
      queue.push(resolve(dirname(filePath), m[1]));
    }
  }
  digests.sort();
  return createHash('sha256').update(digests.join('\n'), 'utf8').digest('hex').slice(0, 24);
}

/**
 * 判断一组结果项是否覆盖全部 PR_UNITS（全量运行，而非 `--only` 局部运行）。
 * @param {Iterable<string>} itemNames
 * @returns {boolean}
 */
export function isWholeGateRun(itemNames) {
  const set = new Set(itemNames);
  return PR_UNITS.every((u) => set.has(u));
}

/**
 * 写入某提交的本机门运行记录（合并已有同版本同 gateCode 的单次项，全量有结论时写入 conclusion）。
 * state 为 'skipped' 的项不视为已出结论，不会把不完整运行误判成 red。
 * @param {string} recordsDir
 * @param {{ sha: string, treeSha: string, gateCode: string, items: Record<string, { state: 'green'|'red'|'skipped', source: string, seconds: number, note?: string }> }} rec
 */
export function writeGateRecord(recordsDir, rec) {
  if (!isValidSha(rec.sha)) throw new Error(`sha 非法：${rec.sha}`);
  const filePath = join(recordsDir, `${rec.sha}.json`);
  let mergedItems = { ...rec.items };
  if (existsSync(filePath)) {
    try {
      const prev = JSON.parse(readFileSync(filePath, 'utf8'));
      if (prev?.v === RECORD_VERSION && prev?.gateCode === rec.gateCode && prev?.sha === rec.sha && prev?.items) {
        mergedItems = { ...prev.items, ...rec.items };
      }
    } catch {
      // 覆盖损坏的旧记录
    }
  }
  const concludedUnits = Object.entries(mergedItems)
    .filter(([, v]) => v?.state === 'green' || v?.state === 'red')
    .map(([k]) => k);
  const whole = isWholeGateRun(concludedUnits);
  const allGreen = whole && PR_UNITS.every((u) => mergedItems[u]?.state === 'green');
  const payload = {
    v: RECORD_VERSION,
    gateCode: rec.gateCode,
    sha: rec.sha,
    treeSha: rec.treeSha,
    whole,
    conclusion: whole ? (allGreen ? 'green' : 'red') : null,
    items: mergedItems,
    updatedAt: new Date().toISOString(),
  };
  writeJsonAtomic(filePath, payload);
  return payload;
}

/**
 * 读取 `<sha>.json` 是否已有当前 gateCode 的全量结论（'green' | 'red' | null）。
 * 非全量（`--only` 或含 skipped 项）、不同版本或不同 gateCode 均返回 null。
 * @param {string} recordsDir
 * @param {string} sha
 * @param {{ gateCode: string }} opts
 * @returns {'green' | 'red' | null}
 */
export function readGateConclusion(recordsDir, sha, { gateCode }) {
  if (!isValidSha(sha)) return null;
  const filePath = join(recordsDir, `${sha}.json`);
  try {
    if (!existsSync(filePath)) return null;
    const j = JSON.parse(readFileSync(filePath, 'utf8'));
    if (
      !j ||
      typeof j !== 'object' ||
      j.v !== RECORD_VERSION ||
      j.gateCode !== gateCode ||
      j.sha !== sha ||
      !j.items ||
      typeof j.items !== 'object'
    ) {
      return null;
    }
    const concludedUnits = Object.entries(j.items)
      .filter(([, v]) => v && typeof v === 'object' && (v.state === 'green' || v.state === 'red'))
      .map(([k]) => k);
    if (!isWholeGateRun(concludedUnits)) return null;
    const allGreen = PR_UNITS.every((u) => j.items[u]?.state === 'green');
    return allGreen ? 'green' : 'red';
  } catch {
    return null;
  }
}
