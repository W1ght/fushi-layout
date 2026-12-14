//! 锁定字体加载器、度量计算（对齐 Blink `line-height: normal`）与字体回退栈。

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use rustybuzz::ttf_parser;
use rustybuzz::{Direction as HbDirection, Face, Language, UnicodeBuffer};

/// Blink `HanKerning::CharType` 解析后的标点挤压类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HanPunctClass {
    Other,
    Open,
    Close,
    Middle,
    OpenNarrow,
    CloseNarrow,
}

/// 单个字体在特定书写方向与语言下的 `HanKerning` 字形特征（对齐 Blink `HanKerning::FontData`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HanKerningFontData {
    pub has_alternate_spacing: bool,
    pub is_quote_fullwidth: bool,
    pub type_for_dot: HanPunctClass,
    pub type_for_colon: HanPunctClass,
    pub type_for_semicolon: HanPunctClass,
}

impl Default for HanKerningFontData {
    fn default() -> Self {
        Self {
            has_alternate_spacing: false,
            is_quote_fullwidth: false,
            type_for_dot: HanPunctClass::Other,
            type_for_colon: HanPunctClass::Other,
            type_for_semicolon: HanPunctClass::Other,
        }
    }
}

/// 单个已加载的 `@font-face` 字体文件。
#[derive(Debug, Clone)]
pub struct LoadedFont {
    pub family: String,
    pub data: Arc<Vec<u8>>,
    pub face_index: u32,
    /// 只依赖字体字节的派生数据，与同一份字体数据的所有注册共享（见 [`FaceCaches`]）。
    caches: Arc<FaceCaches>,
}

/// 整形缓存的容量上限：超过即整表清空（同 Blink `ShapeCache::kMaxSize` 的处理）。
const SHAPE_CACHE_MAX_ENTRIES: usize = 10_000;

/// 只依赖字体文件字节的派生数据。
///
/// 对齐 Blink：`FontCache` 按平台字体数据共享 `SimpleFontData`，字形覆盖、字体特征探测与
/// `ShapeCache`（按字体挂载的整形结果缓存）都随字体对象跨文档复用，不在每次排版时重建。
/// 这些结果都是字体字节与输入的纯函数，共享不改变任何排版结果。
#[derive(Debug, Default)]
struct FaceCaches {
    han_kerning: Mutex<BTreeMap<(bool, String), HanKerningFontData>>,
    /// 见 [`LoadedFont::advance_probe_face`]：`None` 表示字体没有 GPOS 连笔附着。
    advance_probe: OnceLock<Option<Vec<u8>>>,
    /// cmap 是否含某字符。
    glyphs: Mutex<HashMap<char, bool>>,
    /// 预组字符能否由同一字体的基字与附加符号整形得到（见 [`can_shape_decomposition`]）。
    decompositions: Mutex<BTreeMap<char, bool>>,
    /// 整形结果（`ShapedRun::font_family` 取用时按注册名改写）。
    shapes: Mutex<HashMap<crate::text::ShapeKey, crate::text::ShapedRun>>,
}

/// 进程内已读入的字体文件：同一路径、同一长度与修改时间只读取、解码一次。
///
/// 对齐 Blink `FontCache`：同一字体文件在各文档、各次排版之间共享一份解码后的数据和
/// [`FaceCaches`]。脚本同步布局每次读几何都要按新文档完整排一遍，若每次都重新读入
/// 数十 MB 的锁定字体并丢掉整形缓存，单次排版的大半时间都耗在重复工作上。
type FileKey = (PathBuf, u64, Option<SystemTime>);

/// 一个字体文件解码后的数据与其派生缓存。
type SharedFile = (Arc<Vec<u8>>, Arc<FaceCaches>);

