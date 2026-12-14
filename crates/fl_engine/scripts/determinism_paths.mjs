#!/usr/bin/env node
// CI 的 `changes` job：判断这次改动是否需要跑跨平台确定性矩阵（determinism / determinism-android）。
// 只有可能改变引擎输出或其构建的路径才跑；纯文档、README、conformance/hosts 或其他 CI 辅助脚本跳过。
// main 上的 push（以及任何非 pull_request 事件）始终跑全矩阵；拿不到差异时也按「要跑」处理。
//
//   node crates/fl_engine/scripts/determinism_paths.mjs [<变更文件列表>]
//   列表是 `git diff --name-only -z base...head` 的输出（NUL 分隔），由 workflow 生成；
//   不给参数（非 pull_request 事件）或文件读不出来时跑全矩阵。脚本本身不调用外部命令。
//   输出：把 `engine=true|false` 追加到 $GITHUB_OUTPUT（未设置时打印到标准输出）。
import { appendFileSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';

/** 触发全矩阵的路径（POSIX 相对路径的正则）。 */
export const ENGINE_PATHS = Object.freeze([
  /^crates\//, // 引擎、脚本运行时、对照工具，含 crates/fl_engine/tests/corpus 与 determinism 脚本
  /^third_party\//, // 内置 crate 与补丁
  /^Cargo\.(toml|lock)$/,
  /^clippy\.toml$/,
  /^rust-toolchain(\.toml)?$/,
  /^\.cargo\//,
  /^\.gitattributes$/, // 输入换行
  /^conformance\/corpus\//,
  /^conformance\/fonts\//,
  /^conformance\/matrix\.toml$/, // 确定性转储用核心矩阵
  /^\.github\/workflows\/ci\.yml$/,
]);

/**
 * @param {string[]} files 变更文件（相对仓库根，`/` 分隔）
 * @returns {boolean}
 */
export function needsDeterminism(files) {
  return files.some((f) => ENGINE_PATHS.some((re) => re.test(f)));
}

/**
 * @param {string} list 变更文件列表的路径（NUL 分隔）；空串表示没有
 * @returns {string[] | null} 拿不到列表时为 null
 */
function changedFiles(list) {
  if (!list) return null;
  try {
    return readFileSync(list, 'utf8').split('\0').filter(Boolean);
  } catch (e) {
    console.error(`读不出变更文件列表 ${list}：${e.message}`);
    return null;
  }
}

function main() {
  const files = changedFiles(process.argv[2] ?? '');
  let engine;
  if (files === null) {
    engine = true;
    console.log('拿不到本次改动的文件列表（非 pull_request 事件或 git diff 失败），跑全矩阵');
  } else {
    engine = needsDeterminism(files);
    const hit = files.filter((f) => ENGINE_PATHS.some((re) => re.test(f)));
    console.log(`改动 ${files.length} 个文件，其中 ${hit.length} 个落在引擎相关路径：${engine ? '跑' : '跳过'}跨平台确定性矩阵`);
    for (const f of hit.slice(0, 50)) console.log(`  ${f}`);
  }
  const line = `engine=${engine}\n`;
  if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, line);
  else process.stdout.write(line);
}

if (resolve(process.argv[1] ?? '') === fileURLToPath(import.meta.url)) main();
