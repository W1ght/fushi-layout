//! CSS 子集模糊用例生成器与自动 delta 缩减器（Issue #7）。
//!
//! - [`generate_case`]：基于确定性 PRNG（SplitMix64）按 T0 文字与引擎支持的 HTML/CSS 子集生成用例，
//!   只引用 `conformance/fonts/fonts.css` 的锁定字体变量（`var(--fl-font-<文字>)`），不落入系统字体。
//! - [`reduce_html`]：对复现失败的 HTML/CSS 用例执行多层 Zeller Delta Debugging（`ddmin`）：
//!   依次在 `<body>` 顶层块、`<style>` 规则、CSS 声明与正文文本片段四个层级缩减到 1-minimal 最小复现。
//!   校验谓词三态（复现 / 不复现 / 无法判定）加工具错误，工具错误立即中止，绝不当成「仍复现」。
//! - [`classify_html`]：按内容推断「文字 × 特性」，是 `fl-features` 声明的唯一来源（生成、缩减、归档共用）。
//! - [`archive_reduced`]：把最小复现收进 `corpus/fuzz/<文字>/`，改写相对资源路径并重写 `fl-features`。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use unicode_segmentation::UnicodeSegmentation;

/// 全部 T0 文字 id（与 `conformance/scripts.toml` 一致）。
pub const T0_SCRIPTS: [&str; 8] = [
    "latin",
    "cyrillic",
    "arabic",
    "thai",
    "japanese",
    "han-simplified",
    "han-traditional",
    "hangul",
];

/// 单次模糊生成产出的用例。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GeneratedCase {
    pub script: String,
    pub seed: u64,
    pub features: Vec<String>,
    pub html: String,
}

/// 自动 delta 缩减结果报告。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReduceReport {
    pub original_bytes: usize,
    pub minimized_bytes: usize,
    pub original_lines: usize,
    pub minimized_lines: usize,
    pub oracle_calls: usize,
    pub inferred_script: String,
    pub inferred_features: Vec<String>,
    pub minimized_html: String,
}

/// 确定性 SplitMix64 伪随机数生成器（零外部依赖、跨平台完全一致）。
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9e37_79b9_7f4a_7c15),
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn range(&mut self, upper: usize) -> usize {
        if upper <= 1 {
            return 0;
        }
        (self.next_u64() as usize) % upper
    }

    fn chance(&mut self, numerator: usize, denominator: usize) -> bool {
        self.range(denominator) < numerator
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.range(items.len())]
    }
}

struct ScriptProfile {
    lang: &'static str,
    rtl: bool,
    supports_vertical: bool,
    supports_ruby: bool,
    supports_cjk_kinsoku: bool,
    snippets: &'static [&'static str],
    ruby_snippets: &'static [&'static str],
}

fn script_profile(script: &str) -> Result<ScriptProfile, String> {
    match script {
        "latin" => Ok(ScriptProfile {
            lang: "en",
            rtl: false,
            supports_vertical: false,
            supports_ruby: false,
            supports_cjk_kinsoku: false,
            snippets: &[
                "The quick brown fox jumps over the lazy dog until wrapping occurs.",
                "Tiếng Việt: Nguyễn, người, trường, đường với dấu thanh chồng nhau.",
                "Donau&shy;dampf&shy;schiff&shy;fahrts&shy;gesellschaft und Wörter.",
                "istanbul ılık iğde — spacing, punctuation, and layout checks.",
            ],
            ruby_snippets: &[],
        }),
        "cyrillic" => Ok(ScriptProfile {
            lang: "ru",
            rtl: false,
            supports_vertical: false,
            supports_ruby: false,
            supports_cjk_kinsoku: false,
            snippets: &[
                "Съешь же ещё этих мягких французских булок, да выпей чаю.",
                "Достопримечательности Санкт-Петербурга и длинные слова.",
                "Ёлка, й, ударе́ние с комбинируемым знаком в строке.",
            ],
            ruby_snippets: &[],
        }),
        "arabic" => Ok(ScriptProfile {
            lang: "ar",
            rtl: true,
            supports_vertical: false,
            supports_ruby: false,
            supports_cjk_kinsoku: false,
            snippets: &[
                "اللغة العربية تُكتب من اليمين إلى اليسار وتتصل حروفها ببعضها.",
                "مُحَمَّدٌ رَسُولُ اللَّهِ — تشكيل كامل فوق الحروف وتحتها.",
                "اشترى 3 كتب بسعر ١٢٫٥ دولار من موقع Fushi Reader عام 2026.",
                "نص طويل مضبوط على الجانبين يحتوي على كلمات كافية للالتفاف.",
            ],
            ruby_snippets: &[],
        }),
        "thai" => Ok(ScriptProfile {
            lang: "th",
            rtl: false,
            supports_vertical: false,
            supports_ruby: false,
            supports_cjk_kinsoku: false,
            snippets: &[
                "ภาษาไทยเขียนติดกันโดยไม่มีช่องว่างระหว่างคำจึงต้องตัดคำด้วยพจนานุกรม",
                "น้ำ ปั้น กี่ ผู้ใหญ่ ที่นี่ เรื่อง การจัดหน้าข้อความภาษาไทยอย่างถูกต้อง",
                "ข้อความภาษาไทยหลายบรรทัดเพื่อทดสอบการตัดคำและการจัดชิดขอบทั้งสองด้าน",
            ],
            ruby_snippets: &[],
        }),
        "japanese" => Ok(ScriptProfile {
            lang: "ja",
            rtl: false,
            supports_vertical: true,
            supports_ruby: true,
            supports_cjk_kinsoku: true,
            snippets: &[
                "「吾輩は猫である。名前はまだ無い。」どこで生れたかとんと見当がつかぬ。",
                "ーっ、ゃゅょ、。」行頭禁則と約物詰め。」「の確認。",
                "令和12年3月の出来事とABC、abcの混植テスト。",
            ],
            ruby_snippets: &[
                "<ruby>漢字<rt>かんじ</rt></ruby>と<ruby>振<rt>ふ</rt>り<rt></rt>仮名<rt>がな</rt></ruby>の配置。",
                "<ruby>東京<rp>（</rp><rt>とうきょう</rt><rp>）</rp></ruby>の空模様。",
            ],
        }),
        "han-simplified" => Ok(ScriptProfile {
            lang: "zh-CN",
            rtl: false,
            supports_vertical: true,
            supports_ruby: true,
            supports_cjk_kinsoku: true,
            snippets: &[
                "沉舟侧畔千帆过，病树前头万木春。“引号”、顿号与《书名号》的挤压。",
                "排版测试文本：标点符号在行首与行尾的禁则处理，以及中英文 2026 混排。",
                "长段落折行测试，验证块盒与行内盒在不同宽度和字号下的几何一致性。",
            ],
            ruby_snippets: &["<ruby>汉<rt>hàn</rt>字<rt>zì</rt></ruby>拼音注音与折行。"],
        }),
        "han-traditional" => Ok(ScriptProfile {
            lang: "zh-HK",
            rtl: false,
            supports_vertical: true,
            supports_ruby: true,
            supports_cjk_kinsoku: true,
            snippets: &[
                "香港繁體中文，標點置中：逗號，句號。「引號」與《書名號》。",
                "直排與橫排測試段落，包含標點禁則與數字 2026 混排。",
                "長段落折行測試，驗證繁體中文在不同寬度與行高下的排版結果。",
            ],
            ruby_snippets: &["<ruby>粵<rt>jyut6</rt>語<rt>jyu5</rt></ruby>粵拼注音測試。"],
        }),
        "hangul" => Ok(ScriptProfile {
            lang: "ko",
            rtl: false,
            supports_vertical: true,
            supports_ruby: false,
            supports_cjk_kinsoku: false,
            snippets: &[
                "다람쥐 헌 쳇바퀴에 타고파. 한국어는 어절 단위로 띄어 씁니다.",
                "한국어는 어절 단위로 띄어 쓰므로 keep-all 로 단어를 쪼개지 않습니다.",
                "세로쓰기 한글과 漢字 및 숫자 2026 혼용 테스트 문장입니다.",
            ],
            ruby_snippets: &[],
        }),
        other => Err(format!("不支持的文字 id：{other}（可选：{T0_SCRIPTS:?}）")),
    }
}

