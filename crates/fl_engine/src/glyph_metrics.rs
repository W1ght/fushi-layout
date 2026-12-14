//! 字形前进宽度的字体后端模型。
//!
//! 同一锁定字体在不同平台的 Chromium 上，字形标称前进宽度并不相同：
//!
//! - Windows（DirectWrite）：设计单位按 `字号 / upem` 以单精度缩放，Blink 再截断为
//!   HarfBuzz 的 16.16 定点（见 `text::shape_script`）。
//! - Linux（FreeType，`--font-render-hinting=none`）：Skia `SkScalerContext_FreeType`
//!   在 `SkFontHinting::kNone` 下强制线性度量，以 `FT_Set_Char_Size` 请求 26.6 字号，
//!   前进宽度取 `FT_GlyphSlot::linearHoriAdvance`。这条链有两次定点舍入：
//!   1. `FT_Request_Metrics`：`x_scale = FT_DivFix(字号26.6, upem)`，16.16 四舍五入；
//!   2. `FT_Load_Glyph`：`linearHoriAdvance = FT_MulDiv(设计前进, x_scale, 64)`，四舍五入。
//!
//!   Skia 以 `SkFT_FixedToScalar` 转成浮点，`PreMatrixScale::kFull` 下剩余矩阵为单位阵，
//!   Blink `SkFontGetGlyphWidthForHarfBuzz` 再乘 65536 截断回 16.16，数值不再变化。
//!   例如 1000 upem 字体 12px：`x_scale = 50332`，前进 `786438 / 65536 ≈ 12.0000916`，
//!   盒宽按 LayoutUnit 上取整得到 12.015625；20px：`x_scale = 83886`，前进
//!   `1310719 / 65536 ≈ 19.9999847`，`1ch` 截断为 19.984375。
//!
//! 竖排前进不经过 FreeType：Blink 的 `HarfBuzzFace` 竖排回调读取
//! `OpenTypeVerticalData::AdvanceHeight`（`vmtx` × 字号 / upem 的单精度值），两个平台一致。
//! GPOS 字距、锚点偏移由 HarfBuzz 按自身的 16.16 字号缩放，也与字体后端无关。
//!
//! 后端的语义是「对齐哪个平台的 Chromium 生成的参考答案」，与引擎自身的编译平台无关：同一输入、
//! 同一选项在 Linux / Windows / macOS / Android 构建上产出逐字节相同的 L1 转储与显示列表。
//! 默认值固定为 FreeType（[`GlyphMetricsBackend::DEFAULT`]）：CI 权威参考端是 Linux Chrome，
//! Fushi 的主要宿主 Android WebView 也经 Skia 的 FreeType 后端取前进宽度。对照 Windows Chrome
//! 生成的参考答案时必须显式选 DirectWrite；macOS / iOS 的 CoreText 没有建模，两种模型都只是近似。
//!
//! 后端是线程内的环境设置。初值取环境变量 `FL_GLYPH_METRICS`（`directwrite` / `freetype`），
//! 未设置时取 [`GlyphMetricsBackend::DEFAULT`]；命令行 `--glyph-metrics` 与 [`with_backend`] 可以再覆盖。
//! 排版本身单线程，测试线程之间互不影响。

use std::cell::Cell;
use std::sync::OnceLock;

/// 生成参考答案的 Chromium 所用字形度量后端（按参考端平台选，不按引擎编译平台选）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphMetricsBackend {
    /// Windows DirectWrite：设计单位按单精度线性缩放。
    DirectWrite,
    /// Linux FreeType：26.6 字号、16.16 `x_scale` 与 `linearHoriAdvance` 的定点链。
    FreeType,
}

impl GlyphMetricsBackend {
    /// 未显式选择时的后端，不随编译目标变化。
    ///
    /// 取 FreeType：CI 权威参考端是 Linux Chrome；Android 上的 Chromium / WebView 与 Linux 一样经
    /// Skia 的 FreeType 后端取字形前进。对照 Windows Chrome 的参考答案时显式选 [`Self::DirectWrite`]。
    pub const DEFAULT: Self = Self::FreeType;

