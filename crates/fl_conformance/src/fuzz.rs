//! CSS 子集模糊用例生成器与自动 delta 缩减器（Issue #7）。
//!
//! - [`generate_case`]：基于确定性 PRNG（SplitMix64）按 T0 文字与引擎支持的 HTML/CSS 子集生成用例，
//!   只引用 `conformance/fonts/fonts.css` 的锁定字体变量（`var(--fl-font-<文字>)`），不落入系统字体。
//! - [`reduce_html`]：对复现失败的 HTML/CSS 用例执行多层 Zeller Delta Debugging（`ddmin`）：
//!   依次在 `<body>` 顶层块、`<style>` 规则、CSS 声明与正文文本片段四个层级缩减到 1-minimal 最小复现。

use std::collections::BTreeSet;

use serde::Serialize;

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
    let mut features: BTreeSet<String> = BTreeSet::new();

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
        features.insert("vertical".to_owned());
    } else {
        rules.push(format!(
            ".stage {{ width: {}em; border: 1px solid #888; padding: {}px; }}",
            rng.pick(&[11, 14, 18, 22]),
            rng.pick(&[4, 8])
        ));
        if profile.supports_vertical {
            features.insert("horizontal".to_owned());
        } else if script == "thai" {
            features.insert("dictionary-line-break".to_owned());
        } else {
            features.insert("line-break".to_owned());
        }
    }

    if profile.rtl {
        features.insert("bidi".to_owned());
        features.insert("joining".to_owned());
        features.insert("marks".to_owned());
        features.insert("numerals".to_owned());
    }
    if script == "thai" {
        features.insert("marks".to_owned());
    }
    if script == "latin" || script == "cyrillic" {
        features.insert("combining-marks".to_owned());
    }
    if script == "han-traditional" {
        features.insert("punctuation-centered".to_owned());
    }

    let mut p_decls: Vec<String> = vec![format!("margin: {}px 0", rng.pick(&[4, 8, 12]))];
    if rng.chance(1, 3)
        && !is_vertical
        && (script == "latin" || script == "arabic" || script == "thai")
    {
        p_decls.push("text-align: justify".to_owned());
        features.insert("text-align-justify".to_owned());
    } else if rng.chance(1, 3) {
        p_decls.push(format!(
            "text-align: {}",
            rng.pick(&["start", "center", "end"])
        ));
    }
    if (script == "latin" || script == "cyrillic") && rng.chance(1, 2) {
        p_decls.push("hyphens: auto".to_owned());
        features.insert("hyphens".to_owned());
    }
    if profile.supports_cjk_kinsoku && rng.chance(1, 2) {
        p_decls.push(format!(
            "line-break: {}",
            rng.pick(&["strict", "normal", "loose"])
        ));
        features.insert("kinsoku".to_owned());
        if script != "han-traditional" {
            features.insert("punctuation-trim".to_owned());
        }
    }
    if script == "hangul" && rng.chance(1, 2) {
        p_decls.push("word-break: keep-all".to_owned());
        features.insert("word-break-keep-all".to_owned());
    }
    if script == "latin" && rng.chance(1, 3) {
        p_decls.push(format!(
            "letter-spacing: {}",
            rng.pick(&["0.05em", "0.15em"])
        ));
        features.insert("letter-word-spacing".to_owned());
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
        features.insert("text-decoration".to_owned());
    }

    let use_emphasis = script == "japanese" && rng.chance(1, 2);
    if use_emphasis {
        rules.push(".em { text-emphasis: filled sesame; }".to_owned());
        features.insert("emphasis-marks".to_owned());
    }

    let use_tcy = script == "japanese" && is_vertical && rng.chance(1, 2);
    if use_tcy {
        rules.push(".tcy { text-combine-upright: all; }".to_owned());
        features.insert("tate-chu-yoko".to_owned());
    }

    let block_count = 2 + rng.range(3);
    let mut body_blocks: Vec<String> = Vec::with_capacity(block_count + 2);
    for idx in 0..block_count {
        if profile.supports_ruby && idx == 1 && rng.chance(2, 3) {
            let snip = *rng.pick(profile.ruby_snippets);
            body_blocks.push(format!("<p class=\"blk\">{snip}</p>"));
            features.insert(if is_vertical && script == "japanese" {
                "vertical-ruby".to_owned()
            } else {
                "ruby".to_owned()
            });
            if script != "japanese" {
                features.insert("font-fallback".to_owned());
            }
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
            features.insert("text-transform".to_owned());
            continue;
        }
        if matches!(
            script,
            "japanese" | "han-simplified" | "han-traditional" | "hangul"
        ) && (content.contains("2026")
            || content.contains("abc")
            || content.contains("keep-all"))
        {
            features.insert("font-fallback".to_owned());
        }
        body_blocks.push(format!("<p class=\"blk\">{content}</p>"));
    }

    if use_flex {
        let a = *rng.pick(profile.snippets);
        let b = *rng.pick(profile.snippets);
        let short_a: String = a.chars().take(12).collect();
        let short_b: String = b.chars().take(12).collect();
        body_blocks.push(format!(
            "<div class=\"row\"><span class=\"chip\">{short_a}</span><span class=\"chip\">{short_b}</span></div>"
        ));
    }

    let feature_list: Vec<String> = features.into_iter().collect();
    let dir_attr = if profile.rtl { " dir=\"rtl\"" } else { "" };
    let html = format!(
        "<!DOCTYPE html>\n\
<html lang=\"{}\"{dir_attr}>\n\
<head>\n\
<meta charset=\"utf-8\">\n\
<meta name=\"fl-features\" content=\"{}\">\n\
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
        feature_list.join(","),
        rules.join("\n"),
        body_blocks.join("\n"),
    );

    Ok(GeneratedCase {
        script: script.to_owned(),
        seed,
        features: feature_list,
        html,
    })
}