/// 按文字与随机种子确定性生成一个 HTML/CSS 模糊测试用例。
pub fn generate_case(
    script: &str,
    seed: u64,
    fonts_css_href: &str,
) -> Result<GeneratedCase, String> {
    let profile = script_profile(script)?;
    let mut rng = SplitMix64::new(seed ^ hash_str(script));

    let mut rules: Vec<String> = Vec::new();
    rules.push(format!(
        "body {{ margin: {}px; font-family: var(--fl-font-{script}); }}",
        rng.pick(&[4, 8, 12])
    ));

    let is_vertical = profile.supports_vertical && rng.chance(1, 3);
    if is_vertical {
        rules.push(format!(
            ".stage {{ writing-mode: vertical-rl; height: {}em; border: 1px solid #888; padding: {}px; }}",
            rng.pick(&[12, 16, 20]),
            rng.pick(&[4, 8])
        ));
    } else {
        rules.push(format!(
            ".stage {{ width: {}em; border: 1px solid #888; padding: {}px; }}",
            rng.pick(&[11, 14, 18, 22]),
            rng.pick(&[4, 8])
        ));
    }

    let mut p_decls: Vec<String> = vec![format!("margin: {}px 0", rng.pick(&[4, 8, 12]))];
    if rng.chance(1, 3)
        && !is_vertical
        && (script == "latin" || script == "arabic" || script == "thai")
    {
        p_decls.push("text-align: justify".to_owned());
    } else if rng.chance(1, 3) {
        p_decls.push(format!(
            "text-align: {}",
            rng.pick(&["start", "center", "end"])
        ));
    }
    if (script == "latin" || script == "cyrillic") && rng.chance(1, 2) {
        p_decls.push("hyphens: auto".to_owned());
    }
    if profile.supports_cjk_kinsoku && rng.chance(1, 2) {
        p_decls.push(format!(
            "line-break: {}",
            rng.pick(&["strict", "normal", "loose"])
        ));
    }
    if script == "hangul" && rng.chance(1, 2) {
        p_decls.push("word-break: keep-all".to_owned());
    }
    if script == "latin" && rng.chance(1, 3) {
        p_decls.push(format!(
            "letter-spacing: {}",
            rng.pick(&["0.05em", "0.15em"])
        ));
    }
    rules.push(format!(".blk {{ {}; }}", p_decls.join("; ")));

    let use_flex = rng.chance(1, 2);
    if use_flex {
        rules.push(format!(
            ".row {{ display: flex; gap: {}px; align-items: {}; }}",
            rng.pick(&[4, 8, 12]),
            rng.pick(&["baseline", "flex-start", "center"])
        ));
        rules.push(
            ".chip { display: inline-block; border: 1px solid #555; padding: 2px 6px; }".to_owned(),
        );
    }

    let use_decor = (script == "latin" || script == "cyrillic") && rng.chance(1, 2);
    if use_decor {
        rules.push(format!(
            ".dec {{ text-decoration: {}; }}",
            rng.pick(&["underline", "line-through"])
        ));
    }

    let use_emphasis = script == "japanese" && rng.chance(1, 2);
    if use_emphasis {
        rules.push(".em { text-emphasis: filled sesame; }".to_owned());
    }

    let use_tcy = script == "japanese" && is_vertical && rng.chance(1, 2);
    if use_tcy {
        rules.push(".tcy { text-combine-upright: all; }".to_owned());
    }

    let block_count = 2 + rng.range(3);
    let mut body_blocks: Vec<String> = Vec::with_capacity(block_count + 2);
    for idx in 0..block_count {
        if profile.supports_ruby && idx == 1 && rng.chance(2, 3) {
            let snip = *rng.pick(profile.ruby_snippets);
            body_blocks.push(format!("<p class=\"blk\">{snip}</p>"));
            continue;
        }
        let mut content = (*rng.pick(profile.snippets)).to_owned();
        if use_decor && idx == 0 {
            content = format!("<span class=\"dec\">{content}</span>");
        }
        if use_emphasis && idx == 0 {
            content = format!("<span class=\"em\">強調</span>{content}");
        }
        if use_tcy && idx == 0 {
            content = format!("令和<span class=\"tcy\">12</span>年{content}");
        }
        if script == "latin" && idx == block_count - 1 && rng.chance(1, 2) {
            body_blocks.push(
                "<p class=\"blk\" lang=\"tr\" style=\"text-transform: uppercase\">istanbul ılık iğde</p>"
                    .to_owned(),
            );
            continue;
        }
        body_blocks.push(format!("<p class=\"blk\">{content}</p>"));
    }

    if use_flex {
        let a = *rng.pick(profile.snippets);
        let b = *rng.pick(profile.snippets);
        // 按字素簇截断，且不切断 `&shy;` 等字符引用。
        let short_a: String = text_atoms(a).into_iter().take(12).collect();
        let short_b: String = text_atoms(b).into_iter().take(12).collect();
        body_blocks.push(format!(
            "<div class=\"row\"><span class=\"chip\">{short_a}</span><span class=\"chip\">{short_b}</span></div>"
        ));
    }

    let dir_attr = if profile.rtl { " dir=\"rtl\"" } else { "" };
    let html = format!(
        "<!DOCTYPE html>\n\
<html lang=\"{}\"{dir_attr}>\n\
<head>\n\
<meta charset=\"utf-8\">\n\
<meta name=\"fl-features\" content=\"\">\n\
<title>Fuzz {script} #{seed}</title>\n\
<link rel=\"stylesheet\" href=\"{fonts_css_href}\">\n\
<style>\n\
{}\n\
</style>\n\
</head>\n\
<body>\n\
<div class=\"stage\">\n\
{}\n\
</div>\n\
</body>\n\
</html>\n",
        profile.lang,
        rules.join("\n"),
        body_blocks.join("\n"),
    );

    // 特性只有一个来源：按生成出来的内容推断（与缩减后归档时用的是同一个函数）。
    let (inferred_script, features) = classify_html(&html);
    if inferred_script != script {
        return Err(format!(
            "生成器内部不一致：{script} 用例被推断为 {inferred_script}"
        ));
    }
    let html = set_features_meta(&html, &features);
    Ok(GeneratedCase {
        script: script.to_owned(),
        seed,
        features,
        html,
    })
}

