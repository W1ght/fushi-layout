// extract.mjs 中不依赖 Chromium 的确定性保护逻辑的单测（node --test，只用内置模块）。
// 用法：node --test conformance/reference/
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import {
  assertNoBlockedRequests,
  caseIdFor,
  navigateAndWaitLoad,
  resolveCaseId,
  unlockedFonts,
} from './extract.mjs';

/** 只含一个元素节点的 DOM.getDocument 结果。 */
const DOC = {
  root: {
    nodeType: 9,
    nodeId: 1,
    children: [{ nodeType: 1, nodeId: 2, localName: 'html', children: [] }],
  },
};

/** @param {number} ms @returns {Promise<void>} */
const sleep = (ms) => new Promise((ok) => setTimeout(ok, ms));

/** @param {number} ms @returns {Promise<never>} 模拟 load 事件迟迟不来、按超时 reject。 */
const loadTimeout = (ms) => new Promise((_, fail) => setTimeout(() => fail(new Error('load 超时')), ms));

test('unlockedFonts：字体查询出错判失败而不是当作无字体', async () => {
  const cdp = {
    send: async (method) => {
      if (method === 'DOM.getDocument') return DOC;
      throw new Error('No node with given id found');
    },
  };
  await assert.rejects(unlockedFonts(cdp, 's'), /字体检查失败：节点 2/);
});

test('unlockedFonts：报告非锁定字体', async () => {
  const cdp = {
    send: async (method) => {
      if (method === 'DOM.getDocument') return DOC;
      return { fonts: [{ familyName: 'Arial', isCustomFont: false, glyphCount: 3 }] };
    },
  };
  assert.deepEqual(await unlockedFonts(cdp, 's'), ['Arial']);
});

test('assertNoBlockedRequests：有拦截记录即抛错并去重', () => {
  assert.doesNotThrow(() => assertNoBlockedRequests([], 'load 后'));
  assert.throws(
    () => assertNoBlockedRequests(['https://a/x', 'https://a/x'], 'load 后'),
    /禁止外网请求（load 后）：\[https:\/\/a\/x\]$/,
  );
});

test('navigateAndWaitLoad：导航失败时 load 等待的超时 reject 不会成为未处理 rejection', async () => {
  /** @type {unknown[]} */
  const unhandled = [];
  const onUnhandled = (e) => unhandled.push(e);
  process.on('unhandledRejection', onUnhandled);
  try {
    const cdp = {
      send: async () => {
        throw new Error('navigate boom');
      },
      once: () => loadTimeout(20),
    };
    await assert.rejects(navigateAndWaitLoad(cdp, 's', 'file:///x.html'), /navigate boom/);
    // 等 load 等待超时 reject 之后再检查。
    await sleep(60);
    assert.deepEqual(unhandled, []);
  } finally {
    process.off('unhandledRejection', onUnhandled);
  }
});

test('navigateAndWaitLoad：Page.navigate 返回 errorText 判失败', async () => {
  const cdp = {
    send: async () => ({ errorText: 'net::ERR_FILE_NOT_FOUND' }),
    once: () => loadTimeout(20),
  };
  await assert.rejects(navigateAndWaitLoad(cdp, 's', 'file:///x.html'), /ERR_FILE_NOT_FOUND/);
  await sleep(40);
});

test('resolveCaseId：语料内用相对路径，外部用例只依赖文件内容', () => {
  const a = mkdtempSync(join(tmpdir(), 'fl-case-a-'));
  const b = mkdtempSync(join(tmpdir(), 'fl-case-b-'));
  try {
    const root = join(a, 'corpus');
    assert.equal(resolveCaseId(join(root, 'smoke', 'latin', 'basic.html'), root), 'smoke/latin/basic.html');

    // 同名同内容、不同绝对路径 → 同一个 case_id；内容变了 → case_id 变。
    writeFileSync(join(a, 'x.html'), '<p>same</p>');
    writeFileSync(join(b, 'x.html'), '<p>same</p>');
    const idA = resolveCaseId(join(a, 'x.html'), root);
    assert.match(idA, /^external\/x-[0-9a-f]{8}\.html$/);
    assert.equal(resolveCaseId(join(b, 'x.html'), root), idA);
    writeFileSync(join(b, 'x.html'), '<p>other</p>');
    assert.notEqual(resolveCaseId(join(b, 'x.html'), root), idA);
  } finally {
    rmSync(a, { recursive: true, force: true });
    rmSync(b, { recursive: true, force: true });
  }
});

test('caseIdFor：显式 --case-root 时取相对路径，根外用例判失败；未显式给时沿用默认规则', () => {
  const a = mkdtempSync(join(tmpdir(), 'fl-case-root-'));
  try {
    const root = join(a, 'work');
    const explicit = { caseRoot: root, caseRootExplicit: true };
    assert.equal(caseIdFor(join(root, 'latin', 'fuzz-1.html'), explicit), 'latin/fuzz-1.html');
    assert.throws(() => caseIdFor(join(a, 'x.html'), explicit), /不在 --case-root 之下/);
    assert.throws(() => caseIdFor(root, explicit), /不在 --case-root 之下/);

    writeFileSync(join(a, 'x.html'), '<p>same</p>');
    const implicit = { caseRoot: root, caseRootExplicit: false };
    assert.match(caseIdFor(join(a, 'x.html'), implicit), /^external\/x-[0-9a-f]{8}\.html$/);
    assert.equal(caseIdFor(join(root, 'smoke', 'a.html'), implicit), 'smoke/a.html');
  } finally {
    rmSync(a, { recursive: true, force: true });
  }
});
