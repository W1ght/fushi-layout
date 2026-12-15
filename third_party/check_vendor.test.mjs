import { test } from 'node:test';
import assert from 'node:assert/strict';
import { gzipSync } from 'node:zlib';
import {
  applyPlatformAllow, backtickSpans, bannedCalls, checkLock, classifyPackages, depSourceLang, mentionsToken, parseCargoLock,
  patchedPaths, stripCode, stripIfZero, summarizeHits, untar, checkFeatures, checkWorkspace,
} from './check_vendor.mjs';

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

// ---- 审查补充：以下写法以前命中数为 0 ----

/** @param {string} src @param {'rust' | 'c'} lang @param {string} [kind] */
const linesOf = (src, lang, kind) => bannedCalls(src, lang).filter((h) => !kind || h.kind === kind).map((h) => h.line);

test('stripCode：Rust 字符字面量 \'"\' 不吞掉后面的代码，生命周期不当字符字面量', () => {
  const src = [
    "let q = '\"';",              // 字符字面量里的双引号
    'let a = x.sin();',
    "let e = '\\'';",             // 转义的单引号
    'let b = x.cos();',
    "fn f<'a>(s: &'a str) -> &'a str { s }", // 生命周期
    'let c = x.tan();',
    "let u = '\\u{1F600}'; let v = '😀'; 'outer: loop { break 'outer; }",
    'let d = x.exp();',
    "let bq = b'\"';",
    'let g = x.ln();',
  ].join('\n');
  assert.deepEqual(linesOf(src, 'rust'), [2, 4, 6, 8, 10]);
  assert.equal(stripCode("let q = '\"'; x", 'rust'), "let q = ''; x");
  assert.equal(stripCode("fn f<'a>(s: &'a str)", 'rust'), "fn f<'a>(s: &'a str)");
});

test('stripCode：raw string（r"…"、r#"…"#、br"…"）按 raw 规则结束，不吞掉后面的代码', () => {
  const src = [
    'let p = r"C:\\path\\";',        // raw string 以反斜杠结尾
    'let a = x.sin();',
    'let q = r#"say "hi" "#;',       // 内含双引号
    'let b = x.cos();',
    'let r = r##"a "# b"##; let r2 = br"\\"; let r3 = cr"x";',
    'let c = x.tan();',
    'let s = "x.sin()"; let t = r"x.cos()"; let u = r#"f64::sin"#;', // 字符串里的不算
    'let r#type = 1; let d = x.exp();',                              // 原始标识符不是 raw string
  ].join('\n');
  assert.deepEqual(linesOf(src, 'rust'), [2, 4, 6, 8]);
  assert.equal(stripCode('a r#"x"y"# b', 'rust'), 'a "" b');
});

test('stripCode：Rust 块注释可嵌套，C 不嵌套', () => {
  assert.deepEqual(linesOf('/* a /* b */ x.sin() */\nlet y = x.cos();', 'rust'), [2]);
  assert.deepEqual(linesOf('/* a /* b */ double y = sin(x);', 'c'), [1]);
});

test('Rust：<f64>::sin(x)、<f32>::cos(x) 等 UFCS 写法与函数指针', () => {
  const src = [
    'let a = <f64>::sin(x);',
    'let b = <f32>::cos(x);',
    'let c = < f64 > :: exp(x);',
    'let d = xs.iter().map(f64::ln);',
    'let e = <f64>::mul_add(a, b, c);',
    'let f = <f64>::sqrt(x) + f64::abs(y);', // 正确舍入的运算不算
  ].join('\n');
  assert.deepEqual(linesOf(src, 'rust'), [1, 2, 3, 4, 5]);
});

test('Rust：num_traits::Float::sin(x)、Float::sin(x)、<f64 as Float>::sin(x)、Real::exp(x)', () => {
  const src = [
    'let a = num_traits::Float::sin(x);',
    'let b = Float::sin(x);',
    'let c = <f64 as Float>::cos(x);',
    'let d = <T as num_traits::real::Real>::exp(x);',
    'let e = Float::powi(x, 2);',
    'let f = Float::sqrt(x) + Float::floor(x);', // 正确舍入的运算不算
    'let g = core::intrinsics::sinf64(x);',
  ].join('\n');
  assert.deepEqual(linesOf(src, 'rust'), [1, 2, 3, 4, 5, 7]);
});

