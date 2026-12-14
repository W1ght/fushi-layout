// 原创绘制回归。CHROME 和 FL_ENGINE 需分别指向本机 Chrome 和启用 windows-skia 的 fl-engine。
// node --test crates/fl_engine/scripts/skia_vectors.browser.test.mjs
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
const fonts = new URL('../../../conformance/fonts/fonts.css', import.meta.url).href;
const extractor = fileURLToPath(new URL('../../../conformance/reference/extract.mjs', import.meta.url));

/** @param {string} cmd @param {string[]} args */
function run(cmd, args) {
  const r = spawnSync(cmd, args, { encoding: 'utf8' });
  assert.equal(r.status, 0, r.error?.message || r.stderr || r.stdout);
}

/** @returns {Record<string, string>} */
function vectors() {
  const shapes = {
    circle: '<g transform="translate(1,3)"><circle cx="10" cy="7" r="6" fill="#9172bb"/></g>',
    heart: '<path d="M1 9C1 2 8 2 11 7C14 1 23 3 23 9Q23 13 11 22Q1 13 1 9Z" fill="#436fad"/>',
    cutout: '<path fill-rule="evenodd" d="M3 1L23 22H5Z M7 9L15 18H8Z"/>',
    outline: '<path d="M2 18Q10 1 21 11" stroke="#25634a" stroke-linecap="round" stroke-width="2.5" fill="none"/>',
    both: '<path d="M3 4L21 7V15L8 22Z" fill-opacity=".55" stroke="#998844" stroke-width="1.4" stroke-linejoin="round"/>',
    rotation: '<g transform="translate(1,3) scale(.7,.8)"><g transform="rotate(-7,6,4)">' +
      '<path fill="currentColor" d="M4.5 4L17 8V20l-6 -4Z"/></g></g>',
  };
  /** @type {Record<string, string>} */
  const output = {};
  /** @param {string} css @param {string} body */
  const svg = (css, body) => '<!doctype html><style>body{margin:0;padding:7px 0 0 12px}' +
    'svg{display:block;width:20px;height:20px;color:#987633}' + css +
    '</style><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">' + body + '</svg>';
  for (const [name, body] of Object.entries(shapes)) output[name] = svg('', body);
  output.fractional = svg('body{padding:22.4px 0 0 19.25px}svg{width:21.375px;height:21.375px}',
    '<path d="M4 3L21 7L8 22Z" fill-opacity=".5"/>');
  for (const [y, size, opacity] of [[7.3125,20,1], [7.3125,20,.5], [7,21.375,1], [7.3125,21.375,1], [7.875,20,1], [7,20,.5]]) {
    output[['position',y,size,opacity].join('-')] = svg(
      'body{padding-top:' + y + 'px}svg{width:' + size + 'px;height:' + size + 'px}',
      '<path d="M4 3L21 7L8 22Z" fill-opacity="' + opacity + '" fill="#2f133b"/>');
  }
  for (const [w, h] of [[160,50], [160.4375,50.4375], [160.6875,50.6875], [360,500.4375]]) {
    output['clip-' + w] = '<!doctype html><style>body{margin:0}article{width:' + w + 'px;height:' + h +
      'px;overflow:hidden}section{width:200px;height:62px;background:#987633}svg{display:block;width:20px;height:20px}' +
      '</style><article><section><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">' +
      '<path d="M4 3L21 7L8 22Z" fill="#2f133b"/></svg></section></article>';
  }
  return output;
}

