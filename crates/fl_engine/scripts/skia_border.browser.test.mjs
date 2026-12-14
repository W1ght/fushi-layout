// 在独立的 CSS 盒上验证圆角分色、背景收缩和跨分块绘制。
// CHROME 指向锁定版本浏览器，FL_ENGINE 指向启用 windows-skia 的可执行文件。
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { MATRIX_DEFAULTS, formatVariantId } from '../../../conformance/reference/matrix_inject.mjs';
import { resolveGlyphMetrics } from './glyph_metrics.mjs';

// 参考答案由本机 Chrome 生成，引擎按本机平台对应的字形度量后端对齐，并显式传 --glyph-metrics。
const glyphMetrics = resolveGlyphMetrics({ env: process.env.FL_GLYPH_METRICS, referencePlatform: process.platform });
const chrome = process.env.CHROME ?? '';
const engine = process.env.FL_ENGINE ?? '';
const differ = join(dirname(engine), 'fl-conformance.exe');
const extractor = fileURLToPath(new URL('../../../conformance/reference/extract.mjs', import.meta.url));

/** @param {string} cmd @param {string[]} args */
function run(cmd, args) {
  const r = spawnSync(cmd, args, { encoding: 'utf8' });
  assert.equal(r.status, 0, r.error?.message || r.stderr || r.stdout);
}

const cases = {
  gradient: 'background:linear-gradient(to bottom,#fff,#abc)',
  // 半像素原点、跨分块的渐变以及被面积上限缩小后再采样的重复纹理。
  'gradient-tall': 'height:473px;background:linear-gradient(white,#f8fafc)',
  'gradient-repeat': 'height:469.25px;background:linear-gradient(white,#f5f8fc)',
  'gradient-downsample': 'width:1061px;height:559.25px;background:linear-gradient(#f0f7ff,#eff3f5)',
  'gradient-clip': 'border:0;background:linear-gradient(#445599,#ffda60)',
  split: 'border-left:4px solid #c64f28',
  rotated: 'border-bottom:4px solid #925fc3',
  contrast: 'border-color:#123 #456 #789 #abc',
  surface: 'background:#ffeedd',
  layered: 'background:#963248;border-color:#963248',
  left: 'background:#f7f9fb;border-width:0 0 0 3px;border-radius:4px',
  top: 'background:#333;border-width:3px 0 0;border-radius:4px',
  bottom: 'background:#fed;border-width:0 0 3px;border-radius:4px',
  right: 'background:#333;border-width:0 3px 0 0;border-radius:4px',
};

test('圆角实线的分色、填充与边框接缝', {
  skip: (process.platform !== 'win32' || !existsSync(chrome) || !existsSync(engine)) && '需要 Windows、CHROME 和 FL_ENGINE',
}, async (t) => {
  const work = mkdtempSync(join(tmpdir(), 'fl-border-'));
  t.after(() => rmSync(work, { recursive: true, force: true }));
  const ref = join(work,'ref');
  const input = join(work,'input');
  mkdirSync(input);
  for (const [name, css] of Object.entries(cases)) {
    const html = '<!doctype html><style>body{margin:9px}div{width:298px;height:87px;' +
      'border:1px solid #41869a;border-radius:7px;' + css + '}</style><div></div>';
    writeFileSync(join(input, name+'.html'), html);
  }
  for (const dpr of [1,1.5,2,3]) {
    run(process.execPath,[extractor,'--chrome',chrome,'--case-root',input,'--out',ref,'--concurrency','1','--dpr',String(dpr),input]);
    const [vw,vh] = MATRIX_DEFAULTS.viewport.split('x').map(Number);
    const variant = formatVariantId({ ...MATRIX_DEFAULTS,vw,vh,dpr });
    for (const name of Object.keys(cases)) {
      await t.test(name + ' @' + dpr, () => {
        const id = name + '.html';
        const out = join(work,'actual',name,variant);
        const expected = join(ref,name,variant);
        run(engine,[join(input,id),'--case-id',id,'--painter','windows-skia','--glyph-metrics',glyphMetrics,'--dpr',String(dpr),'--out',out+'.json','--png-out',out+'.png']);
        run(differ,['diff',expected+'.json',out+'.json']);
        run(differ,['pixel-diff',expected+'.png',out+'.png','--layout',expected+'.json']);
      });
    }
  }
});

// 同一行的绘制基线先落在整数 CSS 像素上，下划线则从未取整行盒计算。
// 不同的分数偏移会改变下伸部与装饰带的交点。
test('远端分块内的圆角与小数行距下的下划线避让', {
  skip: (process.platform !== 'win32' || !existsSync(chrome) || !existsSync(engine)) && '需要 Windows、CHROME 和 FL_ENGINE',
}, async (t) => {
  const work = mkdtempSync(join(tmpdir(), 'fl-covered-'));
  t.after(() => rmSync(work, { recursive: true, force: true }));
  const input = join(work, 'input');
  const reference = join(work, 'reference');
  mkdirSync(input);
  const fonts = new URL('../../../conformance/fonts/fonts.css', import.meta.url).href;
  const id = 'fragments.html';
  const path = join(input, id);
  const rows = [.125, .28125, .5, .65625, .875].map((offset, i) =>
    '<p style="padding-top:' + offset + 'px;font-size:' + (10.8 + i * 1.8) +
    'px">Page <u>glyphs jump gently</u> and <u>printing</u></p>').join('');
  writeFileSync(path, '<!doctype html><html lang="en"><head><meta charset="utf-8">' +
    '<link rel="stylesheet" href="' + fonts + '">' +
    '<style>body{margin:0;font-family:var(--fl-font-latin)}' +
    'div{margin-left:1209px;margin-top:25px;width:48px;height:21px;background:#1d4e89;' +
    'border:1px solid #1d4e89;border-radius:4px}p{margin:0 0 0 42.25px;height:52px}</style>' +
    '</head><body><div></div>' + rows + '</body></html>');
  for (const dpr of [1.5, 3]) {
    await t.test('DPR ' + dpr, () => {
      const args = ['--viewport', '1280x420', '--dpr', String(dpr)];
      const variant = formatVariantId({ ...MATRIX_DEFAULTS, vw: 1280, vh: 420, dpr });
      const expected = join(reference, 'fragments', variant);
      const actual = join(work, 'actual', 'fragments', variant);
      run(process.execPath, [extractor, '--chrome', chrome, '--case-root', input, '--out', reference, ...args, path]);
      run(engine, [path, '--case-id', id, '--painter', 'windows-skia', '--glyph-metrics', glyphMetrics, ...args,
        '--out', actual + '.json', '--png-out', actual + '.png']);
      run(differ, ['diff', expected + '.json', actual + '.json']);
      run(differ, ['pixel-diff', expected + '.png', actual + '.png', '--layout', expected + '.json']);
    });
  }
});
