// SPDX 许可表达式的最小解析：支持 AND / OR / WITH 与括号，旧式的 `/` 视同 OR（crates.io 早期写法）。
// 运算优先级按 SPDX 规范：WITH > AND > OR。结果化为析取范式：外层是可选方案（OR），
// 每个方案内的许可证必须同时满足（AND）。

/**
 * @param {string} expr
 * @returns {string[][]} 析取范式：每项是一组须同时遵守的许可证标识（含 `X WITH Y`）
 */
export function spdxAlternatives(expr) {
  const tokens = expr.replaceAll("/", " OR ").match(/\(|\)|[^\s()]+/g) ?? [];
  let i = 0;
  const peek = () => tokens[i];
  const next = () => tokens[i++];
  /** @returns {string[][]} */
  const parseOr = () => {
    let left = parseAnd();
    while (peek() === "OR") {
      next();
      left = [...left, ...parseAnd()];
    }
    return left;
  };
  /** @returns {string[][]} */
  const parseAnd = () => {
    let left = parseAtom();
    while (peek() === "AND") {
      next();
      const right = parseAtom();
      left = left.flatMap((a) => right.map((b) => [...a, ...b]));
    }
    return left;
  };
  /** @returns {string[][]} */
  const parseAtom = () => {
    const t = next();
    if (t === undefined) throw new Error(`SPDX 表达式不完整：${expr}`);
    if (t === "(") {
      const inner = parseOr();
      if (next() !== ")") throw new Error(`SPDX 表达式括号不匹配：${expr}`);
      return inner;
    }
    if (t === ")" || t === "AND" || t === "OR" || t === "WITH") throw new Error(`SPDX 表达式在「${t}」处出错：${expr}`);
    if (peek() === "WITH") {
      next();
      const exc = next();
      if (!exc || /^(AND|OR|WITH|\(|\))$/.test(exc)) throw new Error(`SPDX 表达式的 WITH 后缺少例外：${expr}`);
      return [[`${t} WITH ${exc}`]];
    }
    return [[t]];
  };
  const out = parseOr();
  if (i !== tokens.length) throw new Error(`SPDX 表达式有多余内容：${expr}`);
  return out.map((alt) => [...new Set(alt)]);
}

/**
 * 在可选方案里选一个：方案内每个许可证都要有可用文本；有多个可选时优先含 `prefer` 的方案，其次按书写顺序。
 * @param {string} expr
 * @param {(id: string) => boolean} available
 * @param {string} [prefer]
 * @returns {string[] | null}
 */
export function chooseSpdx(expr, available, prefer = "MIT") {
  const ok = spdxAlternatives(expr).filter((alt) => alt.every(available));
  return ok.find((alt) => alt.includes(prefer)) ?? ok[0] ?? null;
}