/** 每页 6×6 个组合，分别移动行框和改变行内盒高度。@returns {Record<string,string>} */
function baselines() {
  const layouts = {
    atomic: '<span></span>星',
    bottom: '<span></span>星',
    'text-bottom': '<span></span>星',
    repeat: '<span></span>星<br><span></span>雨',
    'first-pad': '<span></span>月<br>空',
    'text-only': '山<br>林',
    header: '<section></section><span></span>海',
  };
  /** @type {Record<string, string>} */
  const output = {};
  const steps = [.125,.3125,.484375,.515625,.6875,.875];
  for (const [name, contents] of Object.entries(layouts)) {
    const single = ['atomic','bottom','text-bottom'].includes(name);
    const align = single && name !== 'atomic' ? name : 'baseline';
    const cells = steps.flatMap((y, row) => steps.map((h, col) =>
      '<article style="top:' + (row * (single ? 75 : 90) + y) + 'px;left:' + (col * 54) +
      'px;--height:' + (31 + (col === 3 ? .5 : h)) + 'px">' + contents + '</article>'));
    output[name] = '<!doctype html><html lang="ja"><head><meta charset="utf-8"><link rel="stylesheet" href="' +
      fonts + '"><style>body{margin:0;font-family:"FL Noto Sans JP";font-size:20px;line-height:' +
      (single ? 28 : 28.1875) + 'px}article{position:absolute;width:44px;padding-top:' + (single ? 0 : .1875) +
      'px}span{display:inline-block;width:5px;height:var(--height);vertical-align:' + align +
      '}section{height:6.3125px}</style></head><body>' + cells.join('') + '</body></html>';
  }
  return output;
}

/** 字形填色不可改变 currentColor、伪元素几何和原字形占据的空间。
 * @returns {Record<string, string>}
 */
function fills() {
  /** @param {string} css @param {string} body */
  const page = (css, body) =>
    '<!doctype html><html><head><meta charset="utf-8"><link rel="stylesheet" href="' + fonts + '">' +
    '<style>body{font-family:"FL Ahem";font-size:16px;line-height:24px;margin:0}' +
    'p{margin:0}i{font-style:normal}b{font-weight:400}' + css + '</style></head><body>' + body + '</body></html>';
  return {
    'fill-color': page('p{color:red;-webkit-text-fill-color:blue} b{color:green}' +
      'i{color:green;-webkit-text-fill-color:currentColor}', '<p>AB<b>XY</b><i>ST</i></p>'),
    'fill-hidden': page('p{color:#20704c;-webkit-text-fill-color:transparent;position:relative}' +
      'p::before{content:"";position:absolute;background:currentColor;top:3px;left:8px;width:12px;height:5px}' +
      'b{color:#0044bb;-webkit-text-fill-color:initial}', '<p>ABC<b>MN</b></p>'),
    'fill-inherit': page('div{color:red;-webkit-text-fill-color:#482f6c}' +
      'i{color:#123456;-webkit-text-fill-color:unset} b{-webkit-text-fill-color:inherit}', '<div><i>AB</i><b>QP</b></div>'),
    'fill-pseudo': page('p{color:#083d92;-webkit-text-fill-color:transparent;background:#bbaaff;' +
      'width:48px;height:48px;position:relative} p::after,p::before{content:"";position:absolute;' +
      'top:50%;left:50%;transform:translate(-50%,-50%);background:currentColor}' +
      'p::after{width:2px;height:14px}p::before{width:14px;height:2px}', '<p>W</p>'),
  };
}

/** 图片的逻辑尺寸、取整后尺寸、viewBox 比例和保持纵横比方式可独立变化。
 * @returns {Record<string,string>}
 */
function replacedImages() {
  /** @type {Record<string,string>} */
  const output = {};
  const shapes = '<path d="M2 1L18 9L1 15Z M36 3L47 15L21 20Z" fill="#d56341"/>' +
    '<rect x="12" y="3" width="2" height="19" fill="#353535"/>';
  const dimensions = [
    [36,18,7], [35,17.5,7], [35,17.5,7.6], [35,18,7], [35,17,7], [35.25,17.625,7.25],
    [34.75,17.375,7.25], [14,7,7], [32,32,7],
  ];
  for (const [w,h,y] of dimensions) {
    for (const mode of ['fill','contain','none']) {
      const extra = mode === 'none' ? ' preserveAspectRatio="none"' : '';
      const fit = mode === 'contain' ? 'contain' : 'fill';
      const src = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 50 25"' + extra + '>' + shapes + '</svg>';
      output[['object',w,h,y,mode].join('-')] = '<!doctype html><style>body{margin:0;background:#eef2f6;padding:' +
        y + 'px 0 0 12px}img{display:block;width:' + w + 'px;height:' + h + 'px;object-fit:' + fit +
        '}</style><img src="data:image/svg+xml,' + encodeURIComponent(src) + '">';
    }
  }
  return output;
}