test('C：不带括号当函数指针用的 sin 等也算，成员与更长的标识符不算', () => {
  const src = [
    'JS_CFUNC_SPECIAL_DEF("sin", 1, f_f, sin ),',
    'static double (*fp)(double) = &cos;',
    'fp = exp;',
    'MAP(log10f, tanl)',
    'JS_CFUNC_SPECIAL_DEF("sin", 1, f_f, js_math_sin ),', // 字符串与包装函数不算
    'x = s->sin + o.cos + fl_det_sin(y) + sinus;',
    'if (a > exp) b = 1;',                                  // 比较运算符后面的标识符算
  ].join('\n');
  assert.deepEqual(linesOf(src, 'c', 'libm'), [1, 2, 3, 4, 7]);
});

test('C：__builtin_sin 等编译器内建超越函数', () => {
  const src = ['double a = __builtin_sin(x);', 'float b = __builtin_powf(x, y);', 'int c = __builtin_clz(x);', 'double d = __builtin_fabs(x);'].join('\n');
  assert.deepEqual(linesOf(src, 'c', 'libm'), [1, 2]);
});

test('Rust：按平台选代码的 cfg / cfg! / cfg_attr / 构建脚本读目标三元组', () => {
  const src = [
    '#[cfg(target_arch = "x86_64")]',
    'fn a() {}',
    '#[cfg(all(',
    '    feature = "simd",',
    '    target_os = "linux"',
    '))]',
    'fn b() {}',
    'if cfg!(windows) { c() }',
    '#[cfg_attr(unix, path = "unix.rs")] mod imp;',
    '#[cfg(target_pointer_width = "64")] const W: usize = 8;',
    'let os = std::env::consts::OS;',
    'let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();',
    'let t = env::var("TARGET").unwrap(); include!(concat!("b/", bindings_env!("TARGET"), ".rs"));',
    '#[cfg(feature = "std")] fn ok1() {}',      // 特性开关不算
    '#[cfg(not(debug_assertions))] fn ok2() {}', // 非平台条件不算
    'let s = "target_os"; // #[cfg(windows)]',   // 字符串与注释不算
  ].join('\n');
  assert.deepEqual(linesOf(src, 'rust', 'platform'), [1, 3, 8, 9, 10, 11, 12, 13]);
});

test('C：预处理条件里的平台 / 编译器 / 指令集 / 指针宽度宏', () => {
  const src = [
    '#if defined(__x86_64__)',
    '#endif',
    '#ifdef _WIN32',
    '#elif defined(__APPLE__) \\',
    '    || defined(__aarch64__)',
    '#endif',
    '#if INTPTR_MAX < INT64_MAX',
    '#endif',
    '#ifdef CONFIG_ATOMICS',          // 非平台宏不算
    '#endif',
    '#if 0',
    '#ifdef _MSC_VER',                // #if 0 块里的不算
    '#endif',
    '#endif',
    'int x = _WIN32;',                // 不在预处理条件里不算
    '#define IS_WIN defined(_WIN32)', // #define 不是条件
  ].join('\n');
  assert.deepEqual(linesOf(src, 'c', 'platform'), [1, 3, 4, 7]);
});