/// 校验谓词对一个候选的判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// 仍复现原来那一类对照失败。
    Reproduced,
    /// 不复现（对照通过，或失败类型变了）。
    NotReproduced,
    /// 无法判定（如参考端对该候选给不出可信答案）：候选被丢弃，等同不复现。
    Unresolved,
}

/// 包住校验谓词：计数、记住最后一个确认复现的候选、遇到工具错误后短路。
struct Oracle<F: FnMut(&str) -> Result<Verdict, String>> {
    f: F,
    calls: usize,
    error: Option<String>,
    last_reproduced: String,
}

impl<F: FnMut(&str) -> Result<Verdict, String>> Oracle<F> {
    fn check(&mut self, candidate: &str) -> bool {
        if self.error.is_some() {
            return false;
        }
        if candidate == self.last_reproduced {
            return true;
        }
        self.calls += 1;
        match (self.f)(candidate) {
            Ok(Verdict::Reproduced) => {
                candidate.clone_into(&mut self.last_reproduced);
                true
            }
            Ok(Verdict::NotReproduced | Verdict::Unresolved) => false,
            Err(e) => {
                self.error = Some(e);
                false
            }
        }
    }
}

/// 层次化自动 delta 缩减（Zeller `ddmin`）。
///
/// 先确认原始用例确实复现（[`Verdict::Reproduced`]），否则直接报错；校验谓词返回 `Err`
/// （工具错误）时立即中止并返回该错误，绝不把工具错误当成「仍复现」。
/// 返回的 `minimized_html` 一定是被谓词确认过复现的候选（`fl-features` 元信息除外，见下）。
/// 缩减后按内容重新推断特性，写回 `<meta name="fl-features">`（元信息不参与布局）。
pub fn reduce_html(
    original: &str,
    is_failing: impl FnMut(&str) -> Result<Verdict, String>,
) -> Result<ReduceReport, String> {
    let mut oracle = Oracle {
        f: is_failing,
        calls: 0,
        error: None,
        last_reproduced: String::new(),
    };
    oracle.calls += 1;
    match (oracle.f)(original)? {
        Verdict::Reproduced => original.clone_into(&mut oracle.last_reproduced),
        Verdict::NotReproduced => {
            return Err("原始用例未复现失败（校验判定为不复现），无法缩减".to_owned())
        }
        Verdict::Unresolved => {
            return Err("原始用例无法判定（参考端给不出可信答案），无法缩减".to_owned())
        }
    }

    let mut current = original.to_owned();
    let layers: [Layer; 4] = [
        reduce_body_blocks,
        reduce_style_rules,
        reduce_style_declarations,
        reduce_body_text_segments,
    ];

    // 不动点迭代：按「body 顶层块 → style 规则 → CSS 声明 → 正文文本片段」四层循环缩减。
    for _round in 0..4 {
        let before_len = current.len();
        for layer in layers {
            let next = layer(&current, &mut |c: &str| oracle.check(c));
            // 层函数重新拼接时可能只改了空白而没有被校验过；只接受确认复现的结果。
            if next != current && oracle.check(&next) {
                current = next;
            }
            if let Some(e) = oracle.error.take() {
                return Err(format!("校验工具出错，缩减中止：{e}"));
            }
        }
        if current.len() == before_len {
            break;
        }
    }

    let (inferred_script, inferred_features) = classify_html(&current);
    let minimized_html = set_features_meta(&current, &inferred_features);
    Ok(ReduceReport {
        original_bytes: original.len(),
        minimized_bytes: minimized_html.len(),
        original_lines: original.lines().count(),
        minimized_lines: minimized_html.lines().count(),
        oracle_calls: oracle.calls,
        inferred_script,
        inferred_features,
        minimized_html,
    })
}

type Layer = fn(&str, &mut dyn FnMut(&str) -> bool) -> String;