/** 同形的 path、polygon 和 rect 在 Skia 中走不同的覆盖率计算。@returns {Record<string,string>} */
function fractionalClips() {
  /** @type {Record<string,string>} */
  const output = {};
  const shapes = {
    poly: '<polygon points="2,3 4,3 9,1 9,11 5,8 2,8"/>',
    path: '<path d="M2 3H4L9 1V11L5 8H2Z"/>',
    triangle: '<path d="M1 5L9 1V11Z"/>',
    rect: '<rect x="2" y="1" width="7" height="10"/>',
    'path-rect': '<path d="M2 1H9V11H2Z"/>',
    'polygon-rect': '<polygon points="2,1 9,1 9,11 2,11"/>',
    rotated: '<rect width="3" height="6" x="4" y="3" fill="blue" transform="rotate(10,6,5)"/>',
  };
  for (const [name,shape] of Object.entries(shapes)) {
    const src = '<svg xmlns="http://www.w3.org/2000/svg" fill="#2769a4" viewBox="0 0 12 12">' + shape + '</svg>';
    const tiles = [12,37].flatMap(x => [10,35].map(y => '<img style="left:' + x + 'px;top:' + y +
      'px" src="data:image/svg+xml,' + encodeURIComponent(src) + '">'));
    for (const color of ['black','white','papayawhip','#ffefd5']) {
      output['clip-' + name + '-' + color.replace('#','')] = '<!doctype html><style>body{margin:0;background:' +
        color + '}img{position:absolute;width:12px;height:12px}</style>' + tiles.join('');
    }
  }
  // 从独立的标准名称集合生成色板，实际 sRGB 值一律由浏览器和引擎各自给出。
  const names = [
    'aliceblue antiquewhite aqua aquamarine azure beige bisque black',
    'blanchedalmond blue blueviolet brown burlywood cadetblue chartreuse chocolate',
    'coral cornflowerblue cornsilk crimson cyan darkblue darkcyan darkgoldenrod',
    'darkgray darkgreen darkgrey darkkhaki darkmagenta darkolivegreen darkorange darkorchid',
    'darkred darksalmon darkseagreen darkslateblue darkslategray darkslategrey darkturquoise darkviolet',
    'deeppink deepskyblue dimgray dimgrey dodgerblue firebrick floralwhite forestgreen',
    'fuchsia gainsboro ghostwhite gold goldenrod gray green greenyellow',
    'grey honeydew hotpink indianred indigo ivory khaki lavender',
    'lavenderblush lawngreen lemonchiffon lightblue lightcoral lightcyan lightgoldenrodyellow lightgray',
    'lightgreen lightgrey lightpink lightsalmon lightseagreen lightskyblue lightslategray lightslategrey',
    'lightsteelblue lightyellow lime limegreen linen magenta maroon mediumaquamarine',
    'mediumblue mediumorchid mediumpurple mediumseagreen mediumslateblue mediumspringgreen mediumturquoise mediumvioletred',
    'midnightblue mintcream mistyrose moccasin navajowhite navy oldlace olive',
    'olivedrab orange orangered orchid palegoldenrod palegreen paleturquoise palevioletred',
    'papayawhip peachpuff peru pink plum powderblue purple rebeccapurple',
    'red rosybrown royalblue saddlebrown salmon sandybrown seagreen seashell',
    'sienna silver skyblue slateblue slategray slategrey snow springgreen',
    'steelblue tan teal thistle tomato turquoise violet wheat',
    'white whitesmoke yellow yellowgreen',
  ].join(' ').split(' ');
  assert.equal(new Set(names).size, 148);
  output.palette = '<!doctype html><style>body{margin:0}div{height:4px;width:50px}</style>' +
    names.map(name => '<div style="background-color:' + name + '"></div>').join('') +
    '<div style="background-color:salmon;background-color:salmony"></div>';
  return output;
}

