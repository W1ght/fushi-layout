#!/usr/bin/env node
// 生成仓库根目录的 THIRD_PARTY_NOTICES：汇总引擎二进制（fl_engine 及其 normal 依赖）中
// 全部第三方 crate 的名字、版本、SPDX 许可、版权行与许可证全文，外加内置与移植代码里的额外声明
// （QuickJS-ng、V8、Sun fdlibm、Skia 模糊核与颜色转换移植、Skia 路径光栅化与绘制移植、Chromium / Blink 移植、
// Arm optimized-routines 单精度数学函数移植、libjpeg-turbo（IJG）与 libwebp 解码移植、QuickJS-ng 日期解析移植、
// WHATWG HTML 规范渲染章节的建议样式）
// 与 crates/fl_engine/data/*/LICENSE（及按文件分许可的 LICENSE.*）下的数据许可。
//
// 用法（在仓库根目录或任意位置）：
//   node tools/third_party_notices.mjs            # 重写 THIRD_PARTY_NOTICES
//   node tools/third_party_notices.mjs --check    # 只比对，不一致时退出码 1（可放 CI）
//
// 只读本地：依赖清单来自 `cargo tree --offline --locked`，源码目录来自
// `cargo metadata --offline --locked`，许可证文本读 ~/.cargo/registry/src/ 下的缓存与
// third_party/ 内置目录，不联网。缓存缺包时先 `cargo fetch` 一次。
//
// 清单口径：
// - `cargo tree -e normal -p fl_engine --target all`（所有平台），即链接进引擎二进制的依赖；
// - 其中 `-e no-proc-macro` 下消失的 crate（过程宏及其独占依赖）只在编译期运行，单列一节；
// - `-F windows-skia` 多出的 crate 另列一节；
// - 本仓 workspace crate（MPL-2.0）不算第三方。
// 某个 crate 缓存目录里没有 LICENSE* / COPYING* / NOTICE* 文件时，用下方内嵌的 SPDX 标准文本，
// 版权行取 Cargo.toml 的 authors 并注明；多选一许可（A OR B）时选 MIT。
// 生成后断言：每个 crate 至少一条版权行、至少一份许可证全文，否则退出码 1。

import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chooseSpdx, spdxAlternatives } from "./spdx.mjs";

import { resolveExecutable } from "../conformance/reference/proc.mjs";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const OUT = join(ROOT, "THIRD_PARTY_NOTICES");
const ENGINE = "fl_engine";
const SKIA_FEATURE = "windows-skia";

/** @param {string[]} args @returns {string} */
function cargo(args) {
  return execFileSync(resolveExecutable("cargo"), args, { cwd: ROOT, encoding: "utf8", maxBuffer: 256 << 20 });
}

/**
 * cargo tree 输出的 crate 集合，键为 `name@version`。
 * @param {string[]} extra
 * @returns {Map<string, {name: string, version: string, local: string | null, procMacro: boolean, spdx: string}>}
 */
function tree(extra) {
  const text = cargo([
    "tree", "--offline", "--locked", "-p", ENGINE, "--target", "all",
    "--prefix", "none", "--format", "{p}|{l}", ...extra,
  ]);
  const map = new Map();
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.replace(/ \(\*\)$/, "").trim();
    if (!line) continue;
    const m = /^(\S+) v(\S+)((?: \([^)]*\))*)\|(.*)$/.exec(line);
    if (!m) throw new Error(`无法解析 cargo tree 行：${line}`);
    const [, name, version, notes, spdx] = m;
    const local = /\((?!proc-macro)([^)]+)\)/.exec(notes);
    map.set(`${name}@${version}`, {
      name, version, local: local ? local[1] : null,
      procMacro: notes.includes("(proc-macro)"), spdx: spdx.trim(),
    });
  }
  return map;
}

// ---- 内嵌的 SPDX 标准文本（仅用于缓存里缺许可证文件的 crate 与非 crate 声明）----

const SPDX_MIT = `MIT License

Copyright (c) <year> <copyright holders>

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.`;

const SPDX_BSD3 = `Copyright (c) <year> <owner>.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice,
   this list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software
   without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE
LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
POSSIBILITY OF SUCH DAMAGE.`;

/** 内嵌的 SPDX 标准文本（crate 包内没有许可证文件时使用）。 @type {Record<string, string>} */
const EMBEDDED_SPDX = { MIT: SPDX_MIT, "BSD-3-Clause": SPDX_BSD3 };

// V8 的 LICENSE（BSD-3-Clause 变体，条款 3 点名 Google Inc.），按上游原文。
const V8_LICENSE = `Copyright 2014, the V8 project authors. All rights reserved.
Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

    * Redistributions of source code must retain the above copyright
      notice, this list of conditions and the following disclaimer.
    * Redistributions in binary form must reproduce the above
      copyright notice, this list of conditions and the following
      disclaimer in the documentation and/or other materials provided
      with the distribution.
    * Neither the name of Google Inc. nor the names of its
      contributors may be used to endorse or promote products derived
      from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.`;

// glibc 2.43 的 fdlibm s_tanh.c / s_expm1.c 头部声明（SunPro）。
const SUN_FDLIBM = `Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.

Developed at SunPro, a Sun Microsystems, Inc. business.
Permission to use, copy, modify, and distribute this
software is freely granted, provided that this notice
is preserved.`;

// V8 src/base/ieee754.cc 中 fdlibm 代码的头部声明（SunSoft）。
const SUN_FDLIBM_SUNSOFT = `Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.

Developed at SunSoft, a Sun Microsystems, Inc. business.
Permission to use, copy, modify, and distribute this
software is freely granted, provided that this notice
is preserved.`;

// ---- 版权行与许可证文本 ----

