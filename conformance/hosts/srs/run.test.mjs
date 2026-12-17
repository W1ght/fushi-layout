import test from 'node:test';
import assert from 'node:assert/strict';
import { DatabaseSync } from 'node:sqlite';
import { selectCards, counts, resultCode } from './run.mjs';
import { canonicalSide } from '../../../tools/srs_templates.mjs';

test('跨配置、逐模板采样，排除隐藏卡，二进制 ID 按规范顺序转换', () => {
  const db = new DatabaseSync(':memory:');
  try {
    db.exec("CREATE TABLE collections(col INTEGER,profile_uid TEXT); INSERT INTO collections VALUES(1,'a'),(2,'b'); CREATE TABLE cards(col INTEGER,id BLOB,template_id INTEGER,hidden INTEGER)");
    const add = db.prepare('INSERT INTO cards VALUES(?,?,?,?)');
    for (const [col, template, id, hidden] of [[1,1,4,0],[1,1,2,0],[1,1,1,1],[1,2,5,0],[2,1,3,0]]) {
      add.run(col, Buffer.alloc(16,id), template, hidden);
    }
    const sample = selectCards(db,1,1);
    assert.deepEqual([sample.templates,sample.available,sample.selected],[3,4,3]);
    assert.equal(sample.groups[0].cards[0].id,'02020202-0202-0202-0202-020202020202');
    const full = selectCards(db,0,1);
    assert.equal(full.selected,4);
    assert.deepEqual(full.groups[0].cards.map(c => c.paint),[true,false,true]);
  } finally { db.close(); }
});

test('只按字段键映射别名，普通正文里的相同 ID 保持原值', () => {
  const id = '00112233-4455-6677-8899-aabbccddeeff';
  const value = Buffer.from(id + '{{text:fld:' + id + '}}');
  assert.equal(canonicalSide(value, () => null).toString(),value.toString());
  assert.equal(canonicalSide(value, key => {
    assert.equal(key.toString('hex'),id.replaceAll('-',''));
    return Buffer.alloc(16,1);
  }).toString(),id + '{{text:fld:01010101-0101-0101-0101-010101010101}}');
});

test('汇总只接受预定字段的非负整数，子进程日志不输出', () => {
  const report = data => counts('private\nFL_COUNTS '+JSON.stringify({raw:{},filled:{},live:data}));
  assert.deepEqual(report({measured:3}),{raw:{},filled:{},live:{measured:3}});
  assert.throws(()=>report({label:'secret'}));
  assert.throws(()=>report({private:5}));
  assert.throws(()=>report({text:-1}));
});

test('未能对应原始模板、遗漏复测和绘制失败不能误报通过', () => {
  const pair = { sides: 2, measured: 2, paintRequested: 2, painted: 2, nonUniform: 2 };
  const data = { raw: { sides: 2, measured: 2, originals: 2, matched: 2, errors: 1 },
    filled: { ...pair, retested: 1, resolved: 1 }, live: { ...pair, selected: 1 } };
  assert.equal(resultCode(data, 1), 0);
  assert.equal(resultCode({ ...data, raw: { ...data.raw, matched: 1 } }, 1), 2);
  assert.equal(resultCode({ ...data, filled: { ...data.filled, retested: 0 } }, 1), 2);
  assert.equal(resultCode({ ...data, live: { ...data.live, nonUniform: 1 } }, 1), 1);
  assert.equal(resultCode({ ...data, live: { ...data.live, errors: 1 } }, 1), 1);
  assert.equal(resultCode({ ...data, live: { ...data.live, mediaDenied: 1 } }, 1), 1);
});