fn ddmin<T: Clone>(items: Vec<T>, test: &mut impl FnMut(&[T]) -> bool) -> Vec<T> {
    let mut current = items;
    if current.is_empty() {
        return current;
    }
    let mut n: usize = 2;

    while current.len() >= 2 {
        let chunk_size = current.len().div_ceil(n);
        let mut reduced = false;

        // 1. 尝试仅保留某一个分块（快速大幅缩减）。
        let mut start: usize = 0;
        while start < current.len() {
            let end = (start + chunk_size).min(current.len());
            let subset = &current[start..end];
            if subset.len() < current.len() && test(subset) {
                current = subset.to_vec();
                n = 2;
                reduced = true;
                break;
            }
            start = end;
        }
        if reduced {
            continue;
        }

        // 2. 尝试删掉某一个分块（保留补集）。
        start = 0;
        while start < current.len() {
            let end = (start + chunk_size).min(current.len());
            let mut complement = Vec::with_capacity(current.len() - (end - start));
            complement.extend_from_slice(&current[..start]);
            complement.extend_from_slice(&current[end..]);
            if !complement.is_empty() && test(&complement) {
                current = complement;
                n = (n - 1).max(2);
                reduced = true;
                break;
            }
            start = end;
        }
        if reduced {
            continue;
        }

        if n >= current.len() {
            break;
        }
        n = (n * 2).min(current.len());
    }

    // 单元素时尝试完全清空。
    if current.len() == 1 && test(&[]) {
        return Vec::new();
    }
    current
}

/// 在 `html` 里找第一个 `open_tag`（如 `<div class="stage">`）并返回其内容区间；
/// 按同名标签的嵌套深度配对结束标签，不会把内层 `</div>` 当成外层的结束。
fn find_balanced_inner(html: &str, open_tag: &str) -> Option<(usize, usize)> {
    let name: String = open_tag
        .trim_start_matches('<')
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    if name.is_empty() {
        return None;
    }
    let open_pos = html.find(open_tag)?;
    let inner_start = open_pos + open_tag.len();
    let open_pat = format!("<{name}");
    let close_pat = format!("</{name}>");
    let mut depth: usize = 1;
    let mut i = inner_start;
    loop {
        let rest = &html[i..];
        let next_close = rest.find(&close_pat)?;
        match find_open_tag(rest, &open_pat) {
            Some(o) if o < next_close => {
                depth += 1;
                i += o + open_pat.len();
            }
            _ => {
                depth -= 1;
                if depth == 0 {
                    return Some((inner_start, i + next_close));
                }
                i += next_close + close_pat.len();
            }
        }
    }
}

/// 找 `<name` 且后面紧跟空白、`>` 或 `/` 的位置（排除 `<divx` 之类）。
fn find_open_tag(s: &str, open_pat: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(p) = s[from..].find(open_pat) {
        let at = from + p;
        let after = s[at + open_pat.len()..].chars().next();
        if matches!(after, Some(c) if c.is_whitespace() || c == '>' || c == '/') {
            return Some(at);
        }
        from = at + open_pat.len();
    }
    None
}

fn reduce_body_blocks(html: &str, check: &mut dyn FnMut(&str) -> bool) -> String {
    let Some((start, end)) = find_balanced_inner(html, "<body>") else {
        return html.to_owned();
    };
    let prefix = &html[..start];
    let suffix = &html[end..];
    let inner = html[start..end].trim();

    // 若外层有 `<div class="stage">...</div>`，同时尝试拆壳与缩减内部行。
    if let Some((st, en)) = find_balanced_inner(inner, "<div class=\"stage\">") {
        let stage_inner = &inner[st..en];
        let unwrapped = format!("{prefix}\n{}\n{suffix}", stage_inner.trim());
        if check(&unwrapped) {
            return reduce_lines_in_range(&unwrapped, check);
        }
        let lines: Vec<String> = stage_inner
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect();
        let build = |cand: &[String]| {
            format!(
                "{prefix}\n<div class=\"stage\">\n{}\n</div>\n{suffix}",
                cand.join("\n")
            )
        };
        let kept = ddmin(lines, &mut |cand| check(&build(cand)));
        return build(&kept);
    }

    reduce_lines_in_range(html, check)
}

fn reduce_lines_in_range(html: &str, check: &mut dyn FnMut(&str) -> bool) -> String {
    let Some((start, end)) = find_balanced_inner(html, "<body>") else {
        return html.to_owned();
    };
    let prefix = &html[..start];
    let suffix = &html[end..];
    let lines: Vec<String> = html[start..end]
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    let build = |cand: &[String]| {
        if cand.is_empty() {
            format!("{prefix}\n{suffix}")
        } else {
            format!("{prefix}\n{}\n{suffix}", cand.join("\n"))
        }
    };
    let kept = ddmin(lines, &mut |cand| check(&build(cand)));
    build(&kept)
}

fn reduce_style_rules(html: &str, check: &mut dyn FnMut(&str) -> bool) -> String {
    let Some((start, end)) = find_balanced_inner(html, "<style>") else {
        return html.to_owned();
    };
    let prefix = &html[..start];
    let suffix = &html[end..];
    let rules = split_css_rules(&html[start..end]);
    if rules.is_empty() {
        return html.to_owned();
    }
    let build = |cand: &[String]| format!("{prefix}\n{}\n{suffix}", cand.join("\n"));
    let kept = ddmin(rules, &mut |cand| check(&build(cand)));
    build(&kept)
}

fn reduce_style_declarations(html: &str, check: &mut dyn FnMut(&str) -> bool) -> String {
    let Some((start, end)) = find_balanced_inner(html, "<style>") else {
        return html.to_owned();
    };
    let prefix = &html[..start];
    let suffix = &html[end..];
    let mut rules = split_css_rules(&html[start..end]);
    for idx in 0..rules.len() {
        let Some((sel, body)) = split_rule_parts(&rules[idx]) else {
            continue;
        };
        let decls: Vec<String> = body
            .split(';')
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(str::to_owned)
            .collect();
        if decls.len() <= 1 {
            continue;
        }
        let sel_owned = sel.to_owned();
        let before_rules = rules[..idx].to_vec();
        let after_rules = rules[idx + 1..].to_vec();
        let kept = ddmin(decls, &mut |cand| {
            let mut rebuilt: Vec<String> =
                Vec::with_capacity(before_rules.len() + 1 + after_rules.len());
            rebuilt.extend(before_rules.iter().cloned());
            if !cand.is_empty() {
                rebuilt.push(format!("{sel_owned} {{ {}; }}", cand.join("; ")));
            }
            rebuilt.extend(after_rules.iter().cloned());
            let candidate = format!("{prefix}\n{}\n{suffix}", rebuilt.join("\n"));
            check(&candidate)
        });
        if kept.is_empty() {
            rules[idx].clear();
        } else {
            rules[idx] = format!("{sel_owned} {{ {}; }}", kept.join("; "));
        }
    }
    let final_rules: Vec<String> = rules.into_iter().filter(|r| !r.is_empty()).collect();
    format!("{prefix}\n{}\n{suffix}", final_rules.join("\n"))
}