fn shared_font_file(path: &Path) -> Result<SharedFile, String> {
    static FILES: OnceLock<Mutex<HashMap<FileKey, SharedFile>>> = OnceLock::new();
    let meta = fs::metadata(path).map_err(|e| format!("读不到字体文件 {}：{e}", path.display()))?;
    let key: FileKey = (path.to_path_buf(), meta.len(), meta.modified().ok());
    let files = FILES.get_or_init(Mutex::default);
    if let Some(hit) = files
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
    {
        return Ok(hit.clone());
    }
    let bytes = fs::read(path).map_err(|e| format!("读不到字体文件 {}：{e}", path.display()))?;
    let bytes =
        decode_checked(bytes).map_err(|e| format!("字体文件 {} 无法加载：{e}", path.display()))?;
    let entry = (Arc::new(bytes), Arc::new(FaceCaches::default()));
    let mut files = files
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // 同一文件的旧版本（长度或修改时间已变）不再可能命中，移除以免常驻。
    files.retain(|(p, _, _), _| p != path);
    Ok(files.entry(key).or_insert(entry).clone())
}

/// 解开 WOFF 容器并确认是可整形的 TrueType / OpenType 数据。
fn decode_checked(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    let bytes = crate::woff::decode_font_container(bytes)?;
    Face::from_slice(&bytes, 0).ok_or_else(|| "字体数据不是合法 TrueType/OpenType".to_owned())?;
    Ok(bytes)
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

/// 字素簇用变体选择符显式要求的呈现方式（UTS #51 §4：VS15 文本呈现、VS16 emoji 呈现）。
///
/// 对齐 Blink 带变体选择符的回退优先级（`kEmojiTextWithVS` / `kEmojiEmojiWithVS`）：
/// 只有显式的变体选择符才约束字体选择；没有变体选择符的簇（包括默认 emoji 呈现的 `⌚`、
/// 肤色修饰序列）仍取回退栈中第一个有字形的字体，无论它是彩色还是单色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmojiPresentation {
    /// U+FE0E：跳过字形为彩色的字体。
    Text,
    /// U+FE0F：跳过字形不是彩色的字体。
    Emoji,
}

impl EmojiPresentation {
    /// 取簇内第一个 VS15 / VS16 决定呈现方式；没有变体选择符时返回 `None`。
    pub fn of_cluster(cluster: &str) -> Option<Self> {
        cluster.chars().find_map(|c| match c {
            '\u{FE0E}' => Some(Self::Text),
            '\u{FE0F}' => Some(Self::Emoji),
            _ => None,
        })
    }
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
    /// 空表示未声明范围，即 U+0-10FFFF。
    ranges: Vec<(u32, u32)>,
}

impl RegisteredFace {
    fn supports(&self, ch: char) -> bool {
        if self.font.has_glyph(ch) {
            return true;
        }
        if icu_properties::sets::nfd_inert().contains(ch) {
            return false;
        }
        let Ok(face) = ttf_parser::Face::parse(&self.font.data, self.font.face_index) else {
            return false;
        };
        let mut cache = self
            .font
            .caches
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
        let (data, caches) = shared_font_file(path)?;
        self.register(family, data, caches, ranges);
        Ok(())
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
        let bytes = decode_checked(bytes)?;
        self.register(family, Arc::new(bytes), Arc::default(), ranges);
        Ok(())
    }

