// script_clock.mjs 的纯函数单测（node --test，不需要浏览器）：配置常量与引擎侧默认值一致、结算驱动的循环与报错。
// 行为（定时器顺序、时间模型、上限、外链脚本时机）是否与引擎一致不在这里比源码，而由语料
// conformance/corpus/dict/mdx/script-clock-*.html 经「引擎对参考端」对照守住。
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import {
  MAX_TIMERS,
  RANDOM_SEED,
  REST_MAX_ROUNDS,
  SETTLE_MAX_MS,
  SETTLE_MAX_SCRIPTS,
  SETTLE_MAX_STEPS,
  VIRTUAL_EPOCH_MS,
  buildScriptClockInjectScript,
  settleScriptClock,
} from './script_clock.mjs';

const runtimeRs = readFileSync(new URL('../../crates/fl_script/src/runtime.rs', import.meta.url), 'utf8');

/** Rust 数字字面量（允许下划线分隔、十六进制）转成数。 */
const rustNumber = (/** @type {string} */ s) => Number(s.replaceAll('_', ''));

test('虚拟时钟配置常量与 ScriptConfig 默认值一致', () => {
  const epoch = runtimeRs.match(/const VIRTUAL_EPOCH_MS: u64 = ([\d_]+);/);
  assert.ok(epoch, 'runtime.rs 里找不到 VIRTUAL_EPOCH_MS');
  assert.equal(rustNumber(epoch[1]), VIRTUAL_EPOCH_MS);
  for (const [field, value] of [
    ['settle_max_ms', SETTLE_MAX_MS],
    ['settle_max_steps', SETTLE_MAX_STEPS],
    ['settle_max_scripts', SETTLE_MAX_SCRIPTS],
    ['max_timers', MAX_TIMERS],
    ['random_seed', RANDOM_SEED],
  ]) {
    const m = runtimeRs.match(new RegExp(`\\n\\s+${field}: ((?:0x)?[\\da-f_]+),`));
    assert.ok(m, `runtime.rs 里找不到 ${field} 默认值`);
    assert.equal(rustNumber(m[1]), value, field);
  }
});

test('注入脚本是合法的 JS，带上全部常量，不改写页面样式', () => {
  const js = buildScriptClockInjectScript();
  assert.doesNotThrow(() => new Function(js));
  assert.ok(js.includes(String(VIRTUAL_EPOCH_MS)));
  assert.match(js, /"frameMs":16/);
  assert.match(js, /"maxTimers":10000/);
  assert.doesNotMatch(js, /animation:\s*none|transition:\s*none|adoptedStyleSheets/);
});

/**
 * 假页面：按给定序列回答 next() 与 rest()。
 * @param {unknown} began
 * @param {unknown[]} replies next() 的回答
 * @param {Array<{ bad: string[], changed: boolean }>} [rests] rest() 的回答（缺省为静止）
 */
function fakePage(began, replies, rests = []) {
  /** @type {string[]} */
  const calls = [];
  const evaluate = async (/** @type {string} */ expr) => {
    calls.push(expr);
    if (expr.includes('.begin')) return began;
    if (expr.includes('.rest(')) return rests.shift() ?? { bad: [], changed: false };
    return replies.shift();
  };
  return { calls, evaluate };
}

test('结算驱动：逐个触发直到 idle / cap，每次一个独立求值，再落定一次', async () => {
  const idle = fakePage(0, ['fired', 'fired', 'idle']);
  assert.equal(await settleScriptClock(idle.evaluate), 'idle');
  assert.equal(idle.calls.length, 5);
  assert.match(idle.calls[0], new RegExp(`\\.begin\\?\\.\\(${SETTLE_MAX_MS}\\)`));
  assert.match(idle.calls[1], new RegExp(`\\.next\\(${SETTLE_MAX_STEPS}\\)`));
  assert.match(idle.calls[4], /\.rest\(false\)/);

  const cap = fakePage(0, [...Array(SETTLE_MAX_STEPS).fill('fired'), 'cap']);
  assert.equal(await settleScriptClock(cap.evaluate), 'cap');
  assert.equal(cap.calls.length, SETTLE_MAX_STEPS + 3);
  assert.match(cap.calls.at(-1) ?? '', /\.rest\(true\)/);
});

test('结算驱动：落定期间页面有变化就再结算一轮，直到静止', async () => {
  const page = fakePage(0, ['fired', 'idle', 'fired', 'idle', 'idle'], [
    { bad: [], changed: true },
    { bad: [], changed: true },
    { bad: [], changed: false },
  ]);
  assert.equal(await settleScriptClock(page.evaluate), 'idle');
  assert.equal(page.calls.filter((c) => c.includes('.rest(')).length, 3);
});

test('结算驱动：没有注入句柄、意外返回值、超过次数、外链脚本超限、无限动画、一直不静止都报错', async () => {
  await assert.rejects(settleScriptClock(fakePage(null, []).evaluate), /没有参考端虚拟时钟/);
  await assert.rejects(settleScriptClock(fakePage(0, ['weird']).evaluate), /意外结果/);
  await assert.rejects(
    settleScriptClock(fakePage(0, Array(SETTLE_MAX_STEPS + 1).fill('fired')).evaluate),
    /次数上限内结束/,
  );
  await assert.rejects(settleScriptClock(fakePage(0, ['script-cap']).evaluate), /动态外链脚本超过上限/);
  await assert.rejects(
    settleScriptClock(fakePage(0, ['idle'], [{ bad: ['无限动画 CSSAnimation g'], changed: false }]).evaluate),
    /无限动画 CSSAnimation g/,
  );
  await assert.rejects(
    settleScriptClock(
      fakePage(0, Array(REST_MAX_ROUNDS).fill('idle'), Array(REST_MAX_ROUNDS).fill({ bad: [], changed: true })).evaluate,
    ),
    /仍未静止/,
  );
});
