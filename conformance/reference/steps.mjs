// 脚本用例交互步骤（<script type="application/fl-steps">）的读取、校验、执行与变体命名（Issue #19）。
// 格式见 docs/interaction-steps.md；extract.mjs 逐步执行并在每步后导出一次 L1 / L2。

const SUPPORTED_KEYS = new Set(['click', 'focus', 'toggle_details', 'set_value']);

/** @typedef {{ action: 'click' | 'focus' | 'toggle_details' | 'set_value', selector: string, value?: string }} Step */

/**
 * 校验并标准化交互步骤数组。
 * @param {unknown} raw
 * @returns {Step[]}
 */
export function validateSteps(raw) {
  if (!Array.isArray(raw)) {
    throw new Error('application/fl-steps 内容必须是 JSON 数组');
  }
  return raw.map((item, idx) => validateSingleStep(item, idx));
}

/**
 * @param {unknown} item
 * @param {number} idx
 * @returns {Step}
 */
function validateSingleStep(item, idx) {
  if (!item || typeof item !== 'object' || Array.isArray(item)) {
    throw new Error(`第 ${idx + 1} 步必须是 JSON 对象`);
  }
  const obj = /** @type {Record<string, unknown>} */ (item);
  const actionKeys = Object.keys(obj).filter((k) => SUPPORTED_KEYS.has(k));
  if (actionKeys.length !== 1) {
    throw new Error(`第 ${idx + 1} 步必须包含且仅包含一个动作键（${[...SUPPORTED_KEYS].join(' / ')}）`);
  }
  const action = /** @type {Step['action']} */ (actionKeys[0]);
  const selector = obj[action];
  if (typeof selector !== 'string' || selector.trim() === '') {
    throw new Error(`第 ${idx + 1} 步的 ${action} 选择器必须是非空字符串`);
  }
  const extraKeys = Object.keys(obj).filter((k) => k !== action && !(action === 'set_value' && k === 'value'));
  if (extraKeys.length > 0) {
    throw new Error(`第 ${idx + 1} 步包含未定义字段：${extraKeys.join(', ')}`);
  }
  if (action === 'set_value') {
    if (typeof obj.value !== 'string') {
      throw new Error(`第 ${idx + 1} 步的 set_value 缺少字符串类型的 value 字段`);
    }
    return { action, selector: selector.trim(), value: obj.value };
  }
  return { action, selector: selector.trim() };
}

/**
 * 在页面里执行：按文档顺序返回所有 `<script type="application/fl-steps">` 的文本。
 * 由浏览器解析 HTML（与引擎侧一样从 DOM 读），不在 Node 侧用正则扫源码。
 */
export const STEPS_SOURCE_JS = `[...document.querySelectorAll('script')].filter((s) => s.type.trim().toLowerCase() === 'application/fl-steps').map((s) => s.textContent)`;

/**
 * 把各个 fl-steps 块（按文档顺序）解析成一个步骤序列。空块忽略。
 * @param {readonly string[]} blocks
 * @returns {Step[]}
 */
export function parseStepBlocks(blocks) {
  /** @type {Step[]} */
  const all = [];
  for (const block of blocks) {
    const body = block.trim();
    if (!body) continue;
    let parsed;
    try {
      parsed = JSON.parse(body);
    } catch (e) {
      const msg = e instanceof Error ? e.message : 'JSON 语法错误';
      throw new Error(`application/fl-steps JSON 无法解析：${msg}`);
    }
    all.push(...validateSteps(parsed));
  }
  return all;
}

/**
 * 第 stepIndex 步（0 = load 后初始态，k ≥ 1 = 执行第 k 步后）对应的 variant id。
 * 初始态与无步骤用例同名，不加后缀。
 * @param {string} baseVariant
 * @param {number} stepIndex
 * @returns {string}
 */
export function stepVariantId(baseVariant, stepIndex) {
  if (!Number.isInteger(stepIndex) || stepIndex < 0) throw new Error(`步号必须是非负整数：${stepIndex}`);
  return stepIndex === 0 ? baseVariant : `${baseVariant}-step${stepIndex}`;
}

/**
 * 在页面里执行：等字体就绪后再等两帧，让布局稳定。初始态与每一步之后的快照前都调用。
 */
export const SETTLE_JS = `document.fonts.ready.then(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => r(true)))))`;

/**
 * 构造在页面内执行单步交互的 JS 表达式（返回 Promise；元素不存在或类型不符即抛错）。
 * 执行后的稳定等待由调用方用 SETTLE_JS 统一处理。
 * @param {Step} step
 * @returns {string}
 */
export function buildStepExecJs(step) {
  const sel = JSON.stringify(step.selector);
  const fail = (what) => `throw new Error(${JSON.stringify(`${step.action} `)} + ${sel} + ${JSON.stringify(what)} + ' <' + el.tagName.toLowerCase() + '>')`;
  /** @type {Record<Step['action'], string>} */
  const bodies = {
    click: `el.click();`,
    focus: `el.focus();`,
    // 只改 open，由浏览器自己异步派发一次原生 toggle 事件；等到它再继续，不手动派发。
    toggle_details: `if (!(el instanceof HTMLDetailsElement)) ${fail(' 不是 <details>，而是')};
      await new Promise((resolve) => {
        el.addEventListener('toggle', () => resolve(undefined), { once: true });
        el.open = !el.open;
      });`,
    set_value: `if (!(el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement || el instanceof HTMLSelectElement)) ${fail(' 不是表单控件，而是')};
      el.value = ${JSON.stringify(step.value ?? '')};
      el.dispatchEvent(new Event('input', { bubbles: true }));
      el.dispatchEvent(new Event('change', { bubbles: true }));`,
  };
  return `(async () => {
    const el = document.querySelector(${sel});
    if (!el) throw new Error('交互步骤找不到匹配元素：' + ${sel});
    ${bodies[step.action]}
    return true;
  })()`;
}

/**
 * 从第 k 步起按顺序执行剩余步骤（每步依赖上一步的页面状态，不能并发），导出结果追加到 shots。
 * @template T
 * @param {number} k
 * @param {Step[]} steps
 * @param {T[]} shots
 * @param {(step: Step, k: number) => Promise<T>} run
 * @returns {Promise<void>}
 */
export async function runStepsFrom(k, steps, shots, run) {
  if (k > steps.length) return;
  shots.push(await run(steps[k - 1], k));
  return runStepsFrom(k + 1, steps, shots, run);
}
