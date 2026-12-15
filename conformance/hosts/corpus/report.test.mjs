import test from 'node:test';
import assert from 'node:assert/strict';
import { aggregate, visibleRuns, breaks } from './report.mjs';

const ok = { q0Text: true, q1Geometry: true, q1: true, q2: true };
const group = { minimum: 1, variants: ['one', 'two'],
  documents: [{ id: 'private-id', samples: { one: ok, two: { ...ok, q1: null, q2: false } } }] };
const plan = { category: 'reader', groups: [group] };

test('每个文档只计一次，缺少断点不能通过，报告不含样本标识', () => {
  const result = aggregate(plan, sample => sample);
  assert.equal(result.documents, 1);
  assert.equal(result.q1Geometry.pass, 1);
  assert.equal(result.q1.unverified, 1);
  assert.equal(result.q2.fail, 1);
  assert.ok(!JSON.stringify(result).includes('private-id'));
});

test('缺组合、缺组样本、工具异常和重复文档不能静默通过', () => {
  const result = aggregate({ ...plan, groups: [{ ...group, variants: ['one','missing'] },
    { ...group, documents: [] }] }, () => { throw new Error('private'); });
  assert.equal(result.errors, 2);
  assert.equal(result.q0Text.unverified, 1);
  assert.equal(result.groups[1].insufficient, true);
  assert.ok(!JSON.stringify(result).includes('private'));
  assert.throws(() => aggregate({ ...plan, groups: [group, group] }, sample => sample));
  assert.throws(() => aggregate({ ...plan, groups: [] }, sample => sample));
});

test('正文保留重复和顺序，不计没有矩形的隐藏文字', () => {
  assert.deepEqual(visibleRuns({ path: '' }), []);
  const box = { path: '1', texts: [{ node_index: 2, clusters: [
    { text: 'あ', rects: [{}] }, { text: '隠', rects: [] },
    { text: 'あ', rects: [{}] }, { text: 'い', rects: [{}] },
  ] }], children: [] };
  assert.deepEqual(visibleRuns(box), [['1', 2, 'ああい']]);
  const original = visibleRuns(box);
  box.texts[0].clusters.reverse();
  assert.notDeepEqual(visibleRuns(box), original);
  box.texts[0].clusters.pop();
  assert.notDeepEqual(visibleRuns(box), original);
});

test('段数相同但断行位置不同，缺失、重复及隐藏锚点均不能放行', () => {
  const tree = { root: { path: '1', texts: [{ node_index: 0, clusters:
    [0, 1, 2, 3].map(offset => ({ offset, rects: offset === 3 ? [] : [{}] })) }] } };
  const starts = offsets => breaks(offsets.map(offset => ['1', 0, offset]), tree);
  assert.notDeepEqual(starts([0, 1]), starts([0, 2]));
  for (const bad of [[], [0, 0], [0, 3], [0, 4]]) assert.throws(() => starts(bad));
});
