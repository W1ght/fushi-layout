//! `SkGaussFilter`：σ < 2 时的离散高斯核（Lindeberg 尺度空间：`gauss(n) = Iₙ(σ²) / e^{σ²}`），
//! 系数从中心向外截到首个不超过 1% 的项，再归一化。只算一侧，核关于中心对称。
//!
//! 运算顺序与 Skia 的 C++ 源码逐项相同（f64，`exp` 走 libm），保证同一 σ 得到同一组系数。

/// `SkGaussFilter::kGaussArrayMax`。
pub(crate) const GAUSS_ARRAY_MAX: usize = 6;

/// 系数小于这个值时不再外扩（规范允许 3%，Skia 用 1%）。
const GOOD_ENOUGH: f64 = 1.0 / 100.0;

/// 第一类修正贝塞尔函数 I₀（Abramowitz–Stegun 9.6.10，0 ≤ σ < 2 时 3～10 项收敛）。
fn bessel_i0(t: f64) -> f64 {
    let t_squared_over_4 = t * t / 4.0;
    let mut sum = 1.0;
    let mut factor = 1.0;
    let mut k: i32 = 1;
    while factor > 1.0 / 1_000_000.0 {
        factor *= t_squared_over_4 / f64::from(k * k);
        sum += factor;
        k += 1;
    }
    sum
}

/// 第一类修正贝塞尔函数 I₁。
fn bessel_i1(t: f64) -> f64 {
    let t_squared_over_4 = t * t / 4.0;
    let mut sum = t / 2.0;
    let mut factor = sum;
    let mut k: i32 = 1;
    while factor > 1.0 / 1_000_000.0 {
        factor *= t_squared_over_4 / f64::from(k * (k + 1));
        sum += factor;
        k += 1;
    }
    sum
}

/// 归一化：从小到大累加求和，各项除以和，余下的误差全部补到中心项上。
fn normalize(n: usize, gauss: &mut [f64; GAUSS_ARRAY_MAX]) {
    let mut sum = 0.0;
    for g in gauss[1..n].iter().rev() {
        sum += 2.0 * g;
    }
    sum += gauss[0];
    for g in gauss.iter_mut().take(n) {
        *g /= sum;
    }
    sum = 0.0;
    for g in gauss[1..n].iter().rev() {
        sum += 2.0 * g;
    }
    gauss[0] = 1.0 - sum;
}

/// `calculate_bessel_factors`：返回系数个数 n（半径为 n - 1）。
fn bessel_factors(sigma: f64, gauss: &mut [f64; GAUSS_ARRAY_MAX]) -> usize {
    let var = sigma * sigma;
    let d = libm::exp(var);
    let mut b = [0.0f64; GAUSS_ARRAY_MAX];
    b[0] = bessel_i0(var);
    b[1] = bessel_i1(var);
    gauss[0] = b[0] / d;
    gauss[1] = b[1] / d;
    // Numerical Recipes 第 3 版式 6.5.16 的递推：b[n+1] = -(2n/var)·b[n] + b[n-1]。
    let mut n = 1;
    while gauss[n] > GOOD_ENOUGH && n + 1 < GAUSS_ARRAY_MAX {
        b[n + 1] = -(f64::from(2 * n as i32) / var) * b[n] + b[n - 1];
        gauss[n + 1] = b[n + 1] / d;
        n += 1;
    }
    normalize(n, gauss);
    n
}

/// σ（0.01 ≤ σ < 2）的高斯核：半径与 0.16 定点系数（`small_blur` 的 `prepareGauss`：
/// `round(系数 · 65536)` 截成 u16）。下标 0 是中心。
pub(crate) fn factors(sigma: f64) -> (usize, [u16; GAUSS_ARRAY_MAX]) {
    let mut gauss = [0.0f64; GAUSS_ARRAY_MAX];
    let n = bessel_factors(sigma, &mut gauss);
    let mut out = [0u16; GAUSS_ARRAY_MAX];
    for (dst, &g) in out.iter_mut().zip(&gauss).take(n) {
        // static_cast<uint16_t>(double)：中心项只有在 n == 1 时才会等于 1（σ ≥ 1/3 时不出现）。
        *dst = libm::round(g * 65536.0) as u16;
    }
    (n - 1, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radius_grows_with_sigma_and_stays_within_four() {
        let mut last = 0;
        for i in 0..60 {
            let sigma = 1.0 / 3.0 + f64::from(i) * (2.0 - 1.0 / 3.0) / 60.0;
            let (radius, g) = factors(sigma);
            assert!((1..=4).contains(&radius), "σ={sigma} 半径 {radius}");
            assert!(radius >= last);
            last = radius;
            // 中心项最大，向外递减。
            assert!(
                g[..=radius].windows(2).all(|w| w[0] >= w[1]),
                "σ={sigma}：{g:?}"
            );
        }
    }

    #[test]
    fn coefficients_sum_to_one() {
        for sigma in [0.4, 0.75, 1.0, 1.5, 1.99] {
            let mut gauss = [0.0; GAUSS_ARRAY_MAX];
            let n = bessel_factors(sigma, &mut gauss);
            let total: f64 = gauss[0] + gauss[1..n].iter().map(|g| 2.0 * g).sum::<f64>();
            assert!((total - 1.0).abs() < 1e-12, "σ={sigma} 和为 {total}");
        }
    }
}
