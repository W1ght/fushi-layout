//! 锁定字体加载器、度量计算（对齐 Blink `line-height: normal`）与字体回退栈。

use rustybuzz::UnicodeBuffer;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rustybuzz::ttf_parser;
use rustybuzz::Face;

/// 单个已加载的 `@font-face` 字体文件。
#[derive(Debug, Clone)]
pub struct LoadedFont {
    pub family: String,
    pub data: Arc<Vec<u8>>,
    pub face_index: u32,
}

/// 从字体表按指定字号算出的垂直度量（CSS px）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontMetrics {
    pub ascent: f64,
    pub descent: f64,
    pub line_gap: f64,
    /// `line-height: normal` 对应的整数 CSS px 行高（对齐 Blink `LineSpacing`）。
    pub line_height_normal: f64,
    /// OS/2 `sTypoAscender` 归一化后升部的末像素下标（空时为 -1）。
    pub typo_ascent: f64,
    /// OS/2 `-sTypoDescender` 归一化后降部的末像素下标（空时为 -1）。
    pub typo_descent: f64,
}

/// 文档级字体注册表（只加载 `@font-face` 声明的锁定字体，不做系统字体回退）。
#[derive(Debug, Default, Clone)]
pub struct FontRegistry {
    /// 同一族可以按 Unicode 分片，重叠的范围按样式表逆序匹配。
    faces: BTreeMap<String, Vec<RegisteredFace>>,
}

#[derive(Debug, Clone)]
struct RegisteredFace {
    font: LoadedFont,
    decompositions: Arc<Mutex<BTreeMap<char, bool>>>,
    /// 空表示未声明范围，即 U+0-10FFFF。
    ranges: Vec<(u32, u32)>,
}

impl RegisteredFace {
    fn supports(&self, ch: char) -> bool {
        let Ok(face) = ttf_parser::Face::parse(&self.font.data, self.font.face_index) else {
            return false;
        };
        if face.glyph_index(ch).is_some() {
            return true;
        }
        if icu_properties::sets::nfd_inert().contains(ch) {
            return false;
        }
        let mut cache = self
            .decompositions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *cache
            .entry(ch)
            .or_insert_with(|| can_shape_decomposition(face, ch))
    }

    fn allows(&self, ch: char) -> bool {
        self.ranges.is_empty()
            || self
                .ranges
                .iter()
                .any(|&(lo, hi)| (lo..=hi).contains(&(ch as u32)))
    }
}

