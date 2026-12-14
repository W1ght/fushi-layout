// Copyright 2006 The Android Open Source Project
// Copyright 2020 Yevhenii Reizner
//
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

// fushi-layout 补丁 P3（PATCHES.md）：抗锯齿路径填充不再用 4×4 超采样扫描器（旧 Skia 的
// `SkScan_AntiPath.cpp` 的 `SuperBlitter`），改由工作区 crate `fl_aaa` 逐位移植的 Chromium 158 Skia
// 解析式抗锯齿扫描器（`SkScan::AntiFillPath` → `SkScan::AAAFillPath`）求覆盖率，覆盖率经下面的
// 适配器按 Skia 的调用序列送进 tiny-skia 的真实 blitter（`RasterPipelineBlitter`，着色与混合不变）。

use core::convert::TryFrom;
use core::num::NonZeroU16;

use crate::{FillRule, LengthU32, Path, Transform};

use crate::alpha_runs::AlphaRun;
use crate::blitter::Blitter;
use crate::color::AlphaU8;
use crate::geom::ScreenIntRect;

pub fn fill_path(
    path: &Path,
    fill_rule: FillRule,
    clip: &ScreenIntRect,
    blitter: &mut dyn Blitter,
) {
    // `path` 已在设备坐标里（调用方先做了变换与分块平移），这里按单位矩阵交给 `skcpu::Draw::drawPath`；
    // 设备包围盒、凸性与 32767 的裁剪上限由扫描器按 Skia 处理。
    let (Ok(r), Ok(b)) = (i32::try_from(clip.right()), i32::try_from(clip.bottom())) else {
        return;
    };
    let (Ok(l), Ok(t)) = (i32::try_from(clip.left()), i32::try_from(clip.top())) else {
        return;
    };
    let clip = fl_aaa::IRect { l, t, r, b };
    let mut sink = SinkAdapter { blitter };
    fl_aaa::fill_path_with_sink(
        path,
        Transform::identity(),
        fill_rule == FillRule::EvenOdd,
        clip,
        &mut sink,
    );
}

/// 把 `fl_aaa` 扫描器的 `SkBlitter` 调用转给 tiny-skia 的 blitter。只覆写真实
/// `SkRasterPipelineBlitter` 覆写的接口；`blitAntiH2` / `blitAntiV2` / `blitAntiRect` 用 `fl_aaa::Sink`
/// 的默认实现（与 `SkBlitter` 的默认实现相同，落到下面的 `blit_anti_h` / `blit_v` / `blit_rect`）。
struct SinkAdapter<'a> {
    blitter: &'a mut dyn Blitter,
}

impl SinkAdapter<'_> {
    fn length(n: i32) -> Option<LengthU32> {
        u32::try_from(n).ok().and_then(LengthU32::new)
    }
}

impl fl_aaa::Sink for SinkAdapter<'_> {
    fn blit_h(&mut self, x: i32, y: i32, width: i32) {
        if let (Ok(x), Ok(y), Some(w)) = (u32::try_from(x), u32::try_from(y), Self::length(width)) {
            self.blitter.blit_h(x, y, w);
        }
    }

    /// `SkRasterPipelineBlitter::blitAntiH`：相邻同值像素并成一个游程（逐像素结果与游程划分无关）。
    fn blit_anti_h(&mut self, x: i32, y: i32, aa: &[u8]) {
        let (Ok(x), Ok(y)) = (u32::try_from(x), u32::try_from(y)) else {
            return;
        };
        if aa.is_empty() {
            return;
        }
        let mut alphas: alloc::vec::Vec<AlphaU8> = alloc::vec![0; aa.len() + 1];
        let mut runs: alloc::vec::Vec<AlphaRun> = alloc::vec![None; aa.len() + 1];
        let mut i = 0;
        while i < aa.len() {
            let a = aa[i];
            let mut n = 1;
            while i + n < aa.len() && aa[i + n] == a && n < usize::from(u16::MAX) {
                n += 1;
            }
            alphas[i] = a;
            runs[i] = u16::try_from(n).ok().and_then(NonZeroU16::new);
            i += n;
        }
        self.blitter.blit_anti_h(x, y, &mut alphas, &mut runs);
    }

    fn blit_v(&mut self, x: i32, y: i32, height: i32, alpha: u8) {
        if let (Ok(x), Ok(y), Some(h)) = (u32::try_from(x), u32::try_from(y), Self::length(height))
        {
            self.blitter.blit_v(x, y, h, alpha);
        }
    }

    fn blit_rect(&mut self, x: i32, y: i32, width: i32, height: i32) {
        let (Ok(x), Ok(y), Ok(w), Ok(h)) = (
            u32::try_from(x),
            u32::try_from(y),
            u32::try_from(width),
            u32::try_from(height),
        ) else {
            return;
        };
        if let Some(r) = ScreenIntRect::from_xywh(x, y, w, h) {
            self.blitter.blit_rect(&r);
        }
    }

    /// `SkRasterPipelineBlitter::blitMask`（A8 掩码）：每个像素按掩码值做 `lerp_u8` / `scale_u8`。
    /// tiny-skia 的掩码 blitter 只接受两像素的内联掩码，这里逐像素以高 1 的竖条（同一条
    /// `lerp_u8` 管线）写出；覆盖率为 0 的像素不变，跳过。
    fn blit_mask(&mut self, mask: &fl_aaa::MaskRef, clip: &fl_aaa::IRect) {
        for y in clip.t..clip.b {
            for x in clip.l..clip.r {
                let a = mask.get(x, y);
                if a != 0 {
                    self.blit_v(x, y, 1, a);
                }
            }
        }
    }
}
