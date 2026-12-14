//! 级联盒式滑窗：SkBlurEngine 的 `ThreeBoxApproxPass` / `TentPass` 与 SkMaskBlurFilter 的
//! `PlanGauss::Scan` 共用的累加结构。三者的窗口、缓冲长度与 border 完全相同，只有最后
//! 把累加和换算成 8 位的方式不同（见 [`Scale`]）。
//!
//! 每读入一个前沿值：`sum0 += 前沿; sum1 += sum0; sum2 += sum1`，按最高一级的和输出，
//! 再在本轮减去下一轮要离开各级窗口的尾部（尾部存在各级的环形缓冲里）。偶数窗口时
//! 第三级缓冲多一格，使合成核对称、中心不漂移。全部是 u32 回绕运算，与 Skia 一致。
use alloc::vec;
use alloc::vec::Vec;

/// 累加和到 8 位输出的换算。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scale {
    /// `skvx::ScaledDividerU32`（图像模糊）：最高一级的和预置 `half = (除数 + 1) >> 1`，
    /// 输出 `(和 · factor) >> 32`，`factor = round(2³² / 除数)`。结果按 `skvx::cast<uint8_t>` 截低 8 位。
    Divider { factor: u32, half: u32 },
    /// `PlanGauss::Scan::finalScale` / `A8Pass::finalScale`（蒙版模糊）：和从 0 开始，
    /// 输出 `(weight · 和 + 2³¹) >> 32`，`weight = round(2³² / 除数)`。
    Weight(u64),
}

impl Scale {
    /// `round(1.0 / divisor * 2³²)`：倒数先按 f64 取整，再乘 2 的整数次幂（精确）后四舍五入。
    fn factor(divisor: u32) -> u64 {
        libm::round(1.0 / f64::from(divisor) * 4_294_967_296.0) as u64
    }

    pub(crate) fn divider(divisor: u32) -> Self {
        Self::Divider {
            factor: Self::factor(divisor) as u32,
            half: (divisor + 1) >> 1,
        }
    }

    pub(crate) fn weight(divisor: u32) -> Self {
        Self::Weight(Self::factor(divisor))
    }

    fn initial(self) -> u32 {
        match self {
            Self::Divider { half, .. } => half,
            Self::Weight(_) => 0,
        }
    }

    fn apply(self, sum: u32) -> u8 {
        match self {
            Self::Divider { factor, .. } => ((u64::from(sum) * u64::from(factor)) >> 32) as u8,
            Self::Weight(weight) => {
                (weight.wrapping_mul(u64::from(sum)).wrapping_add(1 << 31) >> 32) as u8
            }
        }
    }
}

/// 一维级联盒式滤波的参数。
#[derive(Clone, Debug)]
pub(crate) struct Boxes {
    /// 各级环形缓冲的长度（不存窗口内最新的前沿值，所以比盒宽少一）。
    sizes: [usize; 3],
    levels: usize,
    /// 输出与输入的偏移：第 i 个输出取自读入第 i + border 个输入之后的累加和。
    pub(crate) border: usize,
    scale: Scale,
}

impl Boxes {
    /// 三次盒式（`ThreeBoxApproxPass` / `PlanGauss`）。`window` 至少为 2。
    ///
    /// border：奇数窗口 `3·((window-1)/2)`；偶数窗口前两级向两侧交错、第三级加宽一格，
    /// 为 `3·(window/2) - 1`。除数：奇数 `window³`，偶数 `window³ + window²`。
    pub(crate) fn three(window: usize, mask: bool) -> Self {
        let odd = window & 1 == 1;
        let border = if odd {
            3 * ((window - 1) / 2)
        } else {
            3 * (window / 2) - 1
        };
        let w = window as u32;
        let divisor = if odd { w * w * w } else { w * w * w + w * w };
        Self {
            sizes: [
                window - 1,
                window - 1,
                if odd { window - 1 } else { window },
            ],
            levels: 3,
            border,
            scale: if mask {
                Scale::weight(divisor)
            } else {
                Scale::divider(divisor)
            },
        }
    }

    /// 两次盒式（`TentPass`）：border 为 `window - 1`，除数 `window²`。
    pub(crate) fn tent(window: usize) -> Self {
        let w = window as u32;
        Self {
            sizes: [window - 1, window - 1, 0],
            levels: 2,
            border: window - 1,
            scale: Scale::divider(w * w),
        }
    }

    /// 一行（或一列）的模糊，`dst` 与 `src` 等长且逐格对齐；区域外按透明（0）补齐，
    /// 与 Skia `Pass::blur` 的 decal 语义相同：先读入 border 个输入不输出，越过末尾后
    /// 以 0 作前沿继续推出剩余的输出。`rings` 是可复用的环形缓冲。
    pub(crate) fn run(&self, src: &[u8], dst: &mut [u8], rings: &mut [Vec<u32>; 3]) {
        let n = src.len().min(dst.len());
        let levels = self.levels;
        let mut cursors = [0usize; 3];
        for (ring, &size) in rings.iter_mut().zip(&self.sizes).take(levels) {
            ring.clear();
            ring.resize(size, 0);
        }
        let mut sums = [0u32; 3];
        sums[levels - 1] = self.scale.initial();
        for j in 0..n + self.border {
            let lead = src.get(j).map_or(0, |&v| u32::from(v));
            sums[0] = sums[0].wrapping_add(lead);
            for s in 1..levels {
                sums[s] = sums[s].wrapping_add(sums[s - 1]);
            }
            if j >= self.border && j - self.border < n {
                dst[j - self.border] = self.scale.apply(sums[levels - 1]);
            }
            // 从最高一级往下：高一级的尾部是低一级尚未扣减的和。
            for s in (0..levels).rev() {
                let input = if s == 0 { lead } else { sums[s - 1] };
                let ring = &mut rings[s];
                let cursor = &mut cursors[s];
                sums[s] = sums[s].wrapping_sub(ring[*cursor]);
                ring[*cursor] = input;
                *cursor += 1;
                if *cursor == ring.len() {
                    *cursor = 0;
                }
            }
        }
    }
}

/// 新的一组环形缓冲。
pub(crate) fn rings() -> [Vec<u32>; 3] {
    [vec![], vec![], vec![]]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn impulse(boxes: &Boxes) -> Vec<u8> {
        let n = 2 * boxes.border + 1;
        let mut src = vec![0u8; n];
        src[boxes.border] = 255;
        let mut dst = vec![0u8; n];
        boxes.run(&src, &mut dst, &mut rings());
        dst
    }

    #[test]
    fn kernels_are_symmetric_and_preserve_full_coverage() {
        for window in 2..40 {
            for boxes in [
                Boxes::three(window, false),
                Boxes::three(window, true),
                Boxes::tent(window),
            ] {
                let dst = impulse(&boxes);
                assert!(
                    dst.iter().eq(dst.iter().rev()),
                    "窗口 {window} 不对称：{dst:?}"
                );
                let n = 4 * (2 * boxes.border + 1);
                let mut out = vec![0u8; n];
                boxes.run(&vec![255u8; n], &mut out, &mut rings());
                assert_eq!(out[n / 2], 255, "窗口 {window} 满幅输入未保持 255");
            }
        }
    }

    #[test]
    fn border_matches_skia() {
        assert_eq!(Boxes::three(7, false).border, 9);
        assert_eq!(Boxes::three(6, false).border, 8);
        assert_eq!(Boxes::tent(6).border, 5);
    }
}