/// 层次化自动 delta 缩减（Zeller `ddmin`）：在保证 `is_failing` 仍返回 `true` 的前提下，
/// 将失败 HTML 用例缩减到最小可复现形态。
pub fn reduce_html(
    original: &str,
    mut is_failing: impl FnMut(&str) -> bool,
) -> Result<ReduceReport, String> {
    let mut oracle_calls: usize = 0;
    let mut check = |candidate: &str| -> bool {
        oracle_calls += 1;
        is_failing(candidate)
    };

    if !check(original) {
        return Err("原始用例未复现失败（校验谓词返回 false），无法缩减".to_owned());
    }

    let mut current = original.to_owned();

    // 不动点迭代：按「body 顶层块 → style 规则 → CSS 声明 → 正文文本片段」四层循环缩减。
    for _round in 0..4 {
        let before_len = current.len();

        current = reduce_body_blocks(&current, &mut check);
        current = reduce_style_rules(&current, &mut check);
        current = reduce_style_declarations(&current, &mut check);
        current = reduce_body_text_segments(&current, &mut check);

        if current.len() == before_len {
            break;
        }
    }

    let (inferred_script, inferred_features) = classify_html(&current);
    Ok(ReduceReport {
        original_bytes: original.len(),
        minimized_bytes: current.len(),
        original_lines: original.lines().count(),
        minimized_lines: current.lines().count(),
        oracle_calls,
        inferred_script,
        inferred_features,
        minimized_html: current,
    })
}

/// 通用 Zeller `ddmin` 算法：在 `items` 中求保持 `test` 为真的 1-minimal 子序列。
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

fn find_tag_inner_range(html: &str, open_tag: &str, close_tag: &str) -> Option<(usize, usize)> {
    let open_pos = html.find(open_tag)?;
    let inner_start = open_pos + open_tag.len();
    let rel_close = html[inner_start..].find(close_tag)?;
    Some((inner_start, inner_start + rel_close))
}

fn reduce_body_blocks(html: &str, check: &mut impl FnMut(&str) -> bool) -> String {
    let Some((start, end)) = find_tag_inner_range(html, "<body>", "</body>") else {
        return html.to_owned();
    };
    let prefix = &html[..start];
    let suffix = &html[end..];
    let inner = html[start..end].trim();

    // 若外层有 `<div class="stage">...</div>`，同时尝试拆壳与缩减内部行。
    if let Some((st, en)) = find_tag_inner_range(inner, "<div class=\"stage\">", "</div>") {
        let stage_inner = &inner[st..en];
        let unwrapped = format!("{prefix}\n{}\n{suffix}", stage_inner.trim());
        if check(&unwrapped) {
            return reduce_lines_in_range(&unwrapped, "<body>", "</body>", check);
        }
        let lines: Vec<String> = stage_inner
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect();
        let kept = ddmin(lines, &mut |cand| {
            let candidate = format!(
                "{prefix}\n<div class=\"stage\">\n{}\n</div>\n{suffix}",
                cand.join("\n")
            );
            check(&candidate)
        });
        return format!(
            "{prefix}\n<div class=\"stage\">\n{}\n</div>\n{suffix}",
            kept.join("\n")
        );
    }

    reduce_lines_in_range(html, "<body>", "</body>", check)
}