/// 在保留 HTML 标签平衡的前提下，对 `<body>` 内部纯文本片段按「文本原子」做 `ddmin` 缩减：
/// 原子是扩展字素簇（UAX #29）或完整的字符引用（`&shy;` 等），不会切出半个簇或半个实体。
fn reduce_body_text_segments(html: &str, check: &mut dyn FnMut(&str) -> bool) -> String {
    let Some((start, end)) = find_balanced_inner(html, "<body>") else {
        return html.to_owned();
    };
    let prefix = &html[..start];
    let suffix = &html[end..];
    let mut cur_segments = split_html_text_segments(&html[start..end]);
    if cur_segments.is_empty() {
        return html.to_owned();
    }

    for idx in 0..cur_segments.len() {
        let (is_tag, ref content) = cur_segments[idx];
        if is_tag {
            continue;
        }
        let atoms: Vec<String> = text_atoms(content).into_iter().map(str::to_owned).collect();
        if atoms.iter().filter(|a| !a.trim().is_empty()).count() <= 2 {
            continue;
        }
        let before: String = cur_segments[..idx]
            .iter()
            .map(|(_, s)| s.as_str())
            .collect();
        let after: String = cur_segments[idx + 1..]
            .iter()
            .map(|(_, s)| s.as_str())
            .collect();

        let kept = ddmin(atoms, &mut |cand| {
            let mid: String = cand.concat();
            check(&format!("{prefix}{before}{mid}{after}{suffix}"))
        });
        cur_segments[idx].1 = kept.concat();
    }
    let rebuilt_body: String = cur_segments.iter().map(|(_, s)| s.as_str()).collect();
    format!("{prefix}{rebuilt_body}{suffix}")
}

/// 把 HTML 文本切成不可再分的原子：完整字符引用（`&shy;`、`&#173;`、`&#xAD;`）
/// 或扩展字素簇。截断、缩减都以原子为单位。
pub fn text_atoms(text: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(len) = char_ref_len(rest) {
            out.push(&rest[..len]);
            rest = &rest[len..];
            continue;
        }
        let first_len = rest.chars().next().map_or(1, char::len_utf8);
        let end = rest[first_len..]
            .find('&')
            .map_or(rest.len(), |p| p + first_len);
        out.extend(rest[..end].graphemes(true));
        rest = &rest[end..];
    }
    out
}

/// `s` 以完整字符引用开头时返回其字节长度。
fn char_ref_len(s: &str) -> Option<usize> {
    let body = s.strip_prefix('&')?;
    let semi = body.find(';')?;
    let name = &body[..semi];
    let valid = !name.is_empty()
        && name.len() <= 32
        && (name.chars().all(|c| c.is_ascii_alphanumeric())
            || name
                .strip_prefix('#')
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric())));
    valid.then_some(semi + 2)
}

fn split_css_rules(css: &str) -> Vec<String> {
    let mut rules: Vec<String> = Vec::new();
    let mut depth: usize = 0;
    let mut start: usize = 0;
    for (i, ch) in css.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let rule = css[start..=i].trim();
                    if !rule.is_empty() {
                        rules.push(rule.to_owned());
                    }
                    start = i + 1;
                }
            }
            _ => {}
        }
    }
    rules
}
fn split_rule_parts(rule: &str) -> Option<(&str, &str)> {
    let open = rule.find('{')?;
    let close = rule.rfind('}')?;
    if close <= open {
        return None;
    }
    Some((rule[..open].trim(), rule[open + 1..close].trim()))
}

/// 将 HTML 片段拆成 `(是否为标签, 文本)` 序列，确保文本缩减绝不破坏 `<...>` 标签结构。
fn split_html_text_segments(body: &str) -> Vec<(bool, String)> {
    let mut out: Vec<(bool, String)> = Vec::new();
    let mut rest = body;
    while !rest.is_empty() {
        if rest.starts_with('<') {
            if let Some(gt) = rest.find('>') {
                out.push((true, rest[..=gt].to_owned()));
                rest = &rest[gt + 1..];
            } else {
                out.push((true, rest.to_owned()));
                break;
            }
        } else if let Some(lt) = rest.find('<') {
            out.push((false, rest[..lt].to_owned()));
            rest = &rest[lt..];
        } else {
            out.push((false, rest.to_owned()));
            break;
        }
    }
    out
}

/// T0 文字登记的特性，与 `conformance/scripts.toml` 一致（测试守卫两者相等）。
/// [`classify_html`] 只会输出这里登记过的「文字/特性」，保证归档用例的格子都在 `ratchet.json` 里。
pub const T0_FEATURES: [(&str, &[&str]); 8] = [
    (
        "latin",
        &[
            "line-break",
            "hyphens",
            "combining-marks",
            "text-transform",
            "text-decoration",
            "text-decoration-geometry",
            "text-stroke",
            "letter-word-spacing",
            "text-align-justify",
            "text-wrap-balance",
            "text-wrap-pretty",
            "max-inline-size",
            "opentype-features",
            "font-matching",
            "positioning",
            "overflow-clip",
            "scrollbar-gutter",
            "text-overflow",
            "line-clamp",
            "containment",
        ],
    ),
    (
        "cyrillic",
        &[
            "line-break",
            "hyphens",
            "combining-marks",
            "text-decoration",
        ],
    ),
    (
        "arabic",
        &[
            "bidi",
            "joining",
            "marks",
            "line-break",
            "text-align-justify",
            "numerals",
            "unicode-bidi",
        ],
    ),
    (
        "thai",
        &["dictionary-line-break", "marks", "text-align-justify"],
    ),
    (
        "japanese",
        &[
            "horizontal",
            "vertical",
            "ruby",
            "vertical-ruby",
            "kinsoku",
            "punctuation-trim",
            "tate-chu-yoko",
            "text-orientation",
            "sideways-writing-mode",
            "emphasis-marks",
            "emphasis-styles",
            "vertical-decoration",
            "font-fallback",
            "text-wrap-balance",
            "text-wrap-pretty",
            "orthogonal-max-inline-size",
            "counter-styles",
            "line-edge-trim",
            "text-autospace",
            "text-align-justify",
            "opentype-features",
            "text-overflow",
            "line-clamp",
        ],
    ),
    (
        "han-simplified",
        &[
            "horizontal",
            "vertical",
            "ruby",
            "kinsoku",
            "punctuation-trim",
            "font-fallback",
            "counter-styles",
            "line-edge-trim",
            "text-autospace",
            "text-align-justify",
        ],
    ),
    (
        "han-traditional",
        &[
            "horizontal",
            "vertical",
            "punctuation-centered",
            "ruby",
            "kinsoku",
            "font-fallback",
            "counter-styles",
            "line-edge-trim",
            "text-autospace",
            "text-align-justify",
        ],
    ),
    (
        "hangul",
        &[
            "horizontal",
            "vertical",
            "word-break-keep-all",
            "line-break",
            "font-fallback",
            "counter-styles",
        ],
    ),
];