const LICENSE_FILE = /^(licen[cs]e|copying|notice|copyright|unlicense)/i;
const TEMPLATE = /<year>|<owner>|<copyright holders>|\[yyyy\]|\[name of copyright owner\]|\{yyyy\}|\{year\}/i;

/** @param {string} line @returns {string} */
function stripComment(line) {
  // 末尾的 replace 去掉 hyph-utf8 YAML 头的「copyright: Copyright …」字段名。
  return line.replace(/^\s*(?:(?:\/\/+|\/?\*+|#+|;+|--|%+)\s*)*/, "").replace(/^copyright:\s*(?=copyright\b|\(c\)|©)/i, "").replace(/\s*\*\/\s*$/, "").trim();
}

/** 是否为「Copyright 年份/(c)/持有人」这样的版权声明行（排除条款正文与模板占位）。 */
function isCopyrightLine(/** @type {string} */ raw) {
  const line = stripComment(raw);
  if (!line || TEMPLATE.test(line)) return false;
  // 以「(c)」「©」开头的行必须带年份，排除 Apache-2.0 第 4(c) 条「(c) You must retain …」这类条款编号。
  if (/^(©|\(c\))/i.test(line)) return /\d{4}/.test(line);
  if (/^copyright\b/i.test(line)) {
    return !/^copyright\s*(:|$|notice|holders?|owners?|and\b|law|statement|license|laws|protection|\(c\)\s*$)/i.test(line);
  }
  // 行中出现「© 年份」（如 ICU 的「ICU 1.8.1 to ICU 57.1 © 1995-2016 …」）。
  return /©\s*\d{4}/.test(line);
}

/** @param {string} text @returns {string[]} */
function copyrightLines(text) {
  const out = [];
  for (const raw of text.split("\n")) if (isCopyrightLine(raw)) out.push(stripComment(raw));
  return [...new Set(out)];
}

/** @param {string} path @returns {string} */
function readText(path) {
  return readFileSync(path, "utf8").replace(/^\uFEFF/, "").replace(/\r\n?/g, "\n").replace(/[ \t]+$/gm, "").trimEnd();
}

/** 去重键：去掉版权行与空白差异后的正文。 */
function textKey(/** @type {string} */ text) {
  return text.split("\n").filter((l) => !isCopyrightLine(l)).join(" ").replace(/\s+/g, " ").trim().toLowerCase();
}

/** 粗略识别许可证种类，仅用于附录标题与统计。 */
function classify(/** @type {string} */ text, /** @type {string} */ file) {
  const t = text.replace(/\s+/g, " ");
  if (/Apache License,? Version 2\.0/i.test(t) && /TERMS AND CONDITIONS FOR USE/i.test(t)) return "Apache-2.0";
  if (/UNICODE LICENSE V3/i.test(t)) return "Unicode-3.0";
  if (/Unicode, Inc\./.test(t) && /Data Files/.test(t)) return "Unicode-DFS-2016";
  if (/unicode\.org\/copyright\.html/i.test(t) && /Data Files/.test(t)) return "Unicode-DFS-2015";
  if (/GNU LESSER GENERAL PUBLIC LICENSE Version 2\.1/i.test(t)) return "LGPL-2.1";
  if (/Copying and distribution of this file, with or without modification,[\s%]+are permitted in any medium without royalty/i.test(t)) return "FSFAP";
  if (/Redistribution and use in source and binary forms/i.test(t) && /Creative Commons,? Attribution 3\.0/i.test(t)) return "BSD-3-Clause OR CC-BY-3.0";
  if (/This is free and unencumbered software released into the public domain/i.test(t)) return "Unlicense";
  if (/Permission to use, copy, modify, and\/or distribute this software for any purpose with or without fee/i.test(t)) return "0BSD";
  if (/This software is provided 'as-is'/i.test(t) && /altered source versions must be plainly marked/i.test(t)) return "Zlib";
  if (/Mozilla Public License,? (Version|v\.) ?2\.0/i.test(t)) return "MPL-2.0";
  if (/Redistribution and use in source and binary forms/i.test(t)) {
    return /Neither the name|endorse or promote/i.test(t) ? "BSD-3-Clause" : "BSD-2-Clause";
  }
  if (/Permission is hereby granted, free of charge/i.test(t)) return "MIT";
  if (/Licensed under the Apache License|dual-licensed|^\s*MIT OR Apache-2\.0\s*$/i.test(t)) return "许可说明";
  return `其他（${file}）`;
}

/** @typedef {{id: string, kind: string, text: string, users: string[]}} Text */
/** @type {Map<string, Text>} */
const texts = new Map();

/** 登记一份全文，返回编号。@param {string} text @param {string} kind @param {string} user */
function addText(text, kind, user) {
  const key = textKey(text);
  let entry = texts.get(key);
  if (!entry) {
    entry = { id: `T${texts.size + 1}`, kind, text, users: [] };
    texts.set(key, entry);
  }
  if (!entry.users.includes(user)) entry.users.push(user);
  return entry.id;
}

// ---- 收集 ----

const base = tree(["-e", "normal"]);
const noMacro = tree(["-e", "normal,no-proc-macro"]);
const skia = tree(["-e", "normal", "-F", SKIA_FEATURE]);

const meta = JSON.parse(cargo(["metadata", "--format-version", "1", "--offline", "--locked", "--all-features"]));
const workspace = new Set(meta.workspace_members);
/** @type {Map<string, any>} */
const pkgs = new Map();
for (const p of meta.packages) pkgs.set(`${p.name}@${p.version}`, p);

const lock = readFileSync(join(ROOT, "Cargo.lock"), "utf8");
const lockSet = new Set([...lock.matchAll(/\[\[package\]\]\nname = "([^"]+)"\nversion = "([^"]+)"/g)].map((m) => `${m[1]}@${m[2]}`));

/**
 * @typedef {{name: string, version: string, spdx: string, origin: string, copyrights: string[],
 *   copyrightNote: string | null, files: {file: string, id: string, kind: string}[], fileNote: string | null}} Crate
 */

const vendorManifest = JSON.parse(readFileSync(join(ROOT, "third_party", "vendor.json"), "utf8"));

/**
 * 内置 crate 参与编译的源文件（vendor.json 的 `compiled`：文件或目录）开头注释里的版权行，取并集。
 * 只读每个文件的前 80 行（文件头声明所在），按文件路径排序，保证结果稳定。
 * @param {string} dir 内置目录名（third_party/ 下）
 * @param {(rel: string) => boolean} [keep] 只取满足条件的文件
 * @returns {string[]}
 */
function compiledHeaderCopyrights(dir, keep = () => true) {
  const entry = vendorManifest.crates.find((/** @type {any} */ c) => c.dir === dir);
  if (!entry) return [];
  const base = join(ROOT, "third_party", dir);
  /** @type {string[]} */
  const files = [];
  const walk = (/** @type {string} */ rel) => {
    const abs = join(base, rel);
    if (!existsSync(abs)) throw new Error(`vendor.json 的 compiled 条目不存在：third_party/${dir}/${rel}`);
    if (statSync(abs).isDirectory()) for (const n of readdirSync(abs)) walk(`${rel}/${n}`);
    else if (/\.(rs|c|h)$/.test(rel) && keep(rel)) files.push(rel);
  };
  for (const rel of entry.compiled) walk(rel);
  const out = [];
  // 按 UTF-16 码元序排序（与区域设置无关，输出在各机器上一致）。
  for (const rel of files.sort((a, b) => (a < b ? -1 : a > b ? 1 : 0))) {
    const head = readText(join(base, rel)).split("\n").slice(0, 80).join("\n");
    out.push(...copyrightLines(head));
  }
  return [...new Set(out)];
}

/** @param {{name: string, version: string, local: string | null, spdx: string}} t @returns {Crate} */
function collect(t) {
  const key = `${t.name}@${t.version}`;
  const pkg = pkgs.get(key);
  if (!pkg) throw new Error(`cargo metadata 里找不到 ${key}`);
  if (!lockSet.has(key)) throw new Error(`Cargo.lock 里找不到 ${key}`);
  const dir = dirname(pkg.manifest_path);
  const label = `${t.name} ${t.version}`;
  const isVendored = pkg.source === null;
  const origin = isVendored
    ? `内置于 ${relative(ROOT, dir).replace(/\\/g, "/")}/（经 [patch.crates-io] 替换 crates.io 原包，本仓补丁见该目录 PATCHES.md）`
    : "crates.io";
  const files = [];
  const copyrights = [];
  for (const f of readdirSync(dir).sort()) {
    const p = join(dir, f);
    if (!LICENSE_FILE.test(f) || !statSync(p).isFile()) continue;
    const text = readText(p);
    if (!text) continue;
    copyrights.push(...copyrightLines(text));
    const kind = classify(text, f);
    files.push({ file: f, id: addText(text, kind, label), kind });
  }
  let fileNote = null;
  if (files.length === 0) {
    const spdx = pkg.license ?? t.spdx;
    // 按 SPDX 表达式解析（AND 的每一项都要附全文，OR 里选一个都有内嵌文本的方案）。
    const chosen = chooseSpdx(spdx, (id) => id in EMBEDDED_SPDX);
    if (!chosen) throw new Error(`${key} 缺许可证文件，许可 ${spdx} 没有一个方案的每个许可证都有内嵌标准文本`);
    for (const id of chosen) {
      files.push({ file: `SPDX ${id} 标准文本`, id: addText(EMBEDDED_SPDX[id], id, label), kind: id });
    }
    const multi = spdxAlternatives(spdx).length > 1;
    fileNote = `crate 包内没有许可证文件，按 Cargo.toml 的 license = "${spdx}" 采用 SPDX ${chosen.join(" 与 ")} 标准文本`
      + (multi ? `（多选一许可，此处选 ${chosen.join(" AND ")}）` : "");
  }
  // 内置 crate：许可证文件之外，再并入编译源码文件头的版权行（例如 QuickJS 各源文件的作者）。
  if (isVendored) copyrights.push(...compiledHeaderCopyrights(relative(join(ROOT, "third_party"), dir).replaceAll("\\", "/")));
  let copyrightNote = null;
  let uniq = [...new Set(copyrights)];
  // 只有年份、没有持有人的版权行（如「Copyright (c) 2016--2023」）不算数。
  const holderless = uniq.every((l) => !/[a-z]{2,}/i.test(l.replace(/copyright|all rights reserved/gi, "")));
  if (uniq.length === 0 || holderless) {
    const authors = (pkg.authors ?? []).map((/** @type {string} */ a) => a.replace(/\s*<[^>]*>/, "").trim()).filter(Boolean);
    const who = authors.length ? authors.join(", ") : `the ${t.name} authors（${pkg.repository ?? "crates.io"}）`;
    uniq.push(`Copyright (c) ${who}`);
    copyrightNote = uniq.length === 1
      ? `许可证文件未含版权行，按 Cargo.toml ${authors.length ? "authors" : "repository"} 填写`
      : `许可证文件的版权行未写持有人，另按 Cargo.toml ${authors.length ? "authors" : "repository"} 补充`;
  }
  return { name: t.name, version: t.version, spdx: pkg.license ?? t.spdx, origin, copyrights: uniq, copyrightNote, files, fileNote };
}

const sortKeys = (/** @type {Iterable<string>} */ keys) =>
  [...keys].sort((a, b) => a.localeCompare(b, "en", { numeric: true }));

/** @type {{title: string, intro: string, crates: Crate[]}[]} */
const sections = [];
const isThirdParty = (/** @type {string} */ k, /** @type {any} */ t) => !workspace.has(pkgs.get(k)?.id) && !(t.local && !pkgs.get(k)?.manifest_path.includes("third_party"));
const linked = sortKeys([...base.keys()].filter((k) => noMacro.has(k) && isThirdParty(k, base.get(k))));
const buildOnly = sortKeys([...base.keys()].filter((k) => !noMacro.has(k) && isThirdParty(k, base.get(k))));
const skiaOnly = sortKeys([...skia.keys()].filter((k) => !base.has(k) && isThirdParty(k, skia.get(k))));

sections.push({
  title: "1. 链接进引擎二进制的 crate（默认 features）",
  intro: `cargo tree -e normal,no-proc-macro -p ${ENGINE} --target all`,
  crates: linked.map((k) => collect(base.get(k))),
});
sections.push({
  title: "2. 仅编译期运行的 crate（过程宏及其独占依赖）",
  intro: "不链接进二进制，但其生成的代码会进入二进制，出于完整性列出",
  crates: buildOnly.map((k) => collect(base.get(k))),
});
sections.push({
  title: `3. 启用 feature \`${SKIA_FEATURE}\`（仅 Windows）时额外链接的 crate`,
  intro: `cargo tree -e normal -p ${ENGINE} --target all -F ${SKIA_FEATURE} 与默认清单之差`,
  crates: skiaOnly.map((k) => collect(skia.get(k))),
});

// 内置代码里的额外声明（crate 清单之外）
const quickjsDir = join(ROOT, "third_party", "rquickjs-sys", "quickjs");
const quickjsText = readText(join(quickjsDir, "LICENSE"));
const extras = [
  {
    name: "QuickJS-ng（third_party/rquickjs-sys/quickjs/，编译进 rquickjs-sys）",
    spdx: "MIT",
    copyrights: [...new Set([...copyrightLines(quickjsText), ...compiledHeaderCopyrights("rquickjs-sys", (rel) => rel.startsWith("quickjs/"))])],
    note: "全文取自 third_party/rquickjs-sys/quickjs/LICENSE；版权行另并入 vendor.json 所列编译源文件的文件头",
    id: addText(quickjsText, "MIT", "QuickJS-ng"),
  },
  {
    name: "V8 数学函数移植（V8 提交 b601a2347f005e8bfadd32f285df97ffba5cf1bd：third_party/rquickjs-sys/src/det_math.rs 的 acosh / asinh / atanh / cosh / sinh 移植自 src/base/ieee754.cc；quickjs/quickjs.c 的 js_math_hypot 移植自 src/builtins/math.tq）",
    spdx: "BSD-3-Clause",
    copyrights: [
      "Copyright 2014, the V8 project authors. All rights reserved.",
      "Copyright 2016 the V8 project authors. All rights reserved.",
      "Copyright 2019 the V8 project authors. All rights reserved.",
    ],
    note: "V8 LICENSE 中 BSD-3-Clause 段原文；ieee754.cc 的 fdlibm 部分同时适用下方 Sun fdlibm（SunSoft）声明",
    id: addText(V8_LICENSE, "BSD-3-Clause", "V8"),
  },
  {
    name: "Sun fdlibm（V8 src/base/ieee754.cc 中的 fdlibm 代码，经上条移植进 det_math.rs）",
    spdx: "LicenseRef-Sun-fdlibm（SunSoft 声明）",
    copyrights: ["Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved."],
    note: "V8 ieee754.cc 头部的 fdlibm 原声明",
    id: addText(SUN_FDLIBM_SUNSOFT, "Sun-fdlibm", "Sun fdlibm（V8 ieee754.cc）"),
  },
  {
    name: "Sun fdlibm（third_party/rquickjs-sys/src/glibc_tanh.rs：glibc 2.43 的 fdlibm s_tanh.c / s_expm1.c，s_expm1.c 含 Naohiko Shimizu/Tokai University 1997 年的修改）",
    spdx: "LicenseRef-Sun-fdlibm（SunPro 声明）",
    copyrights: ["Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.", "Modified by Naohiko Shimizu/Tokai University, Japan 1997/08/25, for performance improvement on pipelined processors."],
    note: "glibc s_tanh.c / s_expm1.c 头部的 fdlibm 原声明",
    id: addText(SUN_FDLIBM, "Sun-fdlibm", "Sun fdlibm（glibc s_tanh.c / s_expm1.c）"),
  },
  {
    name: "Skia 模糊核与颜色空间转换移植（Skia chrome/m158 提交 70d936b61657a20bd03fe696c77e463d37eedb7d：crates/fl_blur 移植 src/core/SkBlurEngine.cpp、SkMaskBlurFilter.cpp、SkGaussFilter.cpp、SkBlurMask.cpp；third_party/resvg/src/filter/skia_color.rs 移植 src/opts/SkRasterPipeline_opts.h 与 modules/skcms/skcms.cc）",
    spdx: "BSD-3-Clause",
    copyrights: [
      "Copyright (c) 2011 Google Inc. All rights reserved.",
      "Copyright 2006 The Android Open Source Project",
      "Copyright 2017 Google LLC",
      "Copyright 2018 Google Inc.",
      "Copyright 2018 Google LLC",
      "Copyright 2024 Google LLC",
    ],
    note: "全文取自 crates/fl_blur/LICENSE-SKIA（Skia 上游 LICENSE 原文）",
    id: addText(readText(join(ROOT, "crates", "fl_blur", "LICENSE-SKIA")), "BSD-3-Clause", "Skia（fl_blur 与 resvg 补丁 P4 的移植代码）"),
  },
  {
    name: "Skia 路径光栅化与绘制移植（Chrome 158 DEPS 钉的 Skia 提交 3279352fdf1fbbd01a6dd024a52d3f178a6d5f07：crates/fl_aaa 移植 src/core/SkScan_AAAPath.cpp、SkScan_AntiPath.cpp、SkScan_Path.cpp、SkScan_Antihair.cpp、SkScan_Hairline.cpp、SkAnalyticEdge.cpp、SkEdgeBuilder.cpp、SkEdgeClipper.cpp、SkLineClipper.cpp、SkBlitter.cpp、SkBlitter_ARGB32.cpp、SkRasterClip.cpp、SkAAClip.cpp、SkDraw.cpp、SkStroke.cpp、SkGeometry.cpp、SkRRect.cpp、SkContourMeasure.cpp 与 src/utils/SkDashPath.cpp，内置 tiny-skia 经补丁 P3、P4 调用；crates/fl_engine 移植 src/core/SkBitmapProcState.cpp、SkMipmap.cpp、SkBitmapDevice.cpp、SkDraw.cpp、SkPixmap.cpp、SkCanvas.cpp、SkBlitRow_D32.cpp、SkColorData.h、SkSwizzlePriv.h、SkFDot6.h、SkGeometry.cpp、SkContourMeasure.cpp、src/opts/SkRasterPipeline_opts.h、SkBlitRow_opts.h、src/shaders/gradients/SkGradientBaseShader.cpp、src/shaders/SkPictureShader.cpp、src/ports/SkTypeface_fontations.cpp 与 modules/skcms/skcms.cc）",
    spdx: "BSD-3-Clause",
    copyrights: [
      "Copyright 2006 The Android Open Source Project",
      "Copyright 2008 The Android Open Source Project",
      "Copyright 2009 The Android Open Source Project",
      "Copyright 2010 Google Inc.",
      "Copyright 2011 Google Inc.",
      "Copyright 2011 The Android Open Source Project",
      "Copyright 2012 Google Inc.",
      "Copyright 2014 Google Inc.",
      "Copyright 2013 Google Inc.",
      "Copyright 2014 Google Inc.",
      "Copyright 2015 Google Inc.",
      "Copyright 2016 Google Inc.",
      "Copyright 2016 The Android Open Source Project",
      "Copyright 2018 Google Inc.",
      "Copyright 2018 Google LLC",
      "Copyright 2022 Google LLC",
      "Copyright 2023 Google LLC",
    ],
    note: "全文取自 crates/fl_aaa/LICENSE-SKIA 与 crates/fl_engine/LICENSE-SKIA（同一份 Skia 上游 LICENSE 原文）",
    id: addText(readText(join(ROOT, "crates", "fl_aaa", "LICENSE-SKIA")), "BSD-3-Clause", "Skia（fl_aaa 的移植代码）"),
  },
  {
    name: "Chromium / Blink 移植（Chromium 分支 refs/branch-heads/8127，即 Chrome 158：crates/fl_engine 移植或逐项对照实现 ui/gfx/color_conversions.cc、ui/gfx/color_utils.cc、ui/gfx/geometry/cubic_bezier.cc、ui/gfx/geometry/line_f.h、skia/ext/skcms_ext.cc、cc/paint/paint_flags.cc、cc/paint/paint_op.cc、cc/paint/paint_op_buffer.cc、cc/paint/path_effect.cc、cc/tiles/mipmap_util.cc、cc/tiles/software_image_decode_cache.cc、cc/tiles/software_image_decode_cache_utils.cc，以及 third_party/blink/renderer/ 下 core/css/properties/css_color_function_parser.cc、core/css/properties/css_parsing_utils.cc、core/css/style_color.cc、core/css/css_color_mix_value.cc、core/paint/box_painter_base.cc、core/paint/box_decoration_data.cc、core/paint/box_border_painter.cc、core/paint/rounded_inner_rect_clipper.cc、core/paint/contoured_border_geometry.cc、core/style/border_edge.cc、core/layout/geometry/physical_rect.h；文件头另有声明的 platform/graphics/color.cc、platform/graphics/graphics_context.cc、platform/graphics/gradient.cc、platform/graphics/styled_stroke_data.cc、platform/geometry/float_rounded_rect.cc、platform/geometry/layout_unit.h、core/css/css_gradient_value.cc、core/css/resolver/style_builder_converter.cc、core/html/parser/html_srcset_parser.cc 见下一条）",
    spdx: "BSD-3-Clause",
    copyrights: [
      "Copyright 2015 The Chromium Authors（Chromium LICENSE）",
      "Copyright 2012 The Chromium Authors",
      "Copyright 2014 The Chromium Authors",
      "Copyright 2015 The Chromium Authors",
      "Copyright 2016 The Chromium Authors",
      "Copyright 2017 The Chromium Authors",
      "Copyright 2018 The Chromium Authors",
      "Copyright 2020 The Chromium Authors",
      "Copyright 2022 The Chromium Authors",
      "Copyright 2023 The Chromium Authors",
      "Copyright 2024 The Chromium Authors",
      "Copyright 2025 The Chromium Authors",
    ],
    note: "全文取自 crates/fl_engine/LICENSE-CHROMIUM（Chromium 分支 8127 的 LICENSE 原文，去掉注释符号）",
    id: addText(readText(join(ROOT, "crates", ENGINE, "LICENSE-CHROMIUM")), "BSD-3-Clause", "Chromium（fl_engine 的移植代码）"),
  },
  {
    name: "Blink 中文件头另有声明的上游文件（Chromium 分支 refs/branch-heads/8127，经上条移植进 crates/fl_engine）",
    spdx: "BSD-2-Clause（Apple、Adobe 声明）与 BSD-3-Clause（Google 声明），逐文件见全文",
    copyrights: [
      "platform/graphics/color.cc：Copyright (C) 2003, 2004, 2005, 2006, 2008 Apple Inc. All rights reserved.",
      "platform/graphics/graphics_context.cc：Copyright (C) 2003, 2004, 2005, 2006, 2009 Apple Inc. All rights reserved.；Copyright (C) 2013 Google Inc. All rights reserved.",
      "platform/graphics/gradient.cc：Copyright (C) 2006, 2007, 2008, 2010 Apple Inc. All rights reserved.；Copyright (C) 2007 Alp Toker <alp@atoker.com>；Copyright (C) 2013 Google Inc. All rights reserved.",
      "core/css/css_gradient_value.cc：Copyright (C) 2008 Apple Inc. All rights reserved.；Copyright (C) 2015 Google Inc. All rights reserved.",
      "core/html/parser/html_srcset_parser.cc：Copyright (C) 2013 Apple Inc. All rights reserved.；Copyright (C) 2013 Google Inc. All rights reserved.",
      "platform/geometry/float_rounded_rect.cc：Copyright (C) 2013 Adobe Systems Incorporated. All rights reserved.",
      "platform/geometry/layout_unit.h：Copyright (c) 2012, Google Inc. All rights reserved.",
      "core/css/resolver/style_builder_converter.cc：Copyright (C) 2013 Google Inc. All rights reserved.",
      "platform/graphics/styled_stroke_data.cc：Copyright (C) 2013 Google Inc. All rights reserved.",
    ],
    note: "逐文件照录的文件头声明，取自 crates/fl_engine/LICENSE-BLINK-FILE-HEADERS",
    id: addText(readText(join(ROOT, "crates", ENGINE, "LICENSE-BLINK-FILE-HEADERS")), "BSD-2-Clause / BSD-3-Clause（逐文件）", "Blink 文件头声明（fl_engine 的移植代码）"),
  },
  {
    name: "Arm optimized-routines 单精度数学函数移植（https://github.com/ARM-software/optimized-routines 提交 38b7e2becbc24c8818186f66497bbe3578e8162c：crates/fl_blur/src/glibc_mathf.rs 的 powf / sinf / cosf / expf / log2f 移植自 math/scalar/ha/powf.c、powf_log2_data.c、exp2f_data.c、expf.c、log2f.c、log2f_data.c、sinf.c、cosf.c，math/scalar/sincosf.h、sincosf_data.c 与 math/powf_common.h、math/math_config.h）",
    spdx: "MIT OR Apache-2.0 WITH LLVM-exception（按 MIT 使用）",
    copyrights: [
      "Copyright (c) 2017-2026, Arm Limited.",
      "Copyright (c) 2018-2026, Arm Limited.",
      "Copyright (c) 1999-2022, Arm Limited.",
    ],
    note: "全文取自 crates/fl_blur/LICENSE-ARM-OPTIMIZED-ROUTINES（上游同一提交的 LICENSE 原文，含 MIT 与 Apache-2.0 WITH LLVM-exception 两段）",
    id: addText(readText(join(ROOT, "crates", "fl_blur", "LICENSE-ARM-OPTIMIZED-ROUTINES")), "MIT OR Apache-2.0 WITH LLVM-exception", "Arm optimized-routines（fl_blur glibc_mathf 的移植代码）"),
  },
  {
    name: "libjpeg-turbo 解码移植（Chromium 分支 8127 的 DEPS 钉的 chromium/deps/libjpeg_turbo 提交 640f254ad0fa03f6b1f29f89b7dd9366f2f6e533：crates/fl_engine/src/image_decode.rs 移植 src/jidctint.c、jdsample.c、jdcolor.c、jdmaster.c；crates/fl_engine/src/image_jpeg_progressive.rs 移植 src/jdphuff.c、jdinput.c、jdcoefct.c）。This software is based in part on the work of the Independent JPEG Group.",
    spdx: "IJG",
    copyrights: [
      "jidctint.c：Copyright (C) 1991-1998, Thomas G. Lane.；Modification developed 2002-2018 by Guido Vollbeding.；libjpeg-turbo Modifications: Copyright (C) 2015, 2020, 2022, D. R. Commander.",
      "jdsample.c：Copyright (C) 1991-1996, Thomas G. Lane.；libjpeg-turbo Modifications: Copyright 2009 Pierre Ossman <ossman@cendio.se> for Cendio AB；Copyright (C) 2010, 2015-2016, 2022, 2024, D. R. Commander.；Copyright (C) 2014, MIPS Technologies, Inc., California.；Copyright (C) 2015, Google, Inc.；Copyright (C) 2019-2020, Arm Limited.",
      "jdcolor.c：Copyright (C) 1991-1997, Thomas G. Lane.；Modified 2011 by Guido Vollbeding.；libjpeg-turbo Modifications: Copyright 2009 Pierre Ossman <ossman@cendio.se> for Cendio AB；Copyright (C) 2009, 2011-2012, 2014-2015, 2022, 2024, D. R. Commander.；Copyright (C) 2013, Linaro Limited.",
      "jdmaster.c：Copyright (C) 1991-1997, Thomas G. Lane.；Modified 2002-2009 by Guido Vollbeding.；Lossless JPEG Modifications: Copyright (C) 1999, Ken Murchison.；libjpeg-turbo Modifications: Copyright (C) 2009-2011, 2016, 2019, 2022-2024, D. R. Commander.；Copyright (C) 2013, Linaro Limited.；Copyright (C) 2015, Google, Inc.",
      "jdphuff.c：Copyright (C) 1995-1997, Thomas G. Lane.；Lossless JPEG Modifications: Copyright (C) 1999, Ken Murchison.；libjpeg-turbo Modifications: Copyright (C) 2015-2016, 2018-2022, D. R. Commander.",
      "jdinput.c：Copyright (C) 1991-1997, Thomas G. Lane.；Lossless JPEG Modifications: Copyright (C) 1999, Ken Murchison.；libjpeg-turbo Modifications: Copyright (C) 2010, 2016, 2018, 2022, 2024, D. R. Commander.；Copyright (C) 2015, Google, Inc.",
      "jdcoefct.c：Copyright (C) 1994-1997, Thomas G. Lane.；libjpeg-turbo Modifications: Copyright 2009 Pierre Ossman <ossman@cendio.se> for Cendio AB；Copyright (C) 2010, 2015-2016, 2019-2020, 2022-2023, D. R. Commander.；Copyright (C) 2015, 2020, Google, Inc.",
    ],
    note: "全文取自 crates/fl_engine/LICENSE-IJG（上游同一提交的 README.ijg 原文，IJG 许可要求随源码附带）；移植是用 Rust 重写，对原文件的改动即上述逐文件对应",
    id: addText(readText(join(ROOT, "crates", ENGINE, "LICENSE-IJG")), "IJG", "libjpeg-turbo（fl_engine JPEG 解码的移植代码）"),
  },
  {
    name: "libwebp 解码移植（Chromium 分支 8127 的 DEPS 钉的 webm/libwebp 提交 68dd1c3040d500f56fe7ffb754b1813fb64b5887：crates/fl_engine/src/image_webp.rs 移植 src/demux/demux.c、src/dec/vp8_dec.c、tree_dec.c、quant_dec.c、frame_dec.c、vp8l_dec.c、alpha_dec.c，src/dsp/dec.c、upsampling.c、yuv.h、lossless.c、filters.c、alpha_processing.c 与 src/utils/huffman_utils.c）",
    spdx: "BSD-3-Clause",
    copyrights: [
      "Copyright (c) 2010, Google Inc. All rights reserved.",
      "Copyright 2010 Google Inc. All Rights Reserved.",
      "Copyright 2011 Google Inc. All Rights Reserved.",
      "Copyright 2012 Google Inc. All Rights Reserved.",
      "Copyright 2013 Google Inc. All Rights Reserved.",
    ],
    note: "全文取自 crates/fl_engine/LICENSE-LIBWEBP（上游同一提交的 COPYING 原文）",
    id: addText(readText(join(ROOT, "crates", ENGINE, "LICENSE-LIBWEBP")), "BSD-3-Clause", "libwebp（fl_engine WebP 解码的移植代码）"),
  },
  {
    name: "QuickJS-ng 日期串解析移植（crates/fl_script/src/dom_shim.js 的日期串解析移植自 QuickJS-ng 0.11 quickjs.c 的 js_Date_parse 及其时区缩写表）",
    spdx: "MIT",
    copyrights: copyrightLines(quickjsText),
    note: "全文取自 third_party/rquickjs-sys/quickjs/LICENSE（与上文 QuickJS-ng 条目同一份）",
    id: addText(quickjsText, "MIT", "QuickJS-ng（fl_script dom_shim.js 的移植代码）"),
  },
  {
    name: "WHATWG HTML Living Standard §15 Rendering 的建议样式（https://html.spec.whatwg.org/multipage/rendering.html：crates/fl_engine/src/style.rs 的 UA_STYLESHEET 以其列表、表格、表单控件与 select 等规则为底，crates/fl_engine/src/quirks_sheet.rs 按其 quirks 模式规则实现）",
    spdx: "CC-BY-4.0（规范文本）；并入源代码的部分按 WHATWG 声明改用 BSD-3-Clause",
    copyrights: ["Copyright © WHATWG (Apple, Google, Mozilla, Microsoft)."],
    note: "规范页脚声明：本作品以 Creative Commons Attribution 4.0 International License（https://creativecommons.org/licenses/by/4.0/）发布，并入源代码的部分改按 BSD 3-Clause License；此处附 BSD-3-Clause 全文，署名行取规范页脚",
    id: addText(
      SPDX_BSD3.replace("Copyright (c) <year> <owner>.", "Copyright © WHATWG (Apple, Google, Mozilla, Microsoft)."),
      "BSD-3-Clause",
      "WHATWG HTML 规范（fl_engine UA 样式表）",
    ),
  },
];

const skiaNote = addText(
  SPDX_BSD3.replace("Copyright (c) <year> <owner>.", "Copyright (c) 2011 Google Inc. All rights reserved."),
  "BSD-3-Clause",
  "Skia（windows-skia 预编译库）",
);

// 数据文件：每个目录的 LICENSE，以及按文件分许可的 LICENSE.<后缀>（如断字词典各语言一份）。
// 目录里有 FEATURE 文件时，其内容是编入该数据所需的 cargo feature（默认不编入）。
const dataRoot = join(ROOT, "crates", ENGINE, "data");
const dataEntries = [];
for (const d of readdirSync(dataRoot).sort()) {
  const dir = join(dataRoot, d);
  const featureFile = join(dir, "FEATURE");
  const feature = existsSync(featureFile) ? readText(featureFile).trim() : null;
  const licenses = readdirSync(dir).filter((f) => /^LICENSE(\.[A-Za-z0-9-]+)?$/.test(f)).sort();
  for (const f of licenses) {
    const text = readText(join(dir, f));
    const label = `crates/${ENGINE}/data/${d}${f === "LICENSE" ? "" : `/${f}`}`;
    dataEntries.push({ label, file: f, feature, copyrights: copyrightLines(text), id: addText(text, classify(text, f), label) });
  }
}

// ---- 校验 ----

const all = sections.flatMap((s) => s.crates);
const problems = [];
for (const c of all) {
  if (c.copyrights.length === 0) problems.push(`${c.name} ${c.version}：没有版权行`);
  if (c.files.length === 0) problems.push(`${c.name} ${c.version}：没有许可证全文`);
}
for (const e of [...extras, ...dataEntries]) if (e.copyrights.length === 0) problems.push(`${e.name ?? e.label}：没有版权行`);
if (problems.length) {
  console.error(problems.join("\n"));
  process.exit(1);
}

// ---- 输出 ----

const L = [];
const rule = "=".repeat(78);
L.push("THIRD_PARTY_NOTICES — fushi-layout");
L.push("");
L.push("本文件由 tools/third_party_notices.mjs 从 Cargo.lock 与本地 cargo 缓存生成，请勿手改；");
L.push("依赖变动后运行 `node tools/third_party_notices.mjs` 重新生成。");
L.push("");
L.push("fushi-layout 本身（fl_engine、fl_script、fl_tree 等 workspace crate）以 MPL-2.0 发布，见 LICENSE。");
L.push("下列第三方组件各自保留原许可。多许可（A OR B）的 crate 列出其包内全部许可证文件，");
L.push("使用者可按其中任一许可使用。相同的许可证全文在文末附录只列一次，以 [T编号] 引用；");
L.push("各 crate 的版权行逐个保留在其条目下（附录全文里的版权行以占位符代替）。");
L.push("测试字体（OFL-1.1）不进二进制，不在此列。");
L.push("");

/** @param {Crate} c */
function crateBlock(c) {
  L.push(`--- ${c.name} ${c.version}`);
  L.push(`    许可（SPDX）：${c.spdx}`);
  L.push(`    来源：${c.origin}`);
  L.push(`    版权${c.copyrightNote ? `（${c.copyrightNote}）` : ""}：`);
  for (const line of c.copyrights) L.push(`      ${line}`);
  L.push(`    许可证全文：${c.files.map((f) => `[${f.id}] ${f.kind}（${f.file}）`).join("；")}`);
  if (c.fileNote) L.push(`    注：${c.fileNote}`);
  L.push("");
}

for (const s of sections) {
  L.push(rule);
  L.push(`${s.title} — 共 ${s.crates.length} 个`);
  L.push(`（${s.intro}）`);
  L.push(rule);
  L.push("");
  for (const c of s.crates) crateBlock(c);
  if (s.title.startsWith("3.")) {
    L.push("--- Skia（skia-bindings 下载的预编译静态库，非 crate）");
    L.push("    许可（SPDX）：BSD-3-Clause");
    L.push("    版权：");
    L.push("      Copyright (c) 2011 Google Inc. All rights reserved.");
    L.push(`    许可证全文：[${skiaNote}] BSD-3-Clause（SPDX 标准文本）`);
    L.push("    注：预编译包不在 cargo 缓存中，按 Skia 上游 LICENSE 的 BSD-3-Clause 与 SPDX 标准文本填写；");
    L.push("        skia-safe 默认 features（embed-icudtl、pdf）会把 ICU 数据（Unicode-3.0，见附录 Unicode 全文）");
    L.push("        及 Skia 自带的第三方库编入该静态库，分发 windows-skia 构建时需按所用预编译包的");
    L.push("        第三方许可再核对一次。");
    L.push("");
  }
}

L.push(rule);
L.push("4. 内置与移植代码中的额外声明（third_party/rquickjs-sys、crates/fl_blur、crates/fl_aaa、crates/fl_engine、third_party/resvg）");
L.push(rule);
L.push("");
for (const e of extras) {
  L.push(`--- ${e.name}`);
  L.push(`    许可：${e.spdx}`);
  L.push("    版权：");
  for (const line of e.copyrights) L.push(`      ${line}`);
  L.push(`    许可证全文：[${e.id}]（${e.note}）`);
  L.push("");
}

L.push(rule);
L.push(`5. 编入二进制的数据文件（crates/${ENGINE}/data/*，按各目录 LICENSE / LICENSE.*）`);
L.push(rule);
L.push("");
for (const d of dataEntries) {
  L.push(`--- ${d.label}`);
  if (d.feature) L.push(`    仅在启用 cargo feature \`${d.feature}\` 时编入（默认不编入）`);
  L.push(`    许可证全文：[${d.id}]（${d.file === "LICENSE" ? `${d.label}/LICENSE` : d.label} 原文）`);
  L.push("    版权：");
  for (const line of d.copyrights) L.push(`      ${line}`);
  L.push("");
}

L.push(rule);
L.push("附录：许可证全文");
L.push(rule);
for (const t of texts.values()) {
  L.push("");
  L.push(`[${t.id}] ${t.kind}`);
  L.push(`适用于：${t.users.join("、")}`);
  L.push("-".repeat(78));
  for (const line of t.text.split("\n")) {
    L.push(isCopyrightLine(line) ? line.replace(stripComment(line), "<版权行：见引用本文本的各条目>") : line);
  }
}
L.push("");

const output = L.join("\n");
const kinds = new Map();
for (const c of all) for (const f of c.files) kinds.set(f.kind, (kinds.get(f.kind) ?? 0) + 1);
const summary = `crate：${all.length}（链接 ${sections[0].crates.length}、仅编译期 ${sections[1].crates.length}、${SKIA_FEATURE} ${sections[2].crates.length}）；`
  + `全文 ${texts.size} 份；缺许可证文件：${all.filter((c) => c.fileNote).map((c) => c.name).join(", ") || "无"}`;

if (process.argv.includes("--check")) {
  const current = existsSync(OUT) ? readFileSync(OUT, "utf8") : "";
  if (current !== output) {
    console.error("THIRD_PARTY_NOTICES 已过期，运行 node tools/third_party_notices.mjs 重新生成");
    process.exit(1);
  }
  console.log(`THIRD_PARTY_NOTICES 与生成结果一致。${summary}`);
} else {
  writeFileSync(OUT, output, "utf8");
  console.log(`已写入 ${relative(ROOT, OUT)}。${summary}`);
  console.log(`各 crate 引用的许可证文件种类：${[...kinds].map(([k, v]) => `${k}×${v}`).join("，")}`);
}
