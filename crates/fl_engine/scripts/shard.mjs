// 参考端提取按组合分片：CI 把核心矩阵的浏览器提取分到多台 runner 上并行，每台仍是单浏览器、--concurrency 不变。
// 分片只决定「哪台机器提取哪些组合」，不改变任一组合的提取参数；引擎比对与汇总始终在一处覆盖全部组合。

/**
 * 解析 `--shard i/n`：第 i 片（从 0 计），共 n 片。
 * @param {string} text
 * @returns {{index: number, count: number}}
 */
export function parseShard(text) {
  const m = /^(0|[1-9]\d*)\/([1-9]\d*)$/.exec(text);
  if (!m) throw new Error('--shard 的格式是 i/n（i 从 0 计）：' + text);
  const index = Number(m[1]);
  const count = Number(m[2]);
  if (!Number.isSafeInteger(index) || !Number.isSafeInteger(count) || index >= count) {
    throw new Error('--shard 的序号必须小于片数：' + text);
  }
  return { index, count };
}

/**
 * 按矩阵原序取第 index 片：第 k 个组合归第 k mod count 片。各片互不重叠，并起来恰为全集。
 * @template T
 * @param {T[]} variants
 * @param {{index: number, count: number} | null} shard
 * @returns {T[]}
 */
export function shardVariants(variants, shard) {
  if (!shard) return variants;
  return variants.filter((_, i) => i % shard.count === shard.index);
}
