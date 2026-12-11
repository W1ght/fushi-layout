#!/usr/bin/env node
// WPT L3 reftest 像素完全相等校验器（只用 Node 内置模块）。
// 用法：
//   node conformance/corpus/wpt/verify_reftests.mjs [--dir conformance/out/reference] [--variant w360-h640-dpr2-f16-lhnormal-hor-light-s1]
import { existsSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { inflateSync } from 'node:zlib';
import { defaultManifest, loadCases, parseStringArray, wptDir } from './wpt_manifest.mjs';

const repoRoot = resolve(wptDir, '..', '..', '..');

const PNG_SIG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

/** @param {string} msg @returns {never} */
function usage(msg) {
  console.error(msg);
  process.exit(2);
}

/** @type {Record<string, 'manifest' | 'dir' | 'variant'>} */
const FLAGS = { '--manifest': 'manifest', '--dir': 'dir', '--variant': 'variant' };
/** @type {Record<string, boolean>} 需要转成绝对路径的选项 */
const PATH_OPTS = { manifest: true, dir: true };

/** @param {string[]} argv */
function parseArgs(argv) {
  const opt = {
    manifest: defaultManifest,
    dir: join(repoRoot, 'conformance', 'out', 'reference'),
    variant: 'w360-h640-dpr2-f16-lhnormal-hor-light-s1',
  };
  for (let i = 0; i < argv.length; i += 2) {
    const key = FLAGS[argv[i]];
    if (!key) usage(`未知参数：${argv[i]}`);
    const value = argv[i + 1];
    if (value === undefined) usage(`${argv[i]} 缺少参数`);
    opt[key] = PATH_OPTS[key] ? resolve(value) : value;
  }
  return opt;
}

/** @param {number} colorType @returns {number} */
function samplesPerPixel(colorType) {
  const spp = { 0: 1, 2: 3, 3: 1, 4: 2, 6: 4 }[colorType];
  if (spp === undefined) throw new Error(`不支持的 PNG colorType: ${colorType}`);
  return spp;
}

/** @param {number} a @param {number} b @param {number} c @returns {number} */
function paethPredictor(a, b, c) {
  const p = a + b - c;
  const pa = Math.abs(p - a);
  const pb = Math.abs(p - b);
  const pc = Math.abs(p - c);
  if (pa <= pb && pa <= pc) return a;
  if (pb <= pc) return b;
  return c;
}

/** @param {Buffer} data */
function parseIhdr(data) {
  const [compression, filterMethod, interlace] = [data[10], data[11], data[12]];
  if (compression !== 0 || filterMethod !== 0 || interlace !== 0) {
    throw new Error(
      `不支持的 PNG 编码参数 (compression=${compression}, filter=${filterMethod}, interlace=${interlace})`,
    );
  }
  return {
    width: data.readUInt32BE(0),
    height: data.readUInt32BE(4),
    bitDepth: data[8],
    colorType: data[9],
  };
}

/**
 * 切出 PNG 的块，返回 IHDR、PLTE、tRNS 与拼接后的 IDAT。
 * @param {Buffer} buf
 */
function readChunks(buf) {
  if (buf.length < 8 || !buf.subarray(0, 8).equals(PNG_SIG)) throw new Error('不是合法的 PNG 文件');
  /** @type {Record<string, Buffer>} */
  const single = {};
  /** @type {Buffer[]} */
  const idat = [];
  let offset = 8;
  while (offset + 8 <= buf.length) {
    const len = buf.readUInt32BE(offset);
    const type = buf.toString('ascii', offset + 4, offset + 8);
    const dataEnd = offset + 8 + len;
    if (dataEnd + 4 > buf.length) throw new Error(`PNG chunk ${type} 越界`);
    const data = buf.subarray(offset + 8, dataEnd);
    offset = dataEnd + 4;
    if (type === 'IEND') break;
    if (type === 'IDAT') idat.push(data);
    else single[type] = Buffer.from(data);
  }
  if (!single.IHDR) throw new Error('PNG 缺少 IHDR');
  return {
    header: parseIhdr(single.IHDR),
    plte: single.PLTE ?? Buffer.alloc(0),
    trns: single.tRNS ?? Buffer.alloc(0),
    idat: Buffer.concat(idat),
  };
}

/** 单字节的 PNG 反滤波。 */
function unfilterByte(filterType, raw, left, up, upLeft) {
  switch (filterType) {
    case 0: return raw;
    case 1: return (raw + left) & 0xff;
    case 2: return (raw + up) & 0xff;
    case 3: return (raw + ((left + up) >> 1)) & 0xff;
    case 4: return (raw + paethPredictor(left, up, upLeft)) & 0xff;
    default: throw new Error(`未知 PNG filter 类型: ${filterType}`);
  }
}

/**
 * 把解压后的扫描线（每行前缀一个 filter 字节）还原为原始像素字节。
 * @param {Buffer} inflated @param {number} height @param {number} scanlineBytes @param {number} bpp
 */
function unfilterScanlines(inflated, height, scanlineBytes, bpp) {
  const pixels = Buffer.alloc(height * scanlineBytes);
  for (let y = 0; y < height; y++) {
    const filterType = inflated[y * (1 + scanlineBytes)];
    const src = y * (1 + scanlineBytes) + 1;
    const dst = y * scanlineBytes;
    const prev = dst - scanlineBytes;
    for (let x = 0; x < scanlineBytes; x++) {
      const left = x >= bpp ? pixels[dst + x - bpp] : 0;
      const up = y > 0 ? pixels[prev + x] : 0;
      const upLeft = y > 0 && x >= bpp ? pixels[prev + x - bpp] : 0;
      pixels[dst + x] = unfilterByte(filterType, inflated[src + x], left, up, upLeft);
    }
  }
  return pixels;
}

/** 解码非交错 PNG 为原始未压缩像素字节，确保像素级精确对比。 @param {Buffer} buf */
function decodePng(buf) {
  const { header, plte, trns, idat } = readChunks(buf);
  const { width, height, bitDepth, colorType } = header;
  const bitsPerPixel = samplesPerPixel(colorType) * bitDepth;
  const bpp = Math.max(1, Math.ceil(bitsPerPixel / 8));
  const scanlineBytes = Math.ceil((width * bitsPerPixel) / 8);
  const inflated = inflateSync(idat);
  const expectedLen = height * (1 + scanlineBytes);
  if (inflated.length !== expectedLen) {
    throw new Error(`PNG 解压长度不匹配：got ${inflated.length}, expected ${expectedLen}`);
  }
  const pixels = unfilterScanlines(inflated, height, scanlineBytes, bpp);
  return { width, height, bitDepth, colorType, bpp, scanlineBytes, plte, trns, pixels };
}

/** @param {ReturnType<typeof decodePng>} a @param {ReturnType<typeof decodePng>} b @returns {string | null} */
function describeFormatMismatch(a, b) {
  const sameSpec =
    a.width === b.width && a.height === b.height && a.bitDepth === b.bitDepth && a.colorType === b.colorType;
  if (!sameSpec) {
    return `图像规格不同：test=${a.width}x${a.height}(${a.colorType}/${a.bitDepth}) vs ref=${b.width}x${b.height}(${b.colorType}/${b.bitDepth})`;
  }
  if (!a.plte.equals(b.plte) || !a.trns.equals(b.trns)) return 'PNG 调色板/透明块不一致';
  return null;
}

/** @param {ReturnType<typeof decodePng>} a @param {ReturnType<typeof decodePng>} b @returns {string} */
function describePixelDiff(a, b) {
  let diffBytes = 0;
  let firstOffset = -1;
  for (let i = 0; i < a.pixels.length; i++) {
    if (a.pixels[i] === b.pixels[i]) continue;
    if (firstOffset === -1) firstOffset = i;
    diffBytes++;
  }
  const firstY = Math.floor(firstOffset / a.scanlineBytes);
  const firstX = Math.floor((firstOffset % a.scanlineBytes) / a.bpp);
  return `存在 ${diffBytes} 个像素字节差异（首次出现于约 (${firstX}, ${firstY})）`;
}

/** @param {string} pathA @param {string} pathB @returns {{ ok: boolean, detail: string }} */
function comparePngExact(pathA, pathB) {
  const bufA = readFileSync(pathA);
  const bufB = readFileSync(pathB);
  if (bufA.equals(bufB)) return { ok: true, detail: '字节全等' };
  const imgA = decodePng(bufA);
  const imgB = decodePng(bufB);
  const mismatch = describeFormatMismatch(imgA, imgB);
  if (mismatch) return { ok: false, detail: mismatch };
  if (imgA.pixels.equals(imgB.pixels)) return { ok: true, detail: '解码像素全等' };
  return { ok: false, detail: describePixelDiff(imgA, imgB) };
}

/** @param {string} outDir @param {string} relHtml @param {string} variant */
function pngPathFor(outDir, relHtml, variant) {
  const stem = relHtml.replace(/\.html$/, '');
  return join(outDir, 'wpt', ...stem.split('/'), `${variant}.png`);
}

/**
 * 校验一对 reftest。compared=false 表示没能比（截图缺失、match_type 不支持），任何情况下都算失败。
 * @param {Record<string, string>} c @param {{ dir: string, variant: string }} opt
 * @returns {{ ok: boolean, compared: boolean, detail: string }}
 */
function verifyCase(c, opt) {
  if (c.match_type && c.match_type !== 'match') {
    return { ok: false, compared: false, detail: `不支持的 match_type=${c.match_type}` };
  }
  const testPng = pngPathFor(opt.dir, c.test, opt.variant);
  const refPng = pngPathFor(opt.dir, c.reference, opt.variant);
  const missing = [existsSync(testPng) ? '' : 'test', existsSync(refPng) ? '' : 'ref'].filter(Boolean);
  if (missing.length > 0) return { ok: false, compared: false, detail: `缺少截图 (${missing.join(' ')})` };
  return { ...comparePngExact(testPng, refPng), compared: true };
}

/**
 * 该用例在此 variant 上是否登记为「参考端已知失败」（wpt.toml 的 reference_known_failure）。
 * @param {Record<string, string>} c @param {string} variant @returns {boolean}
 */
function isKnownReferenceFailure(c, variant) {
  const variants = parseStringArray(c.reference_known_failure);
  if (variants.length > 0 && !c.reference_known_failure_reason) {
    usage(`${c.id} 登记了 reference_known_failure 却没有 reference_known_failure_reason`);
  }
  return variants.includes(variant);
}

function main() {
  const opt = parseArgs(process.argv.slice(2));
  const cases = loadCases(opt.manifest);
  if (cases.length === 0) usage(`清单 ${opt.manifest} 里没有找到任何 [[cases]]`);

  let passed = 0;
  let knownFailing = 0;
  let unexpected = 0;
  for (const c of cases) {
    const res = verifyCase(c, opt);
    const known = isKnownReferenceFailure(c, opt.variant);
    if (known && res.compared && !res.ok) {
      // 参考端已知失败：断言它仍失败，不计入通过数。
      knownFailing++;
      console.log(`⚠ ${c.id}：参考端已知失败，仍失败（符合登记）：${res.detail}`);
    } else if (known && res.ok) {
      unexpected++;
      console.error(
        `✗ ${c.id}：登记为参考端已知失败，但在 ${opt.variant} 上已像素全等（${res.detail}）。` +
          '若本次运行的是 CI 参考端，请从 wpt.toml 的 reference_known_failure 删掉该 variant，并同步 docs/conformance.md。',
      );
    } else if (res.ok) {
      passed++;
      console.log(`✓ ${c.id}（${res.detail}）`);
    } else {
      unexpected++;
      console.error(`✗ ${c.id}：${res.detail}`);
    }
  }

  const total = cases.length;
  console.log(
    `${passed}/${total} 对 WPT reftest L3 像素完全相等，${knownFailing} 对参考端已知失败（仍失败，符合登记），` +
      `${unexpected} 对不符合预期（variant ${opt.variant}）`,
  );
  process.exit(unexpected === 0 && passed + knownFailing === total ? 0 : 1);
}

main();
