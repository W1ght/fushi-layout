#!/usr/bin/env node
// 下载 fonts.json 里锁定的字体到 files/，逐个校验 sha256；已存在且哈希对的跳过。
// 支持并发下载、超时重试与原子落盘，避免中断留下损坏文件。
// 用法：node conformance/fonts/fetch_fonts.mjs
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const manifest = JSON.parse(readFileSync(join(here, 'fonts.json'), 'utf8'));
const outDir = join(here, 'files');
mkdirSync(outDir, { recursive: true });

const CONCURRENCY = 4;
const MAX_RETRIES = 3;
const TIMEOUT_MS = 60_000;

/** @param {Uint8Array} bytes @returns {string} */
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

/** @param {number} ms @returns {Promise<void>} */
const sleep = (ms) => new Promise((ok) => setTimeout(ok, ms));

/**
 * 带超时与指数退避重试拉取字节流。
 * @param {string} url
 * @returns {Promise<Uint8Array>}
 */
async function fetchWithRetry(url) {
  let lastError = new Error('下载失败');
  for (let attempt = 1; attempt <= MAX_RETRIES; attempt++) {
    try {
      const res = await fetch(url, { signal: AbortSignal.timeout(TIMEOUT_MS) });
      if (res.ok) {
        return new Uint8Array(await res.arrayBuffer());
      }
      const err = new Error(`HTTP ${res.status}`);
      // 4xx（除 429 限流）属于确定性失败，不重试。
      if (res.status >= 400 && res.status < 500 && res.status !== 429) {
        throw err;
      }
      lastError = err;
    } catch (e) {
      const err = e instanceof Error ? e : new Error('网络请求异常');
      lastError = err;
      if (/^HTTP 4\d\d$/.test(err.message) && err.message !== 'HTTP 429') {
        throw err;
      }
    }
    if (attempt < MAX_RETRIES) {
      await sleep(500 * 2 ** (attempt - 1));
    }
  }
  throw lastError;
}

/** @param {{ file: string, path: string, sha256: string, source?: string }} f */
async function ensureFont(f) {
  const dest = join(outDir, f.file);
  if (existsSync(dest) && sha256(readFileSync(dest)) === f.sha256) {
    return { ok: true, message: `✓ ${f.file}（已存在）` };
  }
  const tmp = `${dest}.${process.pid}.tmp`;
  try {
    const bytes = await fetchWithRetry((f.source ?? manifest.source) + f.path);
    const got = sha256(bytes);
    if (got !== f.sha256) {
      return { ok: false, message: `✗ ${f.file}：sha256 ${got} ≠ ${f.sha256}` };
    }
    writeFileSync(tmp, bytes);
    renameSync(tmp, dest);
    return { ok: true, message: `✓ ${f.file}（${bytes.length} 字节）` };
  } catch (e) {
    rmSync(tmp, { force: true });
    return { ok: false, message: `✗ ${f.file}：${e instanceof Error ? e.message : String(e)}` };
  }
}

const files = manifest.files ?? [];
/** @type {Array<{ ok: boolean, message: string }>} */
const results = new Array(files.length);
let nextIndex = 0;

const worker = async () => {
  while (true) {
    const index = nextIndex++;
    if (index >= files.length) return;
    results[index] = await ensureFont(files[index]);
  }
};

await Promise.all(Array.from({ length: Math.min(CONCURRENCY, files.length) }, worker));

let failed = false;
for (const r of results) {
  if (r.ok) console.log(r.message);
  else {
    failed = true;
    console.error(r.message);
  }
}
// 用 exitCode 让事件循环自然结束：Node 24.24.0 在参考端主机（WSL，glibc 2.43）上调用 process.exit()
// 约三分之一概率卡死在退出路径（主线程 futex 等待，无网络连接），CI 步骤因此挂满 job 超时。
process.exitCode = failed ? 1 : 0;