fn reduce_lines_in_range(
    html: &str,
    open_tag: &str,
    close_tag: &str,
    check: &mut impl FnMut(&str) -> bool,
) -> String {
    let Some((start, end)) = find_tag_inner_range(html, open_tag, close_tag) else {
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
    let kept = ddmin(lines, &mut |cand| {
        let candidate = if cand.is_empty() {
            format!("{prefix}\n{suffix}")
        } else {
            format!("{prefix}\n{}\n{suffix}", cand.join("\n"))
        };
        check(&candidate)
    });
    if kept.is_empty() {
        format!("{prefix}\n{suffix}")
    } else {
        format!("{prefix}\n{}\n{suffix}", kept.join("\n"))
    }
}

fn reduce_style_rules(html: &str, check: &mut impl FnMut(&str) -> bool) -> String {
    let Some((start, end)) = find_tag_inner_range(html, "<style>", "</style>") else {
        return html.to_owned();
    };
    let prefix = &html[..start];
    let suffix = &html[end..];
    let rules = split_css_rules(&html[start..end]);
    if rules.is_empty() {
        return html.to_owned();
    }
    let kept = ddmin(rules, &mut |cand| {
        let candidate = format!("{prefix}\n{}\n{suffix}", cand.join("\n"));
        check(&candidate)
    });
    format!("{prefix}\n{}\n{suffix}", kept.join("\n"))
}

fn reduce_style_declarations(html: &str, check: &mut impl FnMut(&str) -> bool) -> String {
    let Some((start, end)) = find_tag_inner_range(html, "<style>", "</style>") else {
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

/// 在保留 HTML 标签平衡的前提下，对 `<body>` 内部纯文本片段按字符块做 `ddmin` 缩减。
fn reduce_body_text_segments(html: &str, check: &mut impl FnMut(&str) -> bool) -> String {
    let Some((start, end)) = find_tag_inner_range(html, "<body>", "</body>") else {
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
        if is_tag || content.trim().chars().count() <= 2 {
            continue;
        }
        let chars: Vec<char> = content.chars().collect();
        let before: String = cur_segments[..idx]
            .iter()
            .map(|(_, s)| s.as_str())
            .collect();
        let after: String = cur_segments[idx + 1..]
            .iter()
            .map(|(_, s)| s.as_str())
            .collect();

        let kept = ddmin(chars, &mut |cand| {
            let mid: String = cand.iter().collect();
            let candidate = format!("{prefix}{before}{mid}{after}{suffix}");
            check(&candidate)
        });
        cur_segments[idx].1 = kept.into_iter().collect();
    }
    let rebuilt_body: String = cur_segments.iter().map(|(_, s)| s.as_str()).collect();
    format!("{prefix}{rebuilt_body}{suffix}")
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

/// 从缩减后的 HTML 推断归属文字与涉及特性，用于自动归档到 `conformance/corpus/fuzz/<文字>/`。
pub fn classify_html(html: &str) -> (String, Vec<String>) {
    let script = T0_SCRIPTS
        .iter()
        .find(|&&s| html.contains(&format!("--fl-font-{s}")))
        .copied()
        .or_else(|| infer_script_from_lang(html))
        .unwrap_or("latin")
        .to_owned();

    let mut features: BTreeSet<String> = BTreeSet::new();
    let vertical = html.contains("writing-mode: vertical");
    if vertical {
        features.insert("vertical".to_owned());
    }
    if html.contains("<ruby>") {
        features.insert(if vertical && script == "japanese" {
            "vertical-ruby".to_owned()
        } else {
            "ruby".to_owned()
        });
    }
    if html.contains("text-combine-upright") {
        features.insert("tate-chu-yoko".to_owned());
    }
    if html.contains("text-emphasis") {
        features.insert("emphasis-marks".to_owned());
    }
    if html.contains("hyphens:") || html.contains("&shy;") {
        features.insert("hyphens".to_owned());
    }
    if html.contains("text-align: justify") {
        features.insert("text-align-justify".to_owned());
    }
    if html.contains("text-decoration:") || html.contains("<u>") || html.contains("<s>") {
        features.insert("text-decoration".to_owned());
    }
    if html.contains("text-transform:") {
        features.insert("text-transform".to_owned());
    }
    if html.contains("letter-spacing:") || html.contains("word-spacing:") {
        features.insert("letter-word-spacing".to_owned());
    }
    if html.contains("word-break: keep-all") {
        features.insert("word-break-keep-all".to_owned());
    }
    if html.contains("line-break:") {
        features.insert("kinsoku".to_owned());
    }
    if html.contains("dir=\"rtl\"") || script == "arabic" {
        features.insert("bidi".to_owned());
    }
    if features.is_empty() {
        features.insert(match script.as_str() {
            "thai" => "dictionary-line-break".to_owned(),
            "japanese" | "han-simplified" | "han-traditional" | "hangul" => "horizontal".to_owned(),
            _ => "line-break".to_owned(),
        });
    }

    (script, features.into_iter().collect())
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

fn hash_str(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}