impl FontRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册一个 @font-face 字体文件（TrueType / OpenType / WOFF / WOFF2）。
    pub fn load_file(&mut self, family: &str, path: &Path) -> Result<(), String> {
        // 注册表 API 的再次加载替换旧族；样式表内部仍通过带范围的入口追加字体分片。
        let mut replacement = Self::new();
        replacement.load_file_with_ranges(family, path, &[])?;
        self.faces.extend(replacement.faces);
        Ok(())
    }

    pub(crate) fn load_file_with_ranges(
        &mut self,
        family: &str,
        path: &Path,
        ranges: &[(u32, u32)],
    ) -> Result<(), String> {
        let bytes =
            fs::read(path).map_err(|e| format!("读不到字体文件 {}：{e}", path.display()))?;
        self.load_bytes_with_ranges(family, bytes, ranges)
            .map_err(|e| format!("字体文件 {} 无法加载：{e}", path.display()))
    }

    /// 从原始字节注册一个 @font-face 字体（供本地文件与 data: URL 共用）。
    pub fn load_bytes(&mut self, family: &str, bytes: Vec<u8>) -> Result<(), String> {
        self.load_bytes_with_ranges(family, bytes, &[])
    }

    pub(crate) fn load_bytes_with_ranges(
        &mut self,
        family: &str,
        bytes: Vec<u8>,
        ranges: &[(u32, u32)],
    ) -> Result<(), String> {
        let bytes = crate::woff::decode_font_container(bytes)?;
        Face::from_slice(&bytes, 0)
            .ok_or_else(|| "字体数据不是合法 TrueType/OpenType".to_owned())?;
        let faces = self.faces.entry(normalize_family(family)).or_default();
        // 字形 ID 只在对应字体内有意义。多分片时为每个分片保留独立的帧内键，
        // 使整形、度量和显示列表回查到同一个文件。CSS 输入的 NUL 不是合法族名字符。
        if let [first] = faces.as_mut_slice() {
            first.font.family.push_str("\u{0}0");
        }
        let name = if faces.is_empty() {
            family.to_owned()
        } else {
            format!("{family}\0{}", faces.len())
        };
        faces.push(RegisteredFace {
            font: LoadedFont {
                family: name,
                data: Arc::new(bytes),
                face_index: 0,
            },
            ranges: ranges.to_vec(),
            decompositions: Default::default(),
        });
        Ok(())
    }

    /// 按字体族或分片键查找已加载字体。
    pub fn get(&self, family: &str) -> Option<&LoadedFont> {
        let face = if let Some((family, index)) = family.rsplit_once('\0') {
            self.faces
                .get(&normalize_family(family))?
                .get(index.parse::<usize>().ok()?)?
        } else {
            self.faces.get(&normalize_family(family))?.last()?
        };
        Some(&face.font)
    }

    /// CSS Fonts 4 §4.5.1：先按族顺序、再按声明逆序尝试允许该字符的分片。
    fn registered_for_char<'a, 'b>(
        &'a self,
        stack: &'b [String],
        ch: char,
    ) -> impl Iterator<Item = &'a RegisteredFace> + 'b
    where
        'a: 'b,
    {
        stack.iter().flat_map(move |family| {
            self.faces
                .get(&normalize_family(family))
                .into_iter()
                .flatten()
                .rev()
                .filter(move |face| face.allows(ch))
        })
    }

    pub(crate) fn candidates_for_char<'a, 'b>(
        &'a self,
        stack: &'b [String],
        ch: char,
    ) -> impl Iterator<Item = &'a LoadedFont> + 'b
    where
        'a: 'b,
    {
        self.registered_for_char(stack, ch).map(|face| &face.font)
    }

    /// 基字符和变体选择符组成的单个序列，先尝试支持该变体的 cmap format 14。
    /// 未找到时仍沿原有字形回退链尝试默认形式。多字符连写交给整簇整形判断。
    pub(crate) fn variation_face(&self, stack: &[String], cluster: &str) -> Option<&LoadedFont> {
        let mut chars = cluster.chars();
        let base = chars.next()?;
        let variant = chars.next()?;
        if !matches!(variant,'\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
            || chars.next().is_some()
        {
            return None;
        }
        self.candidates_for_char(stack, base).find(|font| {
            ttf_parser::Face::parse(&font.data, font.face_index).is_ok_and(|face| {
                face.glyph_variation_index(base, variant)
                    .is_some_and(|id| id.0 != 0)
            })
        })
    }

    /// 沿 font-family 回退栈寻找包含字符的锁定字体。全都缺字时只允许范围内的字体显示缺字框。
    pub fn resolve_for_char(&self, stack: &[String], ch: char) -> Option<&LoadedFont> {
        let mut first_loaded = None;
        for face in self.registered_for_char(stack, ch) {
            first_loaded.get_or_insert(&face.font);
            if face.supports(ch) {
                return Some(&face.font);
            }
        }
        first_loaded
    }

    /// 行高的默认度量按空格所匹配的字体计算，不能让仅覆盖标点的分片替代正文。
    pub fn primary_font(&self, stack: &[String]) -> Option<&LoadedFont> {
        self.candidates_for_char(stack, ' ')
            .next()
            .or_else(|| stack.iter().find_map(|fam| self.get(fam)))
    }
}