/// 按 HTML 的实际内容推断归属文字与特性清单。
///
/// 这是特性的唯一来源：[`generate_case`] 生成时、[`reduce_html`] 缩减后、归档进
/// `corpus/fuzz/` 时都用它，并把结果写进 `<meta name="fl-features">`。推断只看内容
/// （样式表与 `style` 属性里的 CSS、`<body>` 里的可见文字与标签），忽略已有的
/// `fl-features` 声明，所以缩减掉的特性不会再被声明。
pub fn classify_html(html: &str) -> (String, Vec<String>) {
    let html = strip_features_meta(html);
    let script = T0_SCRIPTS
        .iter()
        .find(|&&s| html.contains(&format!("--fl-font-{s})")))
        .copied()
        .or_else(|| infer_script_from_lang(&html))
        .unwrap_or("latin");
    let registered: &[&str] = T0_FEATURES
        .iter()
        .find(|(s, _)| *s == script)
        .map_or(&[], |(_, f)| *f);

    let css = css_sources(&html);
    let body = body_inner(&html);
    let text = visible_text(body);
    let has_text = !text.trim().is_empty();
    let has = |pred: fn(char) -> bool| text.chars().any(pred);

    let mut features: BTreeSet<&str> = BTreeSet::new();
    let vertical =
        css_has(&css, "writing-mode", "vertical") || css_has(&css, "writing-mode", "sideways");
    if has_text {
        features.insert(if vertical { "vertical" } else { "horizontal" });
        features.insert("line-break");
        features.insert("dictionary-line-break");
    }
    if contains_open_tag(body, "ruby") {
        // 竖排 ruby 只在登记了 vertical-ruby 的文字上单列格子，其余文字仍计入 ruby。
        if vertical && registered.contains(&"vertical-ruby") {
            features.insert("vertical-ruby");
        } else {
            features.insert("ruby");
        }
    }
    if css_has(&css, "line-break", "") {
        features.insert("kinsoku");
    }
    if has(is_cjk_punctuation) {
        features.insert("punctuation-trim");
        features.insert("punctuation-centered");
    }
    if css_has(&css, "writing-mode", "sideways") {
        features.insert("sideways-writing-mode");
    }
    if css_has(&css, "text-orientation", "") {
        features.insert("text-orientation");
    }
    if css_has(&css, "max-inline-size", "") {
        // 竖排里块的行内轴与水平包含块正交：只在登记了 orthogonal-max-inline-size 的文字上单列。
        features.insert(
            if vertical && registered.contains(&"orthogonal-max-inline-size") {
                "orthogonal-max-inline-size"
            } else {
                "max-inline-size"
            },
        );
    }
    if css_has(&css, "font-kerning", "")
        || css_has(&css, "font-feature-settings", "")
        || css_has(&css, "font-variant", "")
        || [
            "caps",
            "ligatures",
            "numeric",
            "east-asian",
            "position",
            "alternates",
        ]
        .iter()
        .any(|p| css_has(&css, &format!("font-variant-{p}"), ""))
    {
        features.insert("opentype-features");
    }
    if css_has(&css, "unicode-bidi", "")
        || ["bdi", "bdo"].iter().any(|t| contains_open_tag(body, t))
    {
        features.insert("unicode-bidi");
    }
    if css_has(&css, "list-style-type", "")
        || css_has(&css, "list-style", "")
        || css.contains("counter(")
        || css.contains("counters(")
        || css.contains("@counter-style")
    {
        features.insert("counter-styles");
    }
    if css_has(&css, "text-spacing-trim", "") || css_has(&css, "text-spacing", "") {
        features.insert("line-edge-trim");
    }
    if css_has(&css, "text-autospace", "") || css_has(&css, "text-spacing", "") {
        features.insert("text-autospace");
    }
    if css_has(&css, "text-combine-upright", "") {
        features.insert("tate-chu-yoko");
    }
    if css_has(&css, "text-emphasis", "") {
        features.insert("emphasis-marks");
    }
    // 着重号的形状 / 填充 / 字符串与位置组合由两个长写属性给出。
    if css_has(&css, "text-emphasis-style", "") || css_has(&css, "text-emphasis-position", "") {
        features.insert("emphasis-styles");
    }
    // 字体匹配的输入（CSS Fonts 4 §5.2 的字重、宽度、倾斜请求与可变轴、光学尺寸、合成开关）。
    if [
        "font-weight",
        "font-stretch",
        "font-style",
        "font-variation-settings",
        "font-optical-sizing",
        "font-synthesis",
        "font-synthesis-weight",
        "font-synthesis-style",
    ]
    .iter()
    .any(|p| css_has(&css, p, ""))
    {
        features.insert("font-matching");
    }
    if css_has(&css, "-webkit-text-stroke", "") || css_has(&css, "-webkit-text-stroke-width", "") {
        features.insert("text-stroke");
    }
    if has(|c| c.is_ascii_alphanumeric()) {
        features.insert("font-fallback");
    }
    if css_has(&css, "word-break", "keep-all") {
        features.insert("word-break-keep-all");
    }
    if css_has(&css, "hyphens", "auto") || text.contains("&shy;") || text.contains('\u{ad}') {
        features.insert("hyphens");
    }
    if has(is_diacritic_letter) {
        features.insert("combining-marks");
    }
    if css_has(&css, "text-transform", "") {
        features.insert("text-transform");
    }
    if css_has(&css, "text-decoration", "")
        || ["u", "s", "del", "ins"]
            .iter()
            .any(|t| contains_open_tag(body, t))
    {
        features.insert("text-decoration");
        // 竖排里的装饰线（over / under 互换、left / right）只在登记了竖排装饰格子的文字上单列。
        if vertical {
            features.insert("vertical-decoration");
        }
    }
    // 装饰几何：粗细、偏移、线型与 skip-ink 的长写属性（Blink DecorationGeometry）。
    if [
        "text-decoration-thickness",
        "text-underline-offset",
        "text-decoration-style",
        "text-decoration-skip-ink",
    ]
    .iter()
    .any(|p| css_has(&css, p, ""))
    {
        features.insert("text-decoration-geometry");
    }
    if css_has(&css, "letter-spacing", "") || css_has(&css, "word-spacing", "") {
        features.insert("letter-word-spacing");
    }
    if css_has(&css, "text-align", "justify") {
        features.insert("text-align-justify");
    }
    if css_has(&css, "text-wrap", "balance") || css_has(&css, "text-wrap-style", "balance") {
        features.insert("text-wrap-balance");
    }
    if css_has(&css, "text-wrap", "pretty") || css_has(&css, "text-wrap-style", "pretty") {
        features.insert("text-wrap-pretty");
    }
    // 定位与溢出（positioning 分支登记的特性）：按 CSS 声明推断。
    if ["relative", "absolute", "fixed", "sticky"]
        .iter()
        .any(|v| css_has(&css, "position", v))
    {
        features.insert("positioning");
    }
    if ["overflow", "overflow-x", "overflow-y"]
        .iter()
        .any(|p| css_has(&css, p, "clip") || css_has(&css, p, "hidden"))
        || css_has(&css, "overflow-clip-margin", "")
    {
        features.insert("overflow-clip");
    }
    if css_has(&css, "scrollbar-gutter", "stable") || css_has(&css, "scrollbar-width", "") {
        features.insert("scrollbar-gutter");
    }
    if css_has(&css, "text-overflow", "ellipsis")
        || css_has(&css, "text-overflow", "\"")
        || css_has(&css, "text-overflow", "'")
    {
        features.insert("text-overflow");
    }
    if css_has(&css, "-webkit-line-clamp", "") {
        features.insert("line-clamp");
    }
    if css_has(&css, "contain", "")
        || css_has(&css, "content-visibility", "auto")
        || css_has(&css, "content-visibility", "hidden")
        || css_has(&css, "contain-intrinsic-size", "")
    {
        features.insert("containment");
    }
    if has(is_arabic_letter) {
        features.insert("joining");
        features.insert("bidi");
    }
    if html.contains("dir=\"rtl\"") {
        features.insert("bidi");
    }
    if has(is_arabic_mark) || has(is_thai_mark) {
        features.insert("marks");
    }
    if has(|c| c.is_ascii_digit() || ('\u{660}'..='\u{669}').contains(&c)) {
        features.insert("numerals");
    }

    let out: Vec<String> = registered
        .iter()
        .filter(|f| features.contains(**f))
        .map(|f| (*f).to_owned())
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect();
    (script.to_owned(), out)
}

