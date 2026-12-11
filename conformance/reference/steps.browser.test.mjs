// 交互步骤的端到端测试：用真浏览器跑 extract.mjs，检查逐步输出、toggle 只触发一次、非 <details> 报错。
// 需要无头 Chromium：CHROME=<可执行文件> node --test conformance/reference/steps.browser.test.mjs
// 用例不含文字（只看元素盒子），不依赖锁定字体文件。
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { resolveCaseId } from './common.mjs';

const chrome = process.env.CHROME ?? '';
const skip = chrome === '' || !existsSync(chrome) ? '未设置 CHROME（无头 Chromium 可执行文件）' : false;
const extract = join(dirname(fileURLToPath(import.meta.url)), 'extract.mjs');
const VARIANT = 'w360-h640-dpr2-f16-lhnormal-hor-light-s1';

const dir = mkdtempSync(join(tmpdir(), 'fl-steps-'));
after(() => rmSync(dir, { recursive: true, force: true }));

/**
 * @param {string} name
 * @param {string} html
 * @returns {{ status: number | null, stderr: string, files: string[], read: (v: string) => any }}
 */
function run(name, html) {
  const file = join(dir, `${name}.html`);
  writeFileSync(file, html);
  const out = join(dir, `out-${name}`);
  const r = spawnSync(process.execPath, [extract, '--chrome', chrome, '--out', out, file], { encoding: 'utf8' });
  const caseDir = join(out, resolveCaseId(file).replace(/\.html$/, ''));
  const files = existsSync(caseDir) ? readdirSync(caseDir).sort() : [];
  return {
    status: r.status,
    stderr: r.stderr,
    files,
    read: (v) => JSON.parse(readFileSync(join(caseDir, `${v}.json`), 'utf8')),
  };
}

/** 按 path 找盒子。 */
function find(node, path) {
  if (node.path === path) return node;
  for (const c of node.children ?? []) {
    const hit = find(c, path);
    if (hit) return hit;
  }
  return undefined;
}

// #bar 的宽度 = toggle 事件次数 × 10px；#d 的高度随展开变化。
const TOGGLE_CASE = `<!DOCTYPE html><html><head>
<style>body{margin:0} #bar{height:4px;width:0;background:#000} #d{display:block} #inner{height:50px} summary{display:block;list-style:none}</style>
<script type="application/fl-steps">[{"toggle_details":"#d"},{"toggle_details":"#d"}]</script>
</head><body><div id="bar"></div><details id="d"><summary style="height:10px"></summary><div id="inner"></div></details>
<script>let n=0;document.getElementById('d').addEventListener('toggle',()=>{n++;document.getElementById('bar').style.width=(n*10)+'px';});</script>
</body></html>`;

test('toggle_details：逐步输出，原生 toggle 每步只触发一次，初始态与无步骤用例同名', { skip }, () => {
  const r = run('toggle', TOGGLE_CASE);
  assert.equal(r.status, 0, r.stderr);
  assert.deepEqual(r.files, [
    `${VARIANT}-step1.json`,
    `${VARIANT}-step1.png`,
    `${VARIANT}-step2.json`,
    `${VARIANT}-step2.png`,
    `${VARIANT}.json`,
    `${VARIANT}.png`,
  ]);
  const s0 = r.read(VARIANT);
  const s1 = r.read(`${VARIANT}-step1`);
  const s2 = r.read(`${VARIANT}-step2`);
  assert.equal(s0.meta.variant, VARIANT);
  assert.equal(s1.meta.variant, `${VARIANT}-step1`);
  // body = 1；#bar = 1/0，#d = 1/1。
  assert.equal(find(s0.root, '1/0').rect.width, 0);
  assert.equal(find(s1.root, '1/0').rect.width, 10);
  assert.equal(find(s2.root, '1/0').rect.width, 20);
  assert.ok(find(s1.root, '1/1').rect.height > find(s0.root, '1/1').rect.height);
  assert.equal(find(s2.root, '1/1').rect.height, find(s0.root, '1/1').rect.height);

  // 去掉步骤声明后的同一页面：body 子树与带步骤用例的初始态一致（head 少了一个 script，不比）。
  const plain = run('plain', TOGGLE_CASE.replace(/<script type="application\/fl-steps">.*?<\/script>/, ''));
  assert.equal(plain.status, 0, plain.stderr);
  assert.deepEqual(plain.files, [`${VARIANT}.json`, `${VARIANT}.png`]);
  assert.deepEqual(find(plain.read(VARIANT).root, '1'), find(s0.root, '1'));
});

test('toggle_details 作用于非 <details> 报错，且不留部分输出', { skip }, () => {
  const r = run(
    'not-details',
    `<!DOCTYPE html><html><head><script type="application/fl-steps">[{"toggle_details":"#x"}]</script></head><body><div id="x"></div></body></html>`,
  );
  assert.equal(r.status, 1);
  assert.match(r.stderr, /不是 <details>/);
  assert.deepEqual(r.files, []);
});

test('找不到目标元素报错', { skip }, () => {
  const r = run(
    'missing',
    `<!DOCTYPE html><html><head><script type="application/fl-steps">[{"click":"#nope"}]</script></head><body></body></html>`,
  );
  assert.equal(r.status, 1);
  assert.match(r.stderr, /找不到匹配元素：#nope/);
});
