// 提取器并发页面的真浏览器测试：多个用例页面同时存在时每个都必须可见、能出帧。
// 需要无头 Chromium：CHROME=<可执行文件> node --test conformance/reference/extract.browser.test.mjs
// 未设置 CHROME 时跳过（纯函数部分见 extract.test.mjs）。
import assert from 'node:assert/strict';
import { existsSync, rmSync } from 'node:fs';
import { after, before, test } from 'node:test';

import { Cdp, createPageTarget, launch } from './extract.mjs';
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