/// 把 `<meta name="fl-features">` 的内容改成 `features`；没有这个 meta 就插到 `<head>` 开头。
pub fn set_features_meta(html: &str, features: &[String]) -> String {
    let content = features.join(",");
    const OPEN: &str = "<meta name=\"fl-features\"";
    if let Some(pos) = html.find(OPEN) {
        if let Some(end_rel) = html[pos..].find('>') {
            let end = pos + end_rel + 1;
            let tag = format!("<meta name=\"fl-features\" content=\"{content}\">");
            return format!("{}{tag}{}", &html[..pos], &html[end..]);
        }
    }
    let tag = format!("\n<meta name=\"fl-features\" content=\"{content}\">");
    if let Some(head) = html.find("<head>") {
        let at = head + "<head>".len();
        return format!("{}{tag}{}", &html[..at], &html[at..]);
    }
    html.to_owned()
}

fn strip_features_meta(html: &str) -> String {
    const OPEN: &str = "<meta name=\"fl-features\"";
    match html.find(OPEN) {
        Some(pos) => match html[pos..].find('>') {
            Some(end_rel) => format!("{}{}", &html[..pos], &html[pos + end_rel + 1..]),
            None => html[..pos].to_owned(),
        },
        None => html.to_owned(),
    }
}

/// 全部 `<style>` 内容与 `style="..."` 属性值，用于 CSS 特性检测（不会误读正文里的字样）。
fn css_sources(html: &str) -> String {
    let mut css = String::new();
    let mut rest = html;
    while let Some((s, e)) = find_balanced_inner(rest, "<style>") {
        css.push_str(&rest[s..e]);
        css.push('\n');
        rest = &rest[e..];
    }
    let mut rest = html;
    while let Some(p) = rest.find("style=\"") {
        let v = &rest[p + 7..];
        let end = v.find('"').unwrap_or(v.len());
        css.push_str(&v[..end]);
        css.push(';');
        rest = &v[end..];
    }
    css.to_ascii_lowercase()
}

/// `css` 里是否有声明 `prop: <以 value_prefix 开头的值>`（`value_prefix` 为空表示任意值）。
/// 属性名按完整标识符匹配（`line-break` 不会匹配 `dictionary-line-break`）。
fn css_has(css: &str, prop: &str, value_prefix: &str) -> bool {
    let mut from = 0;
    while let Some(p) = css[from..].find(prop) {
        let at = from + p;
        from = at + prop.len();
        let before_ok = css[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '-'));
        if !before_ok {
            continue;
        }
        let after = css[from..].trim_start();
        let Some(value) = after.strip_prefix(':') else {
            continue;
        };
        let value = value.trim_start();
        if value.starts_with(value_prefix) && !value.starts_with("none") {
            return true;
        }
    }
    false
}

fn body_inner(html: &str) -> &str {
    let Some(open) = find_open_tag(html, "<body") else {
        return "";
    };
    let Some(gt) = html[open..].find('>') else {
        return "";
    };
    let start = open + gt + 1;
    let end = html[start..]
        .rfind("</body>")
        .map_or(html.len(), |p| start + p);
    &html[start..end]
}