/** 空边框盒：顺序、变换原点、单位、负比例和透明度的组合。@returns {Record<string,string>} */
function rotatedSurfaces() {
  const css = {
    forward: 'transform:rotate(45deg)',
    reverse: 'transform:rotate(-45deg)',
    opacity: 'opacity:.8;transform:rotate(45deg)',
    origin: 'transform-origin:25% 0%;transform:rotate(0.125turn)',
    mixed: 'transform:translate(5px,-2px) rotate(30deg) scale(1.25,.9)',
    flipped: 'transform:scale(-1,1.2) rotate(30deg) translate(50%,0%)',
    solid: 'width:19px;height:13px;border:0;background:currentColor;transform:rotate(31deg)',
    ring: 'width:18px;height:14px;border:2px solid currentColor;transform:rotate(-.35rad)',
    grad: 'transform:rotateZ(50grad)',
    offset: 'top:25.6875px;left:28.3125px;transform:rotate(45deg);opacity:.8',
  };
  /** @type {Record<string, string>} */
  const pages = {};
  for (const [name, rule] of Object.entries(css)) {
    pages['rotate-' + name] = '<!doctype html><style>body{margin:0;color:#2a4968;background:#e6edf2}' +
      'div{box-sizing:border-box;position:absolute;top:25px;left:28px;width:8px;height:8px;' +
      'border-right:2px solid currentColor;border-bottom:2px solid currentColor;' + rule + '}</style><div></div>';
  }
  pages['rotate-generated'] = '<!doctype html><style>body{margin:0;background:white}' +
    'section{margin:10px;display:flex;align-items:center;justify-content:flex-end;background:#f3edf7;' +
    'color:#49454f;width:197px;height:28px;padding-right:14px}section::before{content:"";order:1;' +
    'flex:0 0 auto;box-sizing:border-box;width:8px;height:8px;margin:0 4px 0 0;' +
    'border-right:2px solid currentColor;border-bottom:2px solid currentColor;opacity:.8;' +
    'transform:rotate(45deg);display:inline-block;}</style><section></section>';
  return pages;
}

test('原生矢量、文字填色与行框基线对照', {
  skip: (process.platform !== 'win32' || !existsSync(chrome) || !existsSync(engine)) && '需要 Windows、CHROME 和 FL_ENGINE',
}, async (t) => {
  const work = mkdtempSync(join(tmpdir(), 'fl-native-'));
  t.after(() => rmSync(work, { recursive: true, force: true }));
  const ref = join(work,'ref');
  const input = join(work,'input');
  mkdirSync(input);
  const ordinary = { ...vectors(), ...baselines(), ...fills(), ...replacedImages(), ...rotatedSurfaces() };
  const fractional = fractionalClips();
  const cases = { ...ordinary, ...fractional };
  for (const [name,html] of Object.entries(cases)) writeFileSync(join(input,name+'.html'),html);
  for (const dpr of [1,1.5,2,3]) {
    const active = Object.keys(dpr === 3 ? baselines() : dpr === 1.5 ? fractional : ordinary);
    const paths = active.map(name => join(input,name+'.html'));
    run(process.execPath,[extractor,'--chrome',chrome,'--case-root',input,'--out',ref,'--concurrency','1','--dpr',String(dpr),...paths]);
    const [vw,vh] = MATRIX_DEFAULTS.viewport.split('x').map(Number);
    const variant = formatVariantId({ ...MATRIX_DEFAULTS,vw,vh,dpr });
    for (const name of active) {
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
