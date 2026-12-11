#!/usr/bin/env node
// 下载 fonts.json 里锁定的字体到 files/，逐个校验 sha256；已存在且哈希对的跳过。
// 用法：node conformance/fonts/fetch_fonts.mjs
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const manifest = JSON.parse(readFileSync(join(here, 'fonts.json'), 'utf8'));
const outDir = join(here, 'files');
mkdirSync(outDir, { recursive: true });

/** @param {Uint8Array} bytes @returns {string} */
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

let failed = false;
for (const f of manifest.files) {
  const dest = join(outDir, f.file);
  if (existsSync(dest) && sha256(readFileSync(dest)) === f.sha256) {
    console.log(`✓ ${f.file}（已存在）`);
    continue;
  }
  const res = await fetch(manifest.source + f.path);
  if (!res.ok) {
    console.error(`✗ ${f.file}：HTTP ${res.status}`);
    failed = true;
    continue;
  }
  const bytes = new Uint8Array(await res.arrayBuffer());
  const got = sha256(bytes);
  if (got !== f.sha256) {
    console.error(`✗ ${f.file}：sha256 ${got} ≠ ${f.sha256}`);
    failed = true;
    continue;
  }
  writeFileSync(dest, bytes);
  console.log(`✓ ${f.file}（${bytes.length} 字节）`);
}
process.exit(failed ? 1 : 0);
