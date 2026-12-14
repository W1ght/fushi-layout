export const OFFLINE_POLICY = "default-src 'none'; connect-src 'none'; frame-src 'none'; child-src 'none'; " +
  "base-uri 'none'; form-action 'none'; object-src 'none'; worker-src 'none'; " +
  "img-src data: blob:; style-src 'unsafe-inline' file: data:; font-src file: data:; script-src ";

/** @param {string} html 离线快照不得在策略之前包含可执行节点，且禁止远程文件共享。 */
export function isOfflineSnapshot(html) {
  const firstMeta = '<meta data-fl-local-only http-equiv="Content-Security-Policy" content="' + OFFLINE_POLICY + "'none'" + '">';
  const head = /^<!DOCTYPE html><html(?: [^<>]*)?><head(?: [^<>]*)?>/i.exec(html);
  return head !== null && html.startsWith(firstMeta, head[0].length) && !/file:\/\/[^/]/i.test(html);
}

/** @param {string} value @returns {string[]} */
export function validateGroups(value) {
  if (typeof value !== 'string' || value.length > 16384) throw new Error('行组清单无效');
  const paths = value.split(',');
  if (paths.length > 256 || new Set(paths).size !== paths.length ||
      paths.some((p) => !/^1(?:\/(?:0|[1-9]\d{0,5})){2,127}$/.test(p))) {
    throw new Error('行组清单必须是唯一的数字路径');
  }
  return paths;
}

/** 只接受校验过的数字路径，不接受脚本或选择器。先全部核实，再移动节点。
 * @param {string[]} paths
 */
function restoreGroups(paths) {
  const groups = paths.map((path) => {
    let el = document.documentElement;
    for (const index of path.split('/')) el = el.children[Number(index)];
    if (!(el instanceof HTMLTableSectionElement) || el.localName !== 'tbody' ||
        !(el.parentElement instanceof HTMLTableElement) || el.attributes.length || !el.rows.length ||
        ![...el.childNodes].every((n) => n instanceof HTMLTableRowElement ||
          n.nodeType === Node.COMMENT_NODE || (n.nodeType === Node.TEXT_NODE && /^[ \t\n\r\f]*$/.test(n.textContent)))) {
      throw new Error('宿主快照行组结构不匹配');
    }
    return el;
  });
  for (const g of groups) {
    while (g.firstChild) g.parentNode.insertBefore(g.firstChild, g);
    g.remove();
  }
  return groups.length;
}

/** @param {string} value */
export function restoreExpression(value) {
  return '(' + restoreGroups.toString() + ')(' + JSON.stringify(validateGroups(value)) + ')';
}