impl LoadedFont {
    /// 构建指定字重（可变字体 `wght` 轴）的 `rustybuzz::Face`。
    pub fn rustybuzz_face(&self, weight: u16) -> Option<Face<'_>> {
        let mut face = Face::from_slice(&self.data, self.face_index)?;
        if face.is_variable() {
            let _ = face.set_variation(ttf_parser::Tag::from_bytes(b"wght"), f32::from(weight));
        }
        Some(face)
    }

    /// 计算对齐 Blink `SimpleFontData::PlatformInit` 的垂直度量。
    pub fn metrics(&self, font_size: f64) -> FontMetrics {
        let Ok(face) = ttf_parser::Face::parse(&self.data, self.face_index) else {
            let asc = (font_size * 0.8).round();
            let desc = (font_size * 0.2).round();
            return FontMetrics {
                ascent: asc,
                descent: desc,
                line_gap: 0.0,
                line_height_normal: (font_size * 1.2).round(),
                typo_ascent: asc,
                typo_descent: desc,
            };
        };

        let upem = f64::from(face.units_per_em()).max(1.0);
        let scale = cached_font_size(font_size) / upem;

        // Blink / Skia 规则：若 OS/2 表设置 USE_TYPO_METRICS（fsSelection bit 7）优先用 typo 度量，
        // 否则用 hhea 度量（Google Noto 家族与 Blink 一致）。
        let (raw_asc, raw_desc, raw_gap) = match face.tables().os2 {
            Some(os2) if os2.use_typographic_metrics() => (
                f64::from(os2.typographic_ascender()),
                f64::from(-os2.typographic_descender()),
                f64::from(os2.typographic_line_gap()),
            ),
            _ => (
                f64::from(face.ascender()),
                f64::from(-face.descender()),
                f64::from(face.line_gap()),
            ),
        };

        // Blink `FontMetrics::Ascent/Descent/LineSpacing` 对 ascent、descent、line_gap 分别取整。
        let ascent = (raw_asc * scale).round();
        let descent = (raw_desc * scale).round();
        let line_gap = (raw_gap * scale).round();
        let line_height_normal = (ascent + descent + line_gap).max(1.0);

        // 字体缓存先按 1/100 px 截断字号。Blink 的 SimpleFontData 把两段 typo
        // 度量按比例归一化到 1 em，再对总高和升部分别取最近的 LayoutUnit。
        // 两段的和不一定是 units_per_em（例如 Noto Serif），降部不能独立取整。
        let (a, d) = face
            .tables()
            .os2
            .map(|os2| {
                (
                    f64::from(os2.typographic_ascender()),
                    -f64::from(os2.typographic_descender()),
                )
            })
            .filter(|&(a, d)| a > 0.0 && d >= 0.0)
            .unwrap_or((raw_asc, raw_desc));
        let size = f64::from((font_size as f32 * 100.0).floor()) / 100.0;
        let em = crate::text::snap_layout_unit(size);
        let em_ascent = if a + d > 0.0 {
            crate::text::snap_layout_unit(a * size / (a + d))
        } else {
            ascent
        };
        // 记录两侧字面内最后一个像素的下标。整数边界本身已在字面外（半开区间）。
        let typo_ascent = em_ascent.ceil() - 1.0;
        let typo_descent = (em - em_ascent).ceil() - 1.0;

        FontMetrics {
            ascent,
            descent,
            line_gap,
            line_height_normal,
            typo_ascent,
            typo_descent,
        }
    }

    /// 字体 cmap 是否含字符 `ch`。
    pub fn has_glyph(&self, ch: char) -> bool {
        ttf_parser::Face::parse(&self.data, self.face_index)
            .is_ok_and(|face| face.glyph_index(ch).is_some())
    }

    /// 检查字符 `ch` 在该字体中是否为全宽字形（水平前进宽度 >= 0.9 * upem）。
    pub fn is_fullwidth_char(&self, ch: char) -> bool {
        let Ok(face) = ttf_parser::Face::parse(&self.data, self.face_index) else {
            return false;
        };
        let Some(gid) = face.glyph_index(ch) else {
            return false;
        };
        let upem = f64::from(face.units_per_em()).max(1.0);
        face.glyph_hor_advance(gid)
            .is_some_and(|adv| f64::from(adv) >= upem * 0.9)
    }
}

fn normalize_family(family: &str) -> String {
    family
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_ascii_lowercase()
}

/// Blink 字体缓存把有效字号截断到百分之一 CSS px。行盒度量和整形须命中同一个尺寸。
/// 输入与返回值均为 CSS px；在乘以设备像素比以前只换算一次。
pub fn cached_font_size(px: f64) -> f64 {
    f64::from((px as f32 * 100.0).floor()) / 100.0
}

/// 预组字符可能没有自己的 cmap 条目，但可由同一字体的基字和附加符号组成。
/// 仅在查表失败且字符可能发生规范分解时试整形，缺少任何一个字形都继续回退。
fn can_shape_decomposition(face: ttf_parser::Face<'_>, ch: char) -> bool {
    let mut buf = UnicodeBuffer::new();
    buf.add(ch, 0);
    let shaped = rustybuzz::shape(&Face::from_face(face), &[], buf);
    let glyphs = shaped.glyph_infos();
    !glyphs.is_empty() && glyphs.iter().all(|g| g.glyph_id != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "需要 conformance/fonts/files 中的锁定字体"]
    fn fallback_checks_the_whole_decomposition() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts/files");
        let mut fonts = FontRegistry::new();
        fonts.load_file("kr", &dir.join("NotoSansKR.ttf")).unwrap();
        fonts
            .load_file("serif", &dir.join("NotoSerif.ttf"))
            .unwrap();
        let stack = ["kr".to_owned(), "serif".to_owned()];
        let kr = fonts.get("kr").unwrap();
        assert!(!kr.has_glyph('ź') && kr.has_glyph('z') && kr.has_glyph('\u{301}'));
        assert!(!kr.has_glyph('ą') && kr.has_glyph('a') && !kr.has_glyph('\u{328}'));
        for (ch, expected) in [('ź', "kr"), ('ą', "serif"), ('Ł', "serif")] {
            assert_eq!(fonts.resolve_for_char(&stack, ch).unwrap().family, expected);
        }
        // 同名字体被替换后，不能沿用之前的阴性缓存。
        fonts.load_file("kr", &dir.join("NotoSerif.ttf")).unwrap();
        assert_eq!(fonts.resolve_for_char(&stack, 'ą').unwrap().family, "kr");
    }
}
