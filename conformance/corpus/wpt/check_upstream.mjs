#!/usr/bin/env node
// 手动在线校验：按 wpt.toml 的 [upstream].commit 从 raw.githubusercontent.com 拉取每个上游原始文件，
// 比对 upstream_test_sha256 / upstream_reference_sha256。需要联网，不进 CI；
// 离线部分（哈希格式、同一上游文件哈希一致）由 cargo test 的 wpt_tests 守卫负责。
// 用法：node conformance/corpus/wpt/check_upstream.mjs [--manifest conformance/corpus/wpt/wpt.toml]
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { defaultManifest, parseCases, parseUpstreamCommit } from './wpt_manifest.mjs';

const args = process.argv.slice(2);
const manifestPath = args[0] === '--manifest' && args[1] ? resolve(args[1]) : defaultManifest;
const text = readFileSync(manifestPath, 'utf8');
const commit = parseUpstreamCommit(text);
if (!commit || !/^[0-9a-f]{40}$/.test(commit)) {
  console.error(`${manifestPath} 的 [upstream].commit 无效：${commit}`);
  process.exit(2);
}
const base = `https://raw.githubusercontent.com/web-platform-tests/wpt/${commit}/`;

/** @type {Map<string, string>} 上游路径 → 登记的 sha256 */
const expected = new Map();
for (const c of parseCases(text)) {
  expected.set(c.upstream_test, c.upstream_test_sha256);
  expected.set(c.upstream_reference, c.upstream_reference_sha256);
}

/** @param {string} path @returns {Promise<string>} */
async function fetchSha256(path) {
  const res = await fetch(base + path);
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return createHash('sha256').update(Buffer.from(await res.arrayBuffer())).digest('hex');
}

let failed = 0;
for (const [path, want] of expected) {
  try {
    const got = await fetchSha256(path);
    if (got === want) console.log(`✓ ${path}`);
    else {
      failed++;
      console.error(`✗ ${path}：上游 ${got}，清单 ${want}`);
    }
  } catch (e) {
    failed++;
    console.error(`✗ ${path}：${e instanceof Error ? e.message : e}`);
  }
}
console.log(`${expected.size - failed}/${expected.size} 个上游文件与清单 sha256 一致（WPT ${commit}）`);
process.exitCode = failed === 0 ? 0 : 1;