/// 去掉标签与 `<style>` / `<script>` 内容后的文字（字符引用保持原样）。
fn visible_text(body: &str) -> String {
    let mut cleaned = body.to_owned();
    for tag in ["style", "script"] {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        while let Some(s) = find_open_tag(&cleaned, &open) {
            let end = cleaned[s..]
                .find(&close)
                .map_or(cleaned.len(), |e| s + e + close.len());
            cleaned.replace_range(s..end, "");
        }
    }
    split_html_text_segments(&cleaned)
        .into_iter()
        .filter(|(is_tag, _)| !is_tag)
        .map(|(_, s)| s)
        .collect()
}

fn contains_open_tag(html: &str, name: &str) -> bool {
    find_open_tag(html, &format!("<{name}")).is_some()
}

fn is_cjk_punctuation(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{303F}' | '\u{FF01}'..='\u{FF0F}' | '\u{FF1A}'..='\u{FF1F}' | '\u{201C}' | '\u{201D}' | '\u{2018}' | '\u{2019}')
}

fn is_diacritic_letter(c: char) -> bool {
    matches!(c,
        '\u{0300}'..='\u{036F}'          // 组合附加符
        | '\u{00C0}'..='\u{00D6}' | '\u{00D8}'..='\u{00F6}' | '\u{00F8}'..='\u{024F}' // 拉丁带附加符
        | '\u{1E00}'..='\u{1EFF}'        // 拉丁扩展附加（越南语）
        | '\u{0400}'..='\u{040F}' | '\u{0450}'..='\u{045F}' // 西里尔带附加符
        | '\u{0419}' | '\u{0439}') // Й й
}

fn is_arabic_letter(c: char) -> bool {
    matches!(c, '\u{0620}'..='\u{064A}' | '\u{0671}'..='\u{06D3}')
}

fn is_arabic_mark(c: char) -> bool {
    matches!(c, '\u{064B}'..='\u{065F}' | '\u{0670}')
}

fn is_thai_mark(c: char) -> bool {
    matches!(c, '\u{0E31}' | '\u{0E34}'..='\u{0E3A}' | '\u{0E47}'..='\u{0E4E}')
}

fn infer_script_from_lang(html: &str) -> Option<&'static str> {
    let lower = html.to_ascii_lowercase();
    for (pat, script) in [
        ("lang=\"ja\"", "japanese"),
        ("lang=\"zh-cn\"", "han-simplified"),
        ("lang=\"zh-hk\"", "han-traditional"),
        ("lang=\"ko\"", "hangul"),
        ("lang=\"ar\"", "arabic"),
        ("lang=\"th\"", "thai"),
        ("lang=\"ru\"", "cyrillic"),
    ] {
        if lower.contains(pat) {
            return Some(script);
        }
    }
    None
}

/// 把 `html` 里相对 `from_dir` 的资源引用（`href` / `src` 属性与 CSS `url()`）改写成相对 `to_dir`，
/// 让用例挪到别的目录后仍能解析到同一份字体与资源。绝对 URL、`data:`、`#片段` 原样保留。
pub fn rebase_relative_urls(html: &str, from_dir: &Path, to_dir: &Path) -> Result<String, String> {
    let from_dir = std::path::absolute(from_dir).map_err(|e| e.to_string())?;
    let to_dir = std::path::absolute(to_dir).map_err(|e| e.to_string())?;
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    loop {
        let next = ["href=\"", "src=\"", "url(\"", "url('", "url("]
            .iter()
            .filter_map(|p| rest.find(p).map(|i| (i, *p)))
            .min_by_key(|(i, p)| (*i, std::cmp::Reverse(p.len())));
        let Some((i, pat)) = next else {
            out.push_str(rest);
            break;
        };
        let value_start = i + pat.len();
        let terminator = match pat.chars().last() {
            Some('"') => '"',
            Some('\'') => '\'',
            _ => ')',
        };
        let Some(len) = rest[value_start..].find(terminator) else {
            out.push_str(rest);
            break;
        };
        let value = &rest[value_start..value_start + len];
        out.push_str(&rest[..value_start]);
        if is_relative_url(value) {
            let target = normalize_path(&from_dir.join(value));
            let rel = relative_path(&to_dir, &target).ok_or_else(|| {
                format!("资源 {value} 与归档目录不在同一个盘上，无法改写为相对路径")
            })?;
            out.push_str(&rel);
        } else {
            out.push_str(value);
        }
        rest = &rest[value_start + len..];
    }
    Ok(out)
}

fn is_relative_url(v: &str) -> bool {
    let v = v.trim();
    if v.is_empty() || v.starts_with('#') || v.starts_with('/') || v.starts_with('\\') {
        return false;
    }
    // 第一个 `/` 之前出现 `:` 的是带 scheme 的 URL（http:、file:、data:）或盘符路径，不是相对路径。
    match v.find(':') {
        Some(colon) => v.find('/').is_some_and(|slash| slash < colon),
        None => true,
    }
}

fn normalize_path(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `to` 相对目录 `from_dir` 的路径（`/` 分隔）；两者不在同一根（如不同盘符）时返回 `None`。
pub fn relative_path(from_dir: &Path, to: &Path) -> Option<String> {
    let from = normalize_path(from_dir);
    let to = normalize_path(to);
    let fc: Vec<Component> = from.components().collect();
    let tc: Vec<Component> = to.components().collect();
    if fc.first() != tc.first() {
        return None;
    }
    let common = fc.iter().zip(&tc).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<String> = vec!["..".to_owned(); fc.len() - common];
    parts.extend(
        tc[common..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );
    Some(parts.join("/"))
}

/// 把缩减后的最小复现归档进 `<corpus>/fuzz/<文字>/`：按内容重新推断特性写回 `fl-features`，
/// 把相对资源路径从原用例目录改写到归档目录，文件名取内容哈希（同一最小复现不会重复收录）。
pub fn archive_reduced(
    html: &str,
    source_dir: &Path,
    corpus_dir: &Path,
) -> Result<PathBuf, String> {
    let (script, features) = classify_html(html);
    let dir = corpus_dir.join("fuzz").join(&script);
    fs::create_dir_all(&dir).map_err(|e| format!("创建目录 {} 失败：{e}", dir.display()))?;
    let rebased = rebase_relative_urls(html, source_dir, &dir)?;
    let final_html = set_features_meta(&rebased, &features);
    let archived = dir.join(format!("reduced-{:016x}.html", hash_str(&final_html)));
    fs::write(&archived, &final_html)
        .map_err(|e| format!("归档失败 {}：{e}", archived.display()))?;
    Ok(archived)
}

fn hash_str(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}
