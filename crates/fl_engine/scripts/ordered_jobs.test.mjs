import test from 'node:test';
import assert from 'node:assert/strict';
import { orderedJobs, parseBatch } from './ordered_jobs.mjs';

test('并发上限、任务只执行一次、逆序完成也按矩阵顺序提交', async () => {
  let inFlight = 0, peak = 0;
  const first = Promise.withResolvers();
  const completed = [], written = [];
  await orderedJobs([1, 2, 3, 4], 2, async id => {
    peak = Math.max(peak, ++inFlight);
    if (id === 1) await first.promise;
    completed.push(id);
    if (id === 4) first.resolve();
    inFlight--;
    return id * 2;
  }, (value,id) => written.push([id,value]));
  assert.deepEqual(completed, [2,3,4,1]);
  assert.deepEqual(written, [[1,2],[2,4],[3,6],[4,8]]);
  assert.equal(peak,2);
});

test('任一任务出错后停止派发，等待在途任务退出再报错', async () => {
  const finished = [];
  await assert.rejects(orderedJobs([1,2,3], 2, async id => {
    if (id === 1) throw new Error('提取失败');
    await new Promise(resolve => setImmediate(resolve));
    finished.push(id);
  }, () => assert.fail('不应跳过失败组合')), /提取失败/);
  assert.deepEqual(finished,[2]);
});

test('非法并发数不会变成空跑', async () => {
  for (const n of [0, -1, 1.5, Infinity, NaN]) {
    await assert.rejects(orderedJobs([], n, async () => {}, () => {}), /正整数/);
  }
});

test('缺响应、乱序和进程错误都不能被当成通过', () => {
  const pass = '{"index":0,"status":0}';
  const fail = '{"index":1,"status":1}';
  const error = '{"index":1,"status":2,"error":"渲染失败"}';
  assert.equal(parseBatch(pass+'\n'+fail+'\n',2,1,false).length,2);
  assert.equal(parseBatch(pass+'\r\n'+error+'\r\n',2,2,true)[1].status,2);
  assert.throws(() => parseBatch(pass,2,0,false), /不完整/);
  assert.throws(() => parseBatch(pass+'\n'+pass,2,0,false),/索引/);
  assert.throws(() => parseBatch(pass+'\n'+fail,2,0,false),/退出码/);
  assert.throws(() => parseBatch(pass+'\n'+error,2,2,false),/索引/);
});