test('平台 cfg 白名单：精确对账，未登记 / 次数不符 / 失效 / 缺理由都报错，非 platform 类不能放行', () => {
  /** @param {string} file @param {number} line @param {string} text @param {any} kind */
  const fh = (file, line, text, kind = 'platform') => ({ file, hit: { line, text, why: 'w', kind } });
  const hits = [
    fh('c/a.h', 1, '#ifdef _WIN32'),
    fh('c/a.h', 9, '#ifdef _WIN32'),
    fh('c/a.h', 20, '#if defined(__APPLE__)'),
    fh('c/b.c', 3, '#ifdef _MSC_VER'),
    fh('c/b.c', 4, 'x = sin(y);', 'libm'),
  ];
  const allow = [
    { file: 'c/a.h', text: '#ifdef _WIN32', count: 2, reason: '头文件' },
    { file: 'c/b.c', text: '#ifdef _MSC_VER', count: 2, reason: '写法' },        // 次数不符
    { file: 'c/b.c', text: '#ifdef __GNUC__', count: 1, reason: '写法' },        // 失效
    { file: 'c/b.c', text: 'x = sin(y);', count: 1, reason: '想放行 libm' },      // 非 platform 类：不放行且失效
    { file: 'd/z.c', text: '#ifdef _WIN32', count: 1, reason: '本次未检查的 crate' },
    { file: 'c/a.h', text: '#if defined(__linux__)', count: 1, reason: '' },      // 缺理由（同时失效）
  ];
  const { rest, problems } = applyPlatformAllow(hits, allow, (f) => f.startsWith('c/'));
  // 次数不符的那组（c/b.c:3）由「登记 N 处，实际 M 处」报出，不重复列为未登记命中。
  assert.deepEqual(rest.map((h) => `${h.file}:${h.hit.line}`), ['c/a.h:20', 'c/b.c:4']);
  assert.equal(problems.filter((p) => p.includes('登记 2 处，实际 1 处')).length, 1);
  assert.equal(problems.filter((p) => p.includes('失效')).length, 3);
  assert.equal(problems.filter((p) => p.includes('没写理由')).length, 1);
  assert.ok(!problems.some((p) => p.includes('d/z.c')));
});

test('PATCHES.md：路径按反引号片段整串精确匹配，版本 / SHA 按独立的词匹配', () => {
  const notes = '改了 `src/lib.rs.orig` 与 `xsrc/arc.rs`；表格：\n| `quickjs/cutils.c`、`quickjs/cutils.h` | P7 |\n上游 kurbo 0.11.30，提交 `abc123`。目录 `quickjs/docs/`。';
  const spans = backtickSpans(notes);
  assert.ok(!spans.has('src/lib.rs'));
  assert.ok(!spans.has('src/arc.rs'));
  assert.ok(spans.has('quickjs/cutils.c') && spans.has('quickjs/cutils.h') && spans.has('quickjs/docs/'));
  assert.ok(!spans.has('quickjs/cutils'));
  assert.ok(!mentionsToken(notes, '0.11.3'));
  assert.ok(mentionsToken(notes, '0.11.30'));
  assert.ok(mentionsToken('上游 `kurbo` 0.11.3（原包', '0.11.3'));
  assert.ok(mentionsToken('crate 0.11.3.', '0.11.3'));
  assert.ok(!mentionsToken(notes, 'abc12'));
  assert.ok(mentionsToken(notes, 'abc123'));
});

test('Cargo.lock：解析 [[package]]', () => {
  const lock = parseCargoLock([
    'version = 4', '', '[[package]]', 'name = "a"', 'version = "1.0.0"', 'source = "registry+https://github.com/rust-lang/crates.io-index"',
    'checksum = "aa"', 'dependencies = [', ' "b",', ']', '', '[[package]]', 'name = "fl_engine"', 'version = "0.1.0"', '',
  ].join('\n'));
  assert.deepEqual(lock, [
    { name: 'a', version: '1.0.0', source: 'registry+https://github.com/rust-lang/crates.io-index', checksum: 'aa' },
    { name: 'fl_engine', version: '0.1.0', source: null, checksum: null },
  ]);
});

