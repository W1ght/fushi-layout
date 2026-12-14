// 组合之间只共享只读输入。按矩阵原序提交，避免完成顺序影响报告和失败清单。
/**
 * @template T, R
 * @param {T[]} tasks
 * @param {number} jobs
 * @param {(task: T) => Promise<R>} execute
 * @param {(result: R, task: T) => void} commit
 * @returns {Promise<void>}
 */
export async function orderedJobs(tasks, jobs, execute, commit) {
  if (!Number.isSafeInteger(jobs) || jobs < 1) throw new Error('--jobs 必须是正整数');
  const pending = new Map();
  let started = 0;
  let written = 0;
  let failure;
  async function consume() {
    while (!failure && started < tasks.length) {
      const index = started++;
      try {
        pending.set(index, await execute(tasks[index]));
        if (failure) return;
        while (pending.has(written)) {
          commit(pending.get(written), tasks[written]);
          pending.delete(written++);
        }
      } catch (error) {
        // 等待已经启动的任务退出后，调用方才能安全清理本轮可执行文件。
        failure ??= error instanceof Error ? error : new Error(String(error));
      }
    }
  }
  await Promise.all(Array.from({length: Math.min(tasks.length, jobs)}, consume));
  if (failure) throw failure;
}

/** @param {string} stdout @param {number} count @param {number} code @param {boolean} engine */
export function parseBatch(stdout,count,code,engine) {
  const lines = stdout.trimEnd().split(/\r?\n/);
  if (lines.length !== count) throw new Error('批处理响应不完整，期望 ' + count + ' 行，收到 ' + lines.length);
  const nonzero = engine ? 2 : 1;
  const rows = lines.map((line,index) => {
    const row = JSON.parse(line);
    if (row.index !== index || ![0,nonzero].includes(row.status) ||
        (engine && row.status && typeof row.error !== 'string')) throw new Error('批处理响应异常，索引 ' + index);
    return row;
  });
  if (code !== (rows.some(row => row.status !== 0) ? nonzero : 0)) throw new Error('批处理退出码与记录不符');
  return rows;
}