    /// 旧接口：曾按编译目标选择后端，导致同一输入在不同平台构建上排版不同。现在恒等于
    /// [`Self::DEFAULT`]。
    #[deprecated(note = "后端与编译平台无关，改用 GlyphMetricsBackend::DEFAULT")]
    pub const fn platform_default() -> Self {
        Self::DEFAULT
    }

    /// 解析命令行取值 `directwrite` / `freetype`。
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "directwrite" => Some(Self::DirectWrite),
            "freetype" => Some(Self::FreeType),
            _ => None,
        }
    }

    /// 命令行取值。
    pub const fn name(self) -> &'static str {
        match self {
            Self::DirectWrite => "directwrite",
            Self::FreeType => "freetype",
        }
    }
}

/// 新线程的初始后端：`FL_GLYPH_METRICS` 优先，未设置时取 [`GlyphMetricsBackend::DEFAULT`]。
/// 非法取值返回错误，避免静默按默认值对照；命令行入口据此报错并以非零码退出。
pub fn try_initial_backend() -> Result<GlyphMetricsBackend, String> {
    static INITIAL: OnceLock<Result<GlyphMetricsBackend, String>> = OnceLock::new();
    INITIAL
        .get_or_init(|| match std::env::var("FL_GLYPH_METRICS") {
            Ok(raw) => GlyphMetricsBackend::parse(&raw)
                .ok_or_else(|| format!("FL_GLYPH_METRICS 只接受 directwrite / freetype：{raw}")),
            Err(_) => Ok(GlyphMetricsBackend::DEFAULT),
        })
        .clone()
}

/// 同 [`try_initial_backend`]，供无法返回错误的库内线程初值使用：非法取值时 panic。
/// 命令行入口应先调用 [`try_initial_backend`] 报告错误。
pub fn initial_backend() -> GlyphMetricsBackend {
    try_initial_backend().unwrap_or_else(|msg| panic!("{msg}"))
}

thread_local! {
    static BACKEND: Cell<GlyphMetricsBackend> = Cell::new(initial_backend());
}

/// 当前线程的字形度量后端。
pub fn backend() -> GlyphMetricsBackend {
    BACKEND.with(Cell::get)
}

/// 设置当前线程的字形度量后端，返回原值。
pub fn set_backend(backend: GlyphMetricsBackend) -> GlyphMetricsBackend {
    BACKEND.with(|cell| cell.replace(backend))
}

/// 在指定后端下执行 `f`，结束后（含提前返回）恢复原后端。
pub fn with_backend<R>(backend: GlyphMetricsBackend, f: impl FnOnce() -> R) -> R {
    struct Restore(GlyphMetricsBackend);
    impl Drop for Restore {
        fn drop(&mut self) {
            set_backend(self.0);
        }
    }
    let _restore = Restore(set_backend(backend));
    f()
}

/// FreeType `FT_DivFix`：`(a << 16) / b`，商四舍五入，符号单独处理。
fn ft_div_fix(a: i64, b: i64) -> i64 {
    if b == 0 {
        return 0x7FFF_FFFF;
    }
    let sign = (a < 0) != (b < 0);
    let (a, b) = (a.abs(), b.abs());
    let q = ((a << 16) + (b >> 1)) / b;
    if sign {
        -q
    } else {
        q
    }
}

/// FreeType `FT_MulDiv`：`a * b / c`，四舍五入，符号单独处理。
fn ft_mul_div(a: i64, b: i64, c: i64) -> i64 {
    if c == 0 {
        return 0x7FFF_FFFF;
    }
    let sign = ((a < 0) != (b < 0)) != (c < 0);
    let (a, b, c) = (a.abs(), b.abs(), c.abs());
    let d = (a * b + (c >> 1)) / c;
    if sign {
        -d
    } else {
        d
    }
}

/// Skia 传给 `FT_Set_Char_Size` 的 26.6 字号：`SkScalarToFDot6` 是单精度乘 64 后
/// 向零截断（`src/core/SkFDot6.h`）。小于 1/64 的正字号按 Skia 的保护取 1。
fn ft_char_size_26_6(size: f64) -> i64 {
    let s = size as f32;
    let fdot6 = (s * 64.0) as i64;
    if fdot6 == 0 && s > 0.0 {
        1
    } else {
        fdot6
    }
}