    fn register(
        &mut self,
        family: &str,
        data: Arc<Vec<u8>>,
        caches: Arc<FaceCaches>,
        ranges: &[(u32, u32)],
    ) {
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
                data,
                face_index: 0,
                caches,
            },
            ranges: ranges.to_vec(),
        });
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
        self.resolve_for_presentation(stack, ch, None)
    }

    /// 同 [`Self::resolve_for_char`]，但按变体选择符要求的呈现方式跳过字形彩色与否不符的字体。
    /// 栈中没有符合呈现方式的字体时，退回第一个含该字符的字体（锁定字体之外不做系统回退）。
    pub fn resolve_for_presentation(
        &self,
        stack: &[String],
        ch: char,
        presentation: Option<EmojiPresentation>,
    ) -> Option<&LoadedFont> {
        let mut first_loaded: Option<&LoadedFont> = None;
        let mut first_supporting: Option<&LoadedFont> = None;
        for face in self.registered_for_char(stack, ch) {
            first_loaded.get_or_insert(&face.font);
            if !face.supports(ch) {
                continue;
            }
            let Some(presentation) = presentation else {
                return Some(&face.font);
            };
            let wants_color = presentation == EmojiPresentation::Emoji;
            if face.font.has_color_glyph(ch) == wants_color {
                return Some(&face.font);
            }
            first_supporting.get_or_insert(&face.font);
        }
        first_supporting.or(first_loaded)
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

    /// 把每个 `hmtx` 标称前进加 1 设计单位的探测字体，只在字体含 GPOS 连笔附着
    /// （LookupType 3）时构建。
    ///
    /// HarfBuzz 的连笔附着会用锚点坐标整体改写一部分字形的前进量（RTL 时改写
    /// 后一个字形），这些前进量不再含字体后端给的标称前进。对同一缓冲区用探测字体
    /// 再整形一次，前进量没有随之加 1 的字形就是被改写的字形。
    pub fn advance_probe_face(&self, weight: u16) -> Option<Face<'_>> {
        let data = self
            .caches
            .advance_probe
            .get_or_init(|| advance_probe_data(&self.data, self.face_index))
            .as_ref()?;
        let mut face = Face::from_slice(data, self.face_index)?;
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
        let mut glyphs = self
            .caches
            .glyphs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *glyphs.entry(ch).or_insert_with(|| {
            ttf_parser::Face::parse(&self.data, self.face_index)
                .is_ok_and(|face| face.glyph_index(ch).is_some())
        })
    }

    /// 取缓存的整形结果（字体族名改写为本次注册的名字）。
    pub(crate) fn cached_shape(
        &self,
        key: &crate::text::ShapeKey,
    ) -> Option<crate::text::ShapedRun> {
        let shapes = self
            .caches
            .shapes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut run = shapes.get(key)?.clone();
        run.font_family.clone_from(&self.family);
        Some(run)
    }

    /// 记下整形结果；条目数到上限时先整表清空。
    pub(crate) fn store_shape(&self, key: crate::text::ShapeKey, run: &crate::text::ShapedRun) {
        let mut shapes = self
            .caches
            .shapes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if shapes.len() >= SHAPE_CACHE_MAX_ENTRIES {
            shapes.clear();
        }
        shapes.insert(key, run.clone());
    }

    /// 字符 `ch` 的 cmap 字形是否为彩色字形：`COLR` 图层或绘制图、`SVG ` 文档、
    /// 或 `sbix` / `CBDT` 等位图。同一彩色字体里的空格等普通轮廓字形不算彩色。
    pub fn has_color_glyph(&self, ch: char) -> bool {
        let Ok(face) = ttf_parser::Face::parse(&self.data, self.face_index) else {
            return false;
        };
        let Some(glyph) = face.glyph_index(ch) else {
            return false;
        };
        face.is_color_glyph(glyph)
            || face.glyph_svg_image(glyph).is_some()
            || face.glyph_raster_image(glyph, u16::MAX).is_some()
    }

    /// 按 Blink `HanKerning::FontData` 探测当前字体在指定方向与语言下的 `halt`/`vhal` 支持及
    /// 句读、冒号、分号、弯引号的字形边界盒类别，并缓存结果。
    pub(crate) fn han_kerning_data(
        &self,
        vertical: bool,
        lang: Option<&str>,
    ) -> HanKerningFontData {
        let key = (vertical, lang.unwrap_or("").to_ascii_lowercase());
        if let Some(&cached) = self
            .caches
            .han_kerning
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
        {
            return cached;
        }
        let computed = compute_han_kerning_font_data(&self.data, self.face_index, vertical, lang);
        self.caches
            .han_kerning
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, computed);
        computed
    }
}

fn han_punct_class_from_bounds(half_em: f64, start: f64, end: f64) -> HanPunctClass {
    if half_em <= 0.0 {
        return HanPunctClass::Other;
    }
    if end <= half_em {
        HanPunctClass::Close
    } else if start >= half_em {
        HanPunctClass::Open
    } else if (end - start) <= half_em && start >= half_em / 2.0 {
        HanPunctClass::Middle
    } else {
        HanPunctClass::Other
    }
}

