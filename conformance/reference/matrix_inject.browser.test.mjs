// 矩阵注入的真浏览器测试：层叠优先级（作者未分层 / 分层样式都要高于注入层）与 fl-tree 路径不受标记节点影响。
// 需要无头 Chromium：CHROME=<可执行文件> node --test conformance/reference/matrix_inject.browser.test.mjs
// 未设置 CHROME 时跳过（纯函数部分见 matrix_inject.test.mjs）。
import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, test } from 'node:test';
import { pathToFileURL } from 'node:url';

import { Cdp, EXTRACT_JS, launch, navigateAndWaitLoad } from './extract.mjs';
import { LAYER_ORDER_ATTR, MATRIX_DEFAULTS, buildMatrixInjectScript } from './matrix_inject.mjs';

const chrome = process.env.CHROME ?? '';
const skip = chrome === '' || !existsSync(chrome) ? '未设置 CHROME（无头 Chromium 可执行文件）' : false;

/** 矩阵：16px × ui_scale 1.25 = 20px，竖排，sepia。 */
const MATRIX = { ...MATRIX_DEFAULTS, fontSize: 16, uiScale: 1.25, writingMode: 'vertical-rl', theme: 'sepia' };

/** @type {{ proc: import('node:child_process').ChildProcess, profile: string } | undefined} */
let browser;
/** @type {Cdp | undefined} */
let cdp;
/** @type {string} */
let dir = '';

before(async () => {
  if (skip) return;
  dir = mkdtempSync(join(tmpdir(), 'fl-matrix-'));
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
  if (dir) rmSync(dir, { recursive: true, force: true });
});

/**
 * 用矩阵注入打开一段 HTML，求值 expression 并返回结果。
 * @param {string} name
 * @param {string} html
 * @param {string} expression
 * @returns {Promise<unknown>}
 */
async function evalWithMatrix(name, html, expression) {
  if (!cdp) throw new Error('浏览器未启动');
  const file = join(dir, `${name}.html`);
  writeFileSync(file, html);
  const { targetId } = await cdp.send('Target.createTarget', { url: 'about:blank' });
  try {
    const { sessionId: sid } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
    await cdp.send('Page.enable', {}, sid);
    await cdp.send('Page.addScriptToEvaluateOnNewDocument', { source: buildMatrixInjectScript(MATRIX) }, sid);
    await navigateAndWaitLoad(cdp, sid, pathToFileURL(file).href);
    const r = await cdp.send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true }, sid);
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.text);
    return r.result.value;
  } finally {
    await cdp.send('Target.closeTarget', { targetId }).catch(() => {});
  }
}

const ROOT_FS = `getComputedStyle(document.documentElement).fontSize`;
const EARLY = `<script>window.__early = getComputedStyle(document.documentElement).fontSize;</script>`;
const PROBE = `({ late: ${ROOT_FS}, early: window.__early })`;

test('作者没写字号：注入层生效（16px × 1.25）', { skip }, async () => {
  const v = await evalWithMatrix('none', `<!DOCTYPE html><html><head>${EARLY}</head><body>x</body></html>`, PROBE);
  assert.deepEqual(v, { late: '20px', early: '20px' });
});

test('作者未分层样式高于注入层', { skip }, async () => {
  const v = await evalWithMatrix(
    'unlayered',
    `<!DOCTYPE html><html><head><style>html { font-size: 12px; }</style>${EARLY}</head><body>x</body></html>`,
    PROBE,
  );
  assert.deepEqual(v, { late: '12px', early: '12px' });
});

test('作者分层样式（@layer）同样高于注入层，内联脚本读到的也是最终层序', { skip }, async () => {
  const v = await evalWithMatrix(
    'layered',
    `<!DOCTYPE html><html><head><style>@layer base { html { font-size: 12px; } }</style>${EARLY}</head><body>x</body></html>`,
    PROBE,
  );
  assert.deepEqual(v, { late: '12px', early: '12px' });
});

test('作者分层样式写在 <body> 里也高于注入层', { skip }, async () => {
  const v = await evalWithMatrix(
    'layered-body',
    `<!DOCTYPE html><html><head></head><body><style>@layer a, b; @layer b { html { font-size: 13px; } }</style>x</body></html>`,
    ROOT_FS,
  );
  assert.equal(v, '13px');
});

test('横竖排只注入 data-fl-flow="neutral" 的用例，作者显式 writing-mode 优先', { skip }, async () => {
  const wm = `getComputedStyle(document.documentElement).writingMode`;
  assert.equal(
    await evalWithMatrix('neutral', `<!DOCTYPE html><html data-fl-flow="neutral"><body>x</body></html>`, wm),
    'vertical-rl',
  );
  assert.equal(await evalWithMatrix('plain', `<!DOCTYPE html><html><body>x</body></html>`, wm), 'horizontal-tb');
  assert.equal(
    await evalWithMatrix(
      'neutral-author',
      `<!DOCTYPE html><html data-fl-flow="neutral"><head><style>@layer x { html { writing-mode: horizontal-tb; } }</style></head><body>x</body></html>`,
      wm,
    ),
    'horizontal-tb',
  );
});

test('主题默认作用于 body，data-fl-theme="fixed" 时只给变量', { skip }, async () => {
  const bg = `getComputedStyle(document.body).backgroundColor + '|' + getComputedStyle(document.documentElement).getPropertyValue('--fl-bg').trim()`;
  assert.equal(await evalWithMatrix('theme', `<!DOCTYPE html><html><body>x</body></html>`, bg), 'rgb(244, 236, 216)|#f4ecd8');
  assert.equal(
    await evalWithMatrix('theme-fixed', `<!DOCTYPE html><html data-fl-theme="fixed"><body>x</body></html>`, bg),
    'rgba(0, 0, 0, 0)|#f4ecd8',
  );
});

test('层顺序标记是 <head> 第一个子节点，但不进 fl-tree、不偏移路径', { skip }, async () => {
  const html = `<!DOCTYPE html><html><head><meta charset="utf-8"><style>p{}</style></head><body><p>x</p></body></html>`;
  const v = /** @type {{ first: string, tree: string }} */ (
    await evalWithMatrix(
      'paths',
      html,
      `({ first: document.head.firstElementChild.hasAttribute(${JSON.stringify(LAYER_ORDER_ATTR)}) ? 'marker' : 'other', tree: ${EXTRACT_JS} })`,
    )
  );
  assert.equal(v.first, 'marker');
  const tree = JSON.parse(v.tree);
  const head = tree.children[0];
  assert.deepEqual(
    head.children.map((c) => `${c.path}:${c.tag}`),
    ['0/0:meta', '0/1:style'],
  );
  assert.equal(tree.children[1].path, '1');
  assert.equal(tree.children[1].children[0].path, '1/0');
});
