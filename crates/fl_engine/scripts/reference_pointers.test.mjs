import assert from 'node:assert/strict';
import { test } from 'node:test';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pointerList } from '../../../conformance/reference/pointers.mjs';
import { referencePointers } from './reference_pointers.mjs';

test('主指针和额外设备分别决定 pointer、hover 与 any-*', () => {
  function profile(primary, hover, kinds, anyHover) {
    const active = new Set([
      `(pointer: ${primary})`, `(hover: ${hover ? 'hover' : 'none'})`,
      `(any-hover: ${anyHover ? 'hover' : 'none'})`,
      ...kinds.map(kind => `(any-pointer: ${kind})`),
    ]);
    return pointerList(q => active.has(q));
  }
  assert.equal(profile('none', false, ['none'], false), 'none');
  assert.equal(profile('fine', true, ['fine'], true), 'fine_hover');
  assert.equal(profile('coarse', false, ['coarse', 'fine'], true), 'coarse,fine_hover');
  assert.equal(profile('coarse', false, ['coarse'], true), 'coarse,coarse_hover');
  assert.equal(profile('fine', true, ['coarse', 'fine'], true), 'fine_hover,coarse');
  assert.throws(() => profile('fine', true, ['fine'], false), /矛盾/);
  assert.throws(() => profile('fine', false, ['coarse'], false), /矛盾/);
  assert.throws(() => profile('coarse', false, ['none','coarse'], false), /矛盾/);
});

test('只接受相同组合的完整采集记录，显式兼容未采集过的旧参考', t => {
  const temp = mkdtempSync(join(tmpdir(), 'fl-pointer-'));
  t.after(() => rmSync(temp, {recursive:true,force:true}));
  const roots = ['a','b'].map(group => join(temp,group));
  for (const root of roots) mkdirSync(join(root,'input'), {recursive:true});
  const save = (i,value) => writeFileSync(join(roots[i],'input','v.pointers'),value);
  assert.equal(referencePointers(roots,'v',true), null);
  assert.throws(() => referencePointers(roots,'v',false), /未找到/);
  save(0,'fine_hover\n');
  assert.throws(() => referencePointers(roots,'v',true), /不一致/);
  save(1,'none');
  assert.throws(() => referencePointers(roots,'v',true), /不一致/);
  save(1,'fine_hover');
  assert.equal(referencePointers(roots,'v',false),'fine_hover');
  save(1,'fine_hover\n--out');
  assert.throws(() => referencePointers(roots,'v',true), /无效/);
});