test('Cargo.lock 守卫：未登记、版本变化、checksum 不符、登记失效、范围不符、内置版本不符、risk 结论都报错', () => {
  const reg = 'registry+https://github.com/rust-lang/crates.io-index';
  const lock = [
    { name: 'ok', version: '1.0.0', source: reg, checksum: 'c1' },
    { name: 'new', version: '0.1.0', source: reg, checksum: 'c2' },
    { name: 'bumped', version: '2.0.0', source: reg, checksum: 'c3' },
    { name: 'tampered', version: '1.0.0', source: reg, checksum: 'evil' },
    { name: 'devonly', version: '1.0.0', source: reg, checksum: 'c5' },
    { name: 'bad', version: '1.0.0', source: reg, checksum: 'c6' },
    { name: 'kurbo', version: '0.11.4', source: null, checksum: null },
    { name: 'gitdep', version: '1.0.0', source: 'git+https://example.com/x', checksum: null },
    { name: 'fl_engine', version: '0.1.0', source: null, checksum: null },
  ];
  /** @type {any[]} */
  const audit = [
    { name: 'ok', version: '1.0.0', checksum: 'c1', scope: 'engine', verdict: 'clean' },
    { name: 'bumped', version: '1.9.0', checksum: 'c0', scope: 'engine', verdict: 'clean' },
    { name: 'tampered', version: '1.0.0', checksum: 'c4', scope: 'build' },
    { name: 'devonly', version: '1.0.0', checksum: 'c5', scope: 'tooling' },
    { name: 'bad', version: '1.0.0', checksum: 'c6', scope: 'engine', verdict: 'risk', note: '平台 cosf' },
  ];
  const scopes = new Map([['ok@1.0.0', 'engine'], ['tampered@1.0.0', 'build'], ['devonly@1.0.0', 'engine'], ['bad@1.0.0', 'engine']]);
  const problems = checkLock(lock, audit, [{ name: 'kurbo', version: '0.11.3' }], /** @type {any} */ (scopes));
  const has = (/** @type {string} */ s) => problems.some((p) => p.includes(s));
  assert.ok(has('new@0.1.0 没有在 third_party/dependency_audit.json 登记（新依赖必须先审计登记）'));
  assert.ok(has('bumped@2.0.0 没有在 third_party/dependency_audit.json 登记（登记的是 1.9.0，版本变了要重新审计）'));
  assert.ok(has('bumped@1.9.0 已不在 Cargo.lock 里'));
  assert.ok(has('tampered@1.0.0 的 checksum'));
  assert.ok(has('devonly@1.0.0 登记为 tooling，按 cargo metadata 实际是 engine'));
  assert.ok(has('bad@1.0.0 进引擎二进制，结论是「risk」'));
  assert.ok(has('内置 crate kurbo 为 0.11.4'));
  assert.ok(has('gitdep@1.0.0 来自 git+'));
  assert.ok(!has('ok@1.0.0'));
  assert.equal(problems.length, 8);
});

test('依赖范围：normal 可达进引擎；proc-macro、build 依赖与弱特性引用的可选依赖不进；dev 依赖为 tooling', () => {
  const id = (/** @type {string} */ n) => `registry+x#${n}@1.0.0`;
  /** @param {string} n @param {any[]} deps @param {any} [extra] */
  const pkg = (n, deps = [], extra = {}) => ({ id: id(n), name: n, version: '1.0.0', targets: [{ kind: [extra.procMacro ? 'proc-macro' : 'lib'] }], dependencies: deps, features: extra.features ?? {} });
  /** @param {string} n @param {boolean} [optional] @param {string | null} [kind] */
  const decl = (n, optional = false, kind = null) => ({ name: n, optional, kind, rename: null });
  /** @param {string} n @param {(string | null)[]} kinds */
  const edge = (n, kinds) => ({ pkg: id(n), dep_kinds: kinds.map((k) => ({ kind: k, target: null })) });
  const meta = {
    workspace_members: [id('root')],
    packages: [
      pkg('root', [decl('lib'), decl('derive'), decl('cc', false, 'build'), decl('testkit', false, 'dev'), decl('weak', true)], { features: { default: ['std'], std: ['weak?/std'] } }),
      pkg('lib', [decl('plat')]),
      pkg('plat'),
      pkg('derive', [decl('syn')], { procMacro: true }),
      pkg('syn'),
      pkg('cc'),
      pkg('testkit'),
      pkg('weak'),
    ],
    resolve: {
      nodes: [
        { id: id('root'), features: ['default', 'std'], deps: [edge('lib', [null]), edge('derive', [null]), edge('cc', ['build']), edge('testkit', ['dev']), edge('weak', [null])] },
        { id: id('lib'), features: [], deps: [edge('plat', [null])] },
        { id: id('plat'), features: [], deps: [] },
        { id: id('derive'), features: [], deps: [edge('syn', [null])] },
        { id: id('syn'), features: [], deps: [] },
        { id: id('cc'), features: [], deps: [] },
        { id: id('testkit'), features: [], deps: [] },
        { id: id('weak'), features: [], deps: [] },
      ],
    },
  };
  const s = classifyPackages(meta, 'root');
  assert.deepEqual(Object.fromEntries([...s].filter(([k]) => k !== 'root@1.0.0')), {
    'lib@1.0.0': 'engine', 'plat@1.0.0': 'engine', 'derive@1.0.0': 'build', 'syn@1.0.0': 'build',
    'cc@1.0.0': 'build', 'testkit@1.0.0': 'tooling', 'weak@1.0.0': 'tooling',
  });
  // 真正启用（隐式特性名在父包已启用特性里）时才进引擎。
  meta.resolve.nodes[0].features.push('weak');
  assert.equal(classifyPackages(meta, 'root').get('weak@1.0.0'), 'engine');
});

