// 合并与本机门作者许可策略（单点真源，对应 Fushi 的 test_flow/merge_permission.dart）。
//
// 谁的 PR 可以拿到 `gate` 并在本机运行：
// 1. 作者在 ALLOWED_AUTHORS（仓库 Maintainer 名单，大小写不敏感）里；或
// 2. PR 带有有写权限成员打上的 `merge-approved` 标签。
// 3. dependabot[bot] 永不进入本机门或自动认领。
//
// 安全不变量：本机门与自动认领进程一律从 PR 的 base 分支（origin/main）读取本文件的 ALLOWED_AUTHORS，
// 绝不从 PR 自身 head 读取——否则 PR 可以把自己的作者写进名单。

/** 允许直接跑本机门与获取 gate 的维护者账号列表（须与 GOVERNANCE.md 保持一致）。 */
export const ALLOWED_AUTHORS = Object.freeze(['hajisensai', 'W1ght']);

/** 写权限成员放行外部 PR 时打上的标签。 */
export const MERGE_APPROVAL_LABEL = 'merge-approved';

/** 永不自动进入本机执行的机器人账号（小写）。 */
export const DENIED_AUTOMATION_AUTHORS = Object.freeze(['dependabot[bot]']);

/** 本文件相对仓库根的路径（从 base ref 读取时用）。 */
export const GATE_POLICY_PATH = 'tools/gate_policy.mjs';

/**
 * 从 base ref 的 `tools/gate_policy.mjs` 源码解析 ALLOWED_AUTHORS。
 * 找不到或格式异常返回 null（调用方必须按「无人被允许」失败关闭，不回退到放行）。
 * @param {string} source
 * @returns {string[] | null}
 */
export function parseAllowlistFromSource(source) {
  if (typeof source !== 'string') return null;
  const m = source.match(/export\s+const\s+ALLOWED_AUTHORS\s*=\s*Object\.freeze\(\s*\[([^\]]*)\]\s*\)/);
  if (!m) return null;
  const items = [];
  const itemRe = /'([^']+)'|"([^"]+)"/g;
  for (const match of m[1].matchAll(itemRe)) {
    const login = (match[1] ?? match[2] ?? '').trim();
    if (!login || !/^[A-Za-z0-9-]+(?:\[bot\])?$/.test(login)) return null;
    items.push(login);
  }
  return items.length > 0 ? items : null;
}

/**
 * 判断该作者与标签是否允许跑本机门 / 写入 `gate`。
 * 允许时返回 null，否则返回原因说明。
 * @param {{ author: string, labels: string[], allowlist: readonly string[] | null }} params
 * @returns {string | null}
 */
export function mergeNotPermittedReason({ author, labels, allowlist }) {
  const login = typeof author === 'string' ? author.trim() : '';
  const lower = login.toLowerCase();
  if (!login) return '缺少 PR 作者信息，拒绝执行';
  if (DENIED_AUTOMATION_AUTHORS.includes(lower)) {
    return `自动化账号 '${login}' 不在本机门允许范围内`;
  }
  if (Array.isArray(allowlist) && allowlist.some((a) => typeof a === 'string' && a.toLowerCase() === lower)) {
    return null;
  }
  if (Array.isArray(labels) && labels.includes(MERGE_APPROVAL_LABEL)) {
    return null;
  }
  if (!Array.isArray(allowlist)) {
    return `无法从 base 分支读取 ${GATE_POLICY_PATH} 的 ALLOWED_AUTHORS，且 PR 没有 '${MERGE_APPROVAL_LABEL}' 标签`;
  }
  return `PR 作者 '${login}' 不在维护者白名单（${allowlist.join(', ')}）中，且 PR 没有 '${MERGE_APPROVAL_LABEL}' 标签；须由维护者审查并打标签后再手动运行`;
}
