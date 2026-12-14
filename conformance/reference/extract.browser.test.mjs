// 提取器并发页面的真浏览器测试：多个用例页面同时存在时每个都必须可见、能出帧。
// 需要无头 Chromium：CHROME=<可执行文件> node --test conformance/reference/extract.browser.test.mjs
// 未设置 CHROME 时跳过（纯函数部分见 extract.test.mjs）。
import assert from 'node:assert/strict';
import { existsSync, rmSync } from 'node:fs';
import { after, before, test } from 'node:test';

import { Cdp, EXTRACT_JS, createPageTarget, evaluateString, launch, navigateAndWaitLoad } from './extract.mjs';
import { SETTLE_JS } from './steps.mjs';

const chrome = process.env.CHROME ?? '';
const skip = chrome === '' || !existsSync(chrome) ? '未设置 CHROME（无头 Chromium 可执行文件）' : false;

/** 与 extract.mjs 默认 --concurrency 上限一致。 */
const PAGES = 4;
/** 两帧在可见页面里是毫秒级；给足余量，但远小于提取器的 30 秒 CDP 超时。 */
const SETTLE_TIMEOUT_MS = 10000;

/** @type {{ proc: import('node:child_process').ChildProcess, profile: string } | undefined} */
let browser;
/** @type {Cdp | undefined} */
let cdp;

before(async () => {
  if (skip) return;
  const launched = await launch(chrome, 30000);
  browser = launched;
  cdp = await Cdp.connect(launched.transport, 30000);
});

after(async () => {
  cdp?.ws.close();
  if (browser) {
    browser.proc.kill();
    await new Promise((ok) => (browser?.proc.exitCode !== null ? ok(undefined) : browser.proc.once('exit', ok)));
    try {
      rmSync(browser.profile, { recursive: true, force: true });
    } catch {
      // Windows 上 Chromium 子进程偶尔晚一点释放文件锁；临时目录留给系统清理，不影响结果。
    }
  }
});

test('并发创建的用例页面都可见，SETTLE_JS（等两帧）都能完成', { skip }, async () => {
  const c = /** @type {Cdp} */ (cdp);
  // 与提取器的 worker 池一样，同时创建多个页面并全部保持打开。
  const targetIds = await Promise.all(Array.from({ length: PAGES }, () => createPageTarget(c)));
  try {
    const sids = await Promise.all(
      targetIds.map(async (targetId) => {
        const { sessionId } = await c.send('Target.attachToTarget', { targetId, flatten: true });
        return /** @type {string} */ (sessionId);
      }),
    );
    const states = await Promise.all(
      sids.map(async (sid) => {
        const r = await c.send(
          'Runtime.evaluate',
          { expression: 'document.visibilityState', returnByValue: true },
          sid,
        );
        return r.result?.value;
      }),
    );
    assert.deepEqual(states, Array(PAGES).fill('visible'));
    const settled = await Promise.all(
      sids.map(async (sid) => {
        const r = await c.send(
          'Runtime.evaluate',
          { expression: SETTLE_JS, awaitPromise: true, returnByValue: true },
          sid,
          SETTLE_TIMEOUT_MS,
        );
        return r.result?.value;
      }),
    );
    assert.deepEqual(settled, Array(PAGES).fill(true));
  } finally {
    await Promise.all(targetIds.map((targetId) => c.send('Target.closeTarget', { targetId }).catch(() => {})));
  }
});

test('EXTRACT_JS 输出 fl-tree/2 逐段矩形：跨栏的块与跨行的行内盒有 fragments，未分段的省略', { skip }, async () => {
  const c = /** @type {Cdp} */ (cdp);
  const html =
    '<body style="margin:0">' +
    '<div style="columns:2;column-gap:0;column-fill:auto;width:200px;height:40px"><p style="margin:0;height:80px"></p></div>' +
    '<div style="width:60px;font:20px monospace"><span>aaa bbb ccc</span></div>' +
    '</body>';
  const targetId = await createPageTarget(c);
  try {
    const { sessionId } = await c.send('Target.attachToTarget', { targetId, flatten: true });
    const sid = /** @type {string} */ (sessionId);
    await c.send('Page.enable', {}, sid);
    await navigateAndWaitLoad(c, sid, `data:text/html;charset=utf-8,${encodeURIComponent(html)}`);
    const root = JSON.parse(await evaluateString(c, sid, EXTRACT_JS));
    const body = root.children[1];
    const [cols, wrap] = body.children;
    // 跨两栏的块：两段等高，第二段在第二栏。
    const p = cols.children[0];
    assert.equal(p.fragments.length, 2);
    assert.equal(p.fragments[0].height, 40);
    assert.equal(p.fragments[1].x - p.fragments[0].x, 100);
    // 多栏容器本身与普通块不分段，fragments 省略。
    assert.equal(cols.fragments, undefined);
    assert.equal(wrap.fragments, undefined);
    // 跨三行的行内盒：按行序逐段，并集即 rect。
    const span = wrap.children[0];
    assert.equal(span.fragments.length, 3);
    assert.ok(span.fragments[0].y < span.fragments[1].y && span.fragments[1].y < span.fragments[2].y);
    assert.deepEqual(Object.keys(span), ['path', 'tag', 'rect', 'fragments', 'texts']);
  } finally {
    await c.send('Target.closeTarget', { targetId }).catch(() => {});
  }
});
