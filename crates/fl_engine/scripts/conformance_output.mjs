// 对照产物按运行目录隔离，允许同一引擎依次对照多套平台参考。
import { existsSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

/**
 * @param {string} defaultDir
 * @param {{outputDir?: string|null, reference?: string|null, results?: string|null}} options
 */
export function outputPaths(defaultDir, { outputDir, reference, results }) {
  const root = outputDir ?? defaultDir;
  const ratchet = results ?? join(root, 'engine-results.json');
  return {
    reference: reference ?? join(root, 'reference'),
    engineDir: join(root, 'engine'),
    regressionDir: join(root, 'engine-regression'),
    results: ratchet,
    // 仅指定 --results 时仍按旧约定把批量报告放在其旁边。
    report: join(outputDir ?? dirname(ratchet), 'engine-batch-report.json'),
  };
}

/**
 * batch 按路径重读实际转储，不读取逐项退出码。旧文件和失败时留下的部分
 * 输出都不能送去汇总。只处理当前变体这两个产物，保留其他用例与参考答案。
 * @param {string} ref
 * @param {string} act
 * @param {() => {status: number|null, stderr: string}} render
 * @param {() => {status: number|null, stdout: string, stderr: string}} diff
 * @returns {boolean}
 */
export function compareCase(ref, act, render, diff) {
  if (existsSync(act) && realpathSync(act) === realpathSync(ref)) {
    throw new Error(`被测输出与参考答案指向同一个文件：${ref}`);
  }
  const detail = act.replace(/\.json$/, '.diff');
  rmSync(act, { force: true });
  rmSync(detail, { force: true });
  const rendered = render();
  if (rendered.status !== 0 || !existsSync(act)) {
    rmSync(act, { force: true });
    writeFileSync(detail, `引擎未产出有效转储（退出码 ${rendered.status}）：\n${rendered.stderr}`);
    return false;
  }
  const compared = diff();
  if (compared.status !== 0) writeFileSync(detail, compared.stdout + compared.stderr);
  return compared.status === 0;
}