fn han_punct_class_from_group(glyphs: &[(u16, f64, f64, f64)]) -> HanPunctClass {
    let mut first: Option<(f64, HanPunctClass)> = None;
    for &(gid, advance, start, end) in glyphs {
        if gid == 0 {
            continue;
        }
        let cls = han_punct_class_from_bounds(advance / 2.0, start, end);
        match first {
            None => first = Some((advance, cls)),
            Some((adv0, cls0)) => {
                if (advance - adv0).abs() > 1e-6 || cls != cls0 {
                    return HanPunctClass::Other;
                }
            }
        }
    }
    first.map_or(HanPunctClass::Other, |(_, cls)| cls)
}

fn compute_han_kerning_font_data(
    data: &[u8],
    face_index: u32,
    vertical: bool,
    lang: Option<&str>,
) -> HanKerningFontData {
    let Some(face) = Face::from_slice(data, face_index) else {
        return HanKerningFontData::default();
    };
    let alt_tag = if vertical {
        ttf_parser::Tag::from_bytes(b"vhal")
    } else {
        ttf_parser::Tag::from_bytes(b"halt")
    };
    let has_alternate_spacing = face
        .tables()
        .gpos
        .is_some_and(|gpos| gpos.features.index(alt_tag).is_some());
    if !has_alternate_spacing {
        return HanKerningFontData::default();
    }

    // 与 Blink `HanKerning::FontData` 相同的 10 个探测字符：
    // 0..4 句读（、。，．）、4 冒号（：）、5 分号（；）、6..8 开弯引号（“‘）、8..10 闭弯引号（”’）。
    const PROBE_CHARS: [char; 10] = ['、', '。', '，', '．', '：', '；', '“', '‘', '”', '’'];
    let mut buffer = UnicodeBuffer::new();
    for (idx, &ch) in PROBE_CHARS.iter().enumerate() {
        buffer.add(ch, idx as u32);
    }
    buffer.set_direction(if vertical {
        HbDirection::TopToBottom
    } else {
        HbDirection::LeftToRight
    });
    buffer.set_script(rustybuzz::script::HAN);
    if let Some(l) = lang {
        if let Ok(hb_lang) = Language::from_str(l) {
            buffer.set_language(hb_lang);
        }
    }
    let output = rustybuzz::shape(&face, &[], buffer);
    let infos = output.glyph_infos();
    let positions = output.glyph_positions();
    if infos.len() != PROBE_CHARS.len() {
        return HanKerningFontData::default();
    }

    let mut metrics: [(u16, f64, f64, f64); 10] = [(0, 0.0, 0.0, 0.0); 10];
    for (idx, (info, pos)) in infos.iter().zip(positions.iter()).enumerate() {
        if info.cluster as usize != idx {
            return HanKerningFontData::default();
        }
        let gid = info.glyph_id as u16;
        if gid == 0 {
            continue;
        }
        let Some(bbox) = face.glyph_bounding_box(ttf_parser::GlyphId(gid)) else {
            continue;
        };
        let (advance, start, end) = if vertical {
            // HarfBuzz 竖排的 `y_offset` 已含 `-v_origin_y`（y 向上为正）；取反转为向下坐标。
            let adv = f64::from(-pos.y_advance);
            let top = -f64::from(pos.y_offset) - f64::from(bbox.y_max);
            let bottom = -f64::from(pos.y_offset) - f64::from(bbox.y_min);
            (adv, top, bottom)
        } else {
            let adv = f64::from(pos.x_advance);
            let left = f64::from(bbox.x_min) + f64::from(pos.x_offset);
            let right = f64::from(bbox.x_max) + f64::from(pos.x_offset);
            (adv, left, right)
        };
        metrics[idx] = (gid, advance, start, end);
    }

    let type_for_dot = han_punct_class_from_group(&metrics[0..4]);
    let type_for_colon = han_punct_class_from_group(&metrics[4..5]);
    let type_for_semicolon = han_punct_class_from_group(&metrics[5..6]);
    let is_quote_fullwidth = han_punct_class_from_group(&metrics[6..8]) == HanPunctClass::Open
        && han_punct_class_from_group(&metrics[8..10]) == HanPunctClass::Close;

    HanKerningFontData {
        has_alternate_spacing: true,
        is_quote_fullwidth,
        type_for_dot,
        type_for_colon,
        type_for_semicolon,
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

/// 构建 [`LoadedFont::advance_probe_face`] 的字体数据；没有 GPOS 连笔附着时返回 `None`。
fn advance_probe_data(data: &[u8], face_index: u32) -> Option<Vec<u8>> {
    use ttf_parser::gpos::PositioningSubtable;
    let face = ttf_parser::Face::parse(data, face_index).ok()?;
    let gpos = face.tables().gpos?;
    let cursive = gpos.lookups.into_iter().any(|lookup| {
        lookup
            .subtables
            .into_iter::<PositioningSubtable>()
            .any(|sub| matches!(sub, PositioningSubtable::Cursive(_)))
    });
    if !cursive {
        return None;
    }
    let raw = ttf_parser::RawFace::parse(data, face_index).ok()?;
    let record = |tag: &[u8; 4]| {
        let tag = ttf_parser::Tag::from_bytes(tag);
        raw.table_records.into_iter().find(|r| r.tag == tag)
    };
    let hhea = record(b"hhea")?;
    let hmtx = record(b"hmtx")?;
    let count_at = usize::try_from(hhea.offset).ok()? + 34;
    let count = usize::from(u16::from_be_bytes(
        data.get(count_at..count_at + 2)?.try_into().ok()?,
    ));
    let start = usize::try_from(hmtx.offset).ok()?;
    if count * 4 > usize::try_from(hmtx.length).ok()? {
        return None;
    }
    let mut probe = data.to_vec();
    for i in 0..count {
        let at = start + i * 4;
        let advance = u16::from_be_bytes(probe.get(at..at + 2)?.try_into().ok()?);
        probe[at..at + 2].copy_from_slice(&advance.saturating_add(1).to_be_bytes());
    }
    Some(probe)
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
    fn font_cache_truncates_after_single_precision_scaling() {
        assert_eq!(cached_font_size(14.0 * 1.2), 16.79);
        assert_eq!(cached_font_size(14.375), 14.37);
        assert_eq!(cached_font_size(16.0 * 1.2), 19.2);
        assert_eq!(cached_font_size(20.0), 20.0);
    }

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

    #[test]
    fn emoji_presentation_reads_the_first_variation_selector() {
        assert_eq!(EmojiPresentation::of_cluster("\u{263A}"), None);
        assert_eq!(
            EmojiPresentation::of_cluster("\u{263A}\u{FE0E}"),
            Some(EmojiPresentation::Text)
        );
        assert_eq!(
            EmojiPresentation::of_cluster("\u{2764}\u{FE0F}\u{200D}\u{1F525}"),
            Some(EmojiPresentation::Emoji)
        );
        assert_eq!(
            EmojiPresentation::of_cluster("#\u{FE0F}\u{20E3}"),
            Some(EmojiPresentation::Emoji)
        );
    }

    #[test]
    #[ignore = "需要 conformance/fonts/files 中的锁定字体"]
    fn variation_selectors_pick_fonts_by_color_glyph_in_either_stack_order() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts/files");
        let mut fonts = FontRegistry::new();
        fonts
            .load_file("color", &dir.join("NotoColorEmoji.ttf"))
            .unwrap();
        fonts.load_file("mono", &dir.join("NotoEmoji.ttf")).unwrap();
        let color = fonts.get("color").unwrap();
        let mono = fonts.get("mono").unwrap();
        // 彩色字体里的空格是普通字形，不算彩色。
        assert!(color.has_color_glyph('\u{263A}') && !color.has_color_glyph(' '));
        assert!(!mono.has_color_glyph('\u{263A}'));

        for stack in [["color", "mono"], ["mono", "color"]] {
            let stack = stack.map(str::to_owned);
            let first = stack[0].as_str();
            let pick = |p| {
                fonts
                    .resolve_for_presentation(&stack, '\u{263A}', p)
                    .unwrap()
                    .family
                    .clone()
            };
            // 没有变体选择符：取栈中第一个有字形的字体，不看彩色与否。
            assert_eq!(pick(None), first);
            assert_eq!(pick(Some(EmojiPresentation::Text)), "mono");
            assert_eq!(pick(Some(EmojiPresentation::Emoji)), "color");
        }

        // 栈里没有符合呈现方式的字体时，退回第一个有字形的字体。
        let only_color = ["color".to_owned()];
        let font =
            fonts.resolve_for_presentation(&only_color, '\u{263A}', Some(EmojiPresentation::Text));
        assert_eq!(font.unwrap().family, "color");
    }

    #[test]
    fn han_punct_class_from_bounds_covers_open_close_middle_and_other() {
        assert_eq!(
            han_punct_class_from_bounds(500.0, 50.0, 480.0),
            HanPunctClass::Close
        );
        assert_eq!(
            han_punct_class_from_bounds(500.0, 520.0, 950.0),
            HanPunctClass::Open
        );
        assert_eq!(
            han_punct_class_from_bounds(500.0, 300.0, 700.0),
            HanPunctClass::Middle
        );
        assert_eq!(
            han_punct_class_from_bounds(500.0, 200.0, 800.0),
            HanPunctClass::Other
        );
    }

    #[test]
    #[ignore = "需要 conformance/fonts/files 中的锁定字体"]
    fn han_kerning_font_data_matches_blink_glyph_bounds() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts/files");
        let mut fonts = FontRegistry::new();
        fonts.load_file("sc", &dir.join("NotoSansSC.ttf")).unwrap();
        fonts.load_file("hk", &dir.join("NotoSansHK.ttf")).unwrap();
        fonts.load_file("jp", &dir.join("NotoSansJP.ttf")).unwrap();
        fonts
            .load_file("serif", &dir.join("NotoSerif.ttf"))
            .unwrap();

        let sc = fonts.get("sc").unwrap();
        let sc_h = sc.han_kerning_data(false, Some("zh-CN"));
        assert!(sc_h.has_alternate_spacing && sc_h.is_quote_fullwidth);
        assert_eq!(sc_h.type_for_dot, HanPunctClass::Close);
        assert_eq!(sc_h.type_for_colon, HanPunctClass::Close);
        assert_eq!(sc_h.type_for_semicolon, HanPunctClass::Close);
        let sc_v = sc.han_kerning_data(true, Some("zh-CN"));
        assert!(sc_v.has_alternate_spacing);
        assert_eq!(sc_v.type_for_colon, HanPunctClass::Other);
        assert_eq!(sc_v.type_for_semicolon, HanPunctClass::Other);

        let hk = fonts.get("hk").unwrap();
        let hk_h = hk.han_kerning_data(false, Some("zh-HK"));
        assert!(hk_h.has_alternate_spacing && hk_h.is_quote_fullwidth);
        assert_eq!(hk_h.type_for_dot, HanPunctClass::Middle);
        assert_eq!(hk_h.type_for_colon, HanPunctClass::Middle);
        assert_eq!(hk_h.type_for_semicolon, HanPunctClass::Middle);
        let hk_v = hk.han_kerning_data(true, Some("zh-HK"));
        assert!(hk_v.has_alternate_spacing);
        assert_eq!(hk_v.type_for_colon, HanPunctClass::Other);
        assert_eq!(hk_v.type_for_semicolon, HanPunctClass::Other);

        let jp = fonts.get("jp").unwrap();
        let jp_v = jp.han_kerning_data(true, Some("ja"));
        assert!(jp_v.has_alternate_spacing);
        assert_eq!(jp_v.type_for_colon, HanPunctClass::Middle);
        assert_eq!(jp_v.type_for_semicolon, HanPunctClass::Other);

        let serif = fonts.get("serif").unwrap();
        assert!(
            !serif
                .han_kerning_data(false, Some("en"))
                .has_alternate_spacing
        );
    }
}
