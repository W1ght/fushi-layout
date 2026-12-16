import { test } from 'node:test';
import assert from 'node:assert/strict';
import { needsDeterminism } from './determinism_paths.mjs';

test('引擎相关路径触发确定性矩阵', () => {
  for (const f of ['bindings/flutter/android_preview/abis.json', 'bindings/flutter/android_preview/verify.py',
    'bindings/flutter/android_preview/test_verify.py', 'bindings/flutter/android_preview/smoke.py', 'crates/fl_engine/src/lib.rs', 'crates/fl_engine/tests/corpus/a.html', 'crates/fl_engine/scripts/determinism_dump.mjs',
    'third_party/tiny-skia/src/lib.rs', 'Cargo.lock', 'Cargo.toml', 'clippy.toml', '.gitattributes', 'conformance/corpus/smoke/lao/basic.html',
    'conformance/fonts/fonts.json', 'conformance/matrix.toml', '.github/workflows/ci.yml']) {
    assert.ok(needsDeterminism([f]), f);
  }
});

test('纯文档、README、conformance/hosts 与其他 CI 辅助脚本跳过', () => {
  assert.ok(!needsDeterminism(['README.md', 'docs/conformance.md', 'CONTRIBUTING.md']));
  assert.ok(!needsDeterminism(['conformance/hosts/reader/host.mjs', 'conformance/reference/extract.mjs', 'conformance/ratchet.json']));
  assert.ok(!needsDeterminism(['.github/dependabot.yml', '.github/workflows/other.yml', 'tools/third_party_notices.mjs', 'THIRD_PARTY_NOTICES']));
  assert.ok(!needsDeterminism([]));
  assert.ok(needsDeterminism(['README.md', 'crates/fl_tree/src/lib.rs']));
});