test('外部 crate：只扫参与编译的源码，命中按文件与类别汇总', () => {
  assert.equal(depSourceLang('src/lib.rs'), 'rust');
  assert.equal(depSourceLang('build.rs'), 'rust');
  assert.equal(depSourceLang('src/x.c'), 'c');
  for (const p of ['tests/a.rs', 'benches/b.rs', 'examples/c.rs', 'src/bin/d.rs', 'README.md']) assert.equal(depSourceLang(p), null);
  const files = new Map([
    ['src/lib.rs', Buffer.from('#[cfg(target_os = "linux")]\nfn f(x: f64) -> f64 { x.sin() + x.cos() }\n')],
    ['tests/t.rs', Buffer.from('fn t(x: f64) -> f64 { x.sin() }\n')],
    ['src/clean.rs', Buffer.from('fn g(x: f64) -> f64 { x.sqrt() }\n')],
  ]);
  assert.deepEqual(summarizeHits(files), { 'src/lib.rs': { platform: 1, libm: 1 } });
});

test('工作区移植 crate：要在 Cargo.lock 里、范围一致、重新扫描的命中与登记一致', () => {
  /** @type {any[]} */
  const lock = [
    { name: 'fl_blur', version: '0.1.0', source: null, checksum: null },
    { name: 'fl_dirty', version: '0.1.0', source: null, checksum: null },
  ];
  /** @type {any[]} */
  const entries = [
    { name: 'fl_blur', path: 'crates/fl_blur', scope: 'engine', verdict: 'clean', hits: {} },
    { name: 'fl_dirty', path: 'crates/fl_dirty', scope: 'tooling', verdict: 'clean', hits: {} },
    { name: 'fl_gone', path: 'crates/fl_gone', scope: 'engine', verdict: 'clean', hits: {} },
  ];
  const scopes = new Map([['fl_blur@0.1.0', 'engine'], ['fl_dirty@0.1.0', 'engine']]);
  /** @param {string} path */
  const read = (path) => new Map([
    ['src/lib.rs', Buffer.from(path.endsWith('fl_dirty') ? 'fn f(x: f32) -> f32 { x.exp() }\n' : 'fn f(x: f32) -> f32 { libm::expf(x) }\n')],
  ]);
  const problems = checkWorkspace(lock, entries, /** @type {any} */ (scopes), read);
  const has = (/** @type {string} */ s) => problems.some((p) => p.includes(s));
  assert.ok(!has('fl_blur'));
  assert.ok(has('fl_dirty 登记为 tooling，按 cargo metadata 实际是 engine'));
  assert.ok(has('fl_dirty（crates/fl_dirty）的命中汇总与登记不一致'));
  assert.ok(has('fl_gone 已不在 Cargo.lock 里'));
});

test('特性守卫：登记 forbidFeatures 的包启用了禁止的特性、或不在解析图里都报错', () => {
  const meta = {
    packages: [{ id: 'a', name: 'ttf-parser', version: '0.25.1' }, { id: 'b', name: 'rustybuzz', version: '0.20.1' }],
    resolve: { nodes: [{ id: 'a', features: ['no-std-float', 'std'] }, { id: 'b', features: [] }] },
  };
  const entry = (/** @type {string} */ name, /** @type {string} */ version) =>
    ({ name, version, checksum: '', scope: /** @type {const} */ ('engine'), forbidFeatures: ['std'] });
  const p = checkFeatures(meta, [entry('ttf-parser', '0.25.1'), entry('rustybuzz', '0.20.1'), entry('gone', '1.0.0')]);
  assert.equal(p.length, 2);
  assert.ok(p.some((x) => x.startsWith('ttf-parser 0.25.1 启用了禁止的特性 `std`')));
  assert.ok(p.some((x) => x.includes('gone 1.0.0') && x.includes('不在解析图里')));
  assert.deepEqual(checkFeatures(meta, [{ name: 'ttf-parser', version: '0.25.1', checksum: '', scope: 'engine' }]), []);
});
