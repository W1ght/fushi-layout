#!/usr/bin/env node
// 把 fl-engine 的 `--batch-jsonl` 调用经 adb 转发到 Android 设备（真机或模拟器）上运行。
// 作为 determinism_dump.mjs 的 `--engine` 使用（docs/conformance.md「跨平台确定性」）：
//
//   FL_ANDROID_DIR=/data/local/tmp/fl node crates/fl_engine/scripts/determinism_dump.mjs dump \
//     --engine crates/fl_engine/scripts/android_engine.mjs --differ <主机上的 fl-conformance> --out determinism-out
//
// 前提：设备上的 $FL_ANDROID_DIR 是仓库根的镜像（fl-engine 可执行文件、conformance/、crates/fl_engine/tests/corpus），
// 请求里的路径都相对仓库根（determinism_dump.mjs 生成）。本程序在设备上建好产物目录、推送请求、运行引擎，
// 引擎的 stdout / stderr / 退出码原样转交；产物留在设备上，由调用方事后 `adb pull`。
// 退出码：引擎的退出码；adb 或用法错误为 2。
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, posix, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { OUTPUT_FLAGS } from './determinism.mjs';

const device = process.env.FL_ANDROID_DIR || '/data/local/tmp/fl';
const adb = process.env.ADB || 'adb';

/** @param {string} msg @returns {never} */
function fail(msg) {
  throw new Error(msg);
}

/**
 * 设备 shell 的单引号转义。
 * @param {string} s
 */
export function shQuote(s) {
  return `'${s.replaceAll("'", `'\\''`)}'`;
}

/**
 * 请求里全部产物路径所在的目录（相对仓库根），按码元排序去重。
 * @param {string[][]} requests
 * @returns {string[]}
 */
export function outputDirs(requests) {
  const dirs = new Set();
  for (const argv of requests) {
    for (let i = 0; i < argv.length - 1; i++) {
      if (!OUTPUT_FLAGS.includes(argv[i])) continue;
      const p = argv[i + 1];
      if (posix.isAbsolute(p) || p.includes('\\')) fail(`产物路径必须相对仓库根且用 / 分隔：${p}`);
      dirs.add(posix.dirname(p));
    }
  }
  return [...dirs].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
}

/**
 * @param {string[]} args
 * @param {{ input?: string }} [opt]
 */
function runAdb(args, opt = {}) {
  const r = spawnSync(adb, args, { input: opt.input, encoding: 'utf8', maxBuffer: 1 << 30 });
  if (r.error) fail(`adb 无法运行：${r.error.message}`);
  return r;
}

function main() {
  const argv = process.argv.slice(2);
  if (argv.join(' ') !== '--batch-jsonl') fail('只支持 --batch-jsonl（请求从 stdin 读入）');
  const input = readFileSync(0, 'utf8');
  const requests = input.split('\n').filter((l) => l.trim()).map((l) => JSON.parse(l));
  const dirs = outputDirs(requests);
  // 分批建目录，避免单条 shell 命令过长。
  for (let i = 0; i < dirs.length; i += 200) {
    const cmd = `cd ${shQuote(device)} && mkdir -p ${dirs.slice(i, i + 200).map(shQuote).join(' ')}`;
    const r = runAdb(['shell', cmd]);
    if (r.status !== 0) fail(`设备上建目录失败：${r.stderr || r.stdout}`);
  }
  const local = mkdtempSync(join(tmpdir(), 'fl-android-'));
  const name = `requests-${process.pid}-${Date.now()}.jsonl`;
  try {
    writeFileSync(join(local, name), input);
    const push = runAdb(['push', join(local, name), `${device}/${name}`]);
    if (push.status !== 0) fail(`推送请求失败：${push.stderr || push.stdout}`);
  } finally {
    rmSync(local, { recursive: true, force: true });
  }
  // adb 的 shell 协议 v2 透传远端退出码（Android 7.0 起）。
  const run = runAdb(['shell', `cd ${shQuote(device)} && ./fl-engine --batch-jsonl < ${shQuote(name)}; s=$?; rm -f ${shQuote(name)}; exit $s`]);
  process.stdout.write(run.stdout);
  process.stderr.write(run.stderr);
  return run.status ?? 2;
}

if (resolve(process.argv[1] ?? '') === fileURLToPath(import.meta.url)) {
  try {
    process.exitCode = main();
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 2;
  }
}
