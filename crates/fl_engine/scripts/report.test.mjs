import { test } from 'node:test';
import assert from 'node:assert/strict';
import { markdown } from './report.mjs';

const variants = [{id:'a',core:true},{id:'b',core:false}];
const rows = variants.map(v => ({id:'dict/item.html',variant:v.id+'-step2',group:'interaction',level:'L1',pass:v.core}));

test('核心组合独立汇总且保留交互步号', () => {
  const text=markdown(variants,rows);
  assert.match(text,/词典交互 \| 1\/2/);
  assert.match(text,/词典交互 \| 1\/1/);
  assert.match(text,/dict\/item\.html-step2/);
});
test('遗漏、重复、矩阵不匹配不能生成成功报告', () => {
  assert.throws(()=>markdown(variants,[]));
  assert.throws(()=>markdown(variants,rows.slice(1)));
  assert.throws(()=>markdown(variants,[...rows,rows[0]]));
  assert.throws(()=>markdown(variants,[...rows,{...rows[0],variant:'c'}]));
});

test('绘制端与像素统计可追踪，缺项或判定与计数冲突时报错', () => {
  const frames = rows.map(r => ({...r,level:'L2',failedPixels:r.pass ? 0 : 15}));
  const text = markdown(variants,[...rows,...frames],'windows-skia');
  assert.match(text,/windows-skia/);
  assert.match(text,/合计 15/);
  assert.throws(() => markdown(variants,rows,'windows-skia'));
  frames[0].failedPixels = 1;
  assert.throws(() => markdown(variants,frames,'windows-skia'));
});