/// FreeType 线性水平前进：`FT_MulDiv(units, FT_DivFix(字号26.6, upem), 64)`，单位 16.16 像素。
///
/// `size` 是 Skia 字体的文本字号（已按 Blink 字体缓存截断到百分之一像素）。
pub fn freetype_linear_advance(units: i32, upem: i32, size: f64) -> i64 {
    let x_scale = ft_div_fix(ft_char_size_26_6(size), i64::from(upem.max(1)));
    ft_mul_div(i64::from(units), x_scale, 64)
}

/// FreeType 线性水平前进（CSS 像素），恰为一个 16.16 定点值。
pub fn freetype_advance_px(units: i32, upem: i32, size: f64) -> f64 {
    freetype_linear_advance(units, upem, size) as f64 / 65536.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ahem_12px_is_slightly_wider_than_12() {
        // x_scale = FT_DivFix(768, 1000) = 50332；1000 × 50332 / 64 = 786437.5 → 786438。
        assert_eq!(freetype_linear_advance(1000, 1000, 12.0), 786_438);
        let px = freetype_advance_px(1000, 1000, 12.0);
        assert!(px > 12.0);
        // 盒宽按 LayoutUnit 上取整即 Linux 参考端的 12.015625。
        assert_eq!((px * 64.0).ceil() / 64.0, 12.015625);
    }

    #[test]
    fn ahem_20px_ch_is_slightly_narrower_than_20() {
        // x_scale = FT_DivFix(1280, 1000) = 83886；1000 × 83886 / 64 = 1310718.75 → 1310719。
        assert_eq!(freetype_linear_advance(1000, 1000, 20.0), 1_310_719);
        let px = freetype_advance_px(1000, 1000, 20.0);
        // `1ch` 换算为 LayoutUnit 时截断：19.984375。
        assert_eq!((px * 64.0).floor() / 64.0, 19.984375);
    }

    #[test]
    fn noto_jp_16px_full_width() {
        // x_scale = FT_DivFix(1024, 1000) = 67109；1000 × 67109 / 64 = 1048578.125 → 1048578。
        assert_eq!(freetype_linear_advance(1000, 1000, 16.0), 1_048_578);
        assert_eq!(
            (freetype_advance_px(1000, 1000, 16.0) * 64.0).ceil() / 64.0,
            16.015625
        );
        // 15px 全角标点：983047 / 65536，盒宽 15.015625。
        assert_eq!(freetype_linear_advance(1000, 1000, 15.0), 983_047);
    }

    #[test]
    fn fractional_size_truncates_to_26_6() {
        // 20.12px × 64 = 1287.68 → 1287（20.109375px），x_scale = FT_DivFix(1287, 1000)。
        let x_scale = ft_div_fix(1287, 1000);
        assert_eq!(x_scale, 84_345);
        assert_eq!(
            freetype_linear_advance(500, 1000, 20.12),
            ft_mul_div(500, x_scale, 64)
        );
        // 2048 upem 的整数字号同样经过两次舍入。
        assert_eq!(
            freetype_linear_advance(1229, 2048, 16.0),
            ft_mul_div(1229, ft_div_fix(1024, 2048), 64)
        );
    }

    #[test]
    fn negative_units_round_symmetrically() {
        assert_eq!(
            freetype_linear_advance(-1000, 1000, 12.0),
            -freetype_linear_advance(1000, 1000, 12.0)
        );
    }

    #[test]
    fn default_does_not_depend_on_target() {
        // 默认后端是常量，任何编译目标上都相同，跨平台转储才能逐字节一致。
        assert_eq!(GlyphMetricsBackend::DEFAULT, GlyphMetricsBackend::FreeType);
    }

    #[test]
    fn backend_override_is_scoped() {
        let before = backend();
        let inside = with_backend(GlyphMetricsBackend::FreeType, backend);
        assert_eq!(inside, GlyphMetricsBackend::FreeType);
        assert_eq!(backend(), before);
        assert_eq!(
            GlyphMetricsBackend::parse("directwrite"),
            Some(GlyphMetricsBackend::DirectWrite)
        );
        assert_eq!(
            GlyphMetricsBackend::parse(GlyphMetricsBackend::FreeType.name()),
            Some(GlyphMetricsBackend::FreeType)
        );
        assert_eq!(GlyphMetricsBackend::parse("coretext"), None);
    }
}
