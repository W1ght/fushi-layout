import { test } from 'node:test';
import assert from 'node:assert/strict';
import { gzipSync } from 'node:zlib';
import { bannedCalls, patchedPaths, stripIfZero, untar } from './check_vendor.mjs';

test('Rust：按参数个数区分标准库超越函数与自定义无参方法', () => {
  const hits = bannedCalls([
    'let a = x.sin();',
    'let b = y.atan2(x);',
    'let c = v.atan2();', // kurbo Vec2::atan2(self)
    'let d = x.det_sin() + libm::sin(x);',
    'let e = f64::powi(x, 2);',
    '// x.cos() 在注释里',
    'let s = "x.cos()";',
    'let f = t.mul_add(a, b);',
    'use core::arch::x86_64::*;',
    'let g = backend.mul_add(a, b, c);', // 自定义类型的三参数方法
    'let h = t.mul_add(',
    '    f(a, b),',
    '    c,',
    ');',
    'let i = f64::mul_add(a, b, c);',
  ].join('\n'), 'rust');
  assert.deepEqual(hits.map((h) => h.line), [1, 2, 5, 8, 9, 11, 15]);
});

test('Rust：#[cfg(test)] 标注的测试代码不查', () => {
  const hits = bannedCalls([
    'fn f(x: f64) -> f64 { x }',
    '#[cfg(test)]',
    'mod tests {',
    '    fn t() { assert!((f(5.0) - 5f64.ln()).abs() < 1e-8); }',
    '}',
    'fn g(x: f64) -> f64 { x.exp() }',
  ].join('\n'), 'rust');
  assert.deepEqual(hits.map((h) => h.line), [6]);
});

test('C：#if 0 块与注释里的调用不算，fl_det_* 与成员名不算', () => {
  const src = [
    'double a = sin(x);',
    '#if 0',
    'double b = log2(r);',
    '#if FOO',
    'double c = pow(r, 2);',
    '#endif',
    '#endif',
    'double d = fl_det_sin(x); /* pow(x) */',
    'double e = s->exp(x) + powf(a, b);',
    'double f = strtod(p, &end);',
  ].join('\n');
  assert.equal(stripIfZero(src).split('\n')[2], '');
  assert.deepEqual(bannedCalls(src, 'c').map((h) => h.line), [1, 9, 10]);
});

test('补丁文件列表取 diff --git 的目标路径（含新增文件）', () => {
  const patch = 'diff --git a/src/x.rs b/src/x.rs\n--- a/src/x.rs\n+++ b/src/x.rs\n' +
    'diff --git b/src/new.rs b/src/new.rs\nnew file mode 100644\n';
  assert.deepEqual(patchedPaths(patch), ['src/x.rs', 'src/new.rs']);
});

test('解 .crate：去掉顶层目录，支持 GNU 长文件名', () => {
  /** @param {string} name @param {string} body @param {string} type */
  const entry = (name, body, type = '0') => {
    const h = Buffer.alloc(512);
    h.write(name.slice(0, 99), 0);
    h.write('0000644\0', 100);
    h.write(Buffer.byteLength(body).toString(8).padStart(11, '0') + '\0', 124);
    h.write(type, 156);
    h.write('ustar  \0', 257);
    const data = Buffer.alloc(Math.ceil(Buffer.byteLength(body) / 512) * 512);
    data.write(body);
    return Buffer.concat([h, data]);
  };
  const long = 'c-1.0/' + 'd/'.repeat(60) + 'f.rs';
  const tar = Buffer.concat([
    entry('c-1.0/a.txt', 'hello'),
    entry('././@LongLink', long + '\0', 'L'),
    entry(long.slice(0, 99), 'deep'),
    Buffer.alloc(1024),
  ]);
  const files = untar(gzipSync(tar), 'c-1.0');
  assert.deepEqual([...files.keys()], ['a.txt', long.slice('c-1.0/'.length)]);
  assert.equal(files.get('a.txt')?.toString(), 'hello');
});
