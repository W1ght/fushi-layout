use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use fl_conformance::fuzz::{self, Verdict};
use fl_conformance::{fuzz_run, ratchet, runner};

fn conformance_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance")
}

/// 每个测试独占的临时目录（路径里带空格，顺带覆盖加引号）。
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fl fuzz {name} {}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn meta_features(html: &str) -> Vec<String> {
    let start = html.find("<meta name=\"fl-features\" content=\"").unwrap()
        + "<meta name=\"fl-features\" content=\"".len();
    let end = start + html[start..].find('"').unwrap();
    html[start..end]
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// 每个 `&` 都必须开启一个完整的字符引用（没有被截断的实体）。
fn assert_entities_intact(html: &str) {
    for (i, _) in html.match_indices('&') {
        let rest = &html[i + 1..];
        let semi = rest.find(';').expect("实体缺少分号");
        assert!(
            semi > 0
                && rest[..semi]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '#'),
            "实体被截断：{}",
            &html[i..(i + 12).min(html.len())]
        );
    }
}

#[test]
fn generate_case_is_deterministic_and_uses_only_locked_fonts_and_registered_cells() {
    let baseline = ratchet::Ratchet::from_json(
        &fs::read_to_string(conformance_dir().join("ratchet.json")).unwrap(),
    )
    .unwrap();

    for script in fuzz::T0_SCRIPTS {
        for seed in 0..40 {
            let a = fuzz::generate_case(script, seed, "../../../fonts/fonts.css").unwrap();
            let b = fuzz::generate_case(script, seed, "../../../fonts/fonts.css").unwrap();
            assert_eq!(a, b, "同一种子必须产生完全相同的模糊用例");
            assert!(a.html.contains(&format!("var(--fl-font-{script})")));
            assert!(!a.features.is_empty());
            // 声明的特性 = 按内容推断的特性（唯一来源），且都在 ratchet.json 登记。
            assert_eq!(meta_features(&a.html), a.features);
            assert_eq!(
                fuzz::classify_html(&a.html),
                (script.to_owned(), a.features.clone())
            );
            for feat in &a.features {
                let key = format!("{script}/{feat}");
                assert!(
                    baseline.cells.contains_key(&key),
                    "模糊用例声明的特性 {key} 必须在 ratchet.json 中登记"
                );
            }
            assert_entities_intact(&a.html);
        }
    }
    assert!(fuzz::generate_case("unknown-script", 1, "../../../fonts/fonts.css").is_err());
}

#[test]
fn t0_feature_table_matches_scripts_toml() {
    let text = fs::read_to_string(conformance_dir().join("scripts.toml")).unwrap();
    let doc: toml::Value = toml::from_str(&text).unwrap();
    for (script, features) in fuzz::T0_FEATURES {
        let declared: Vec<&str> = doc["scripts"][script]["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(
            declared,
            features.to_vec(),
            "{script} 的特性表与 scripts.toml 不一致"
        );
    }
}

#[test]
fn text_atoms_keep_grapheme_clusters_and_char_refs_whole() {
    assert_eq!(
        fuzz::text_atoms("Do&shy;na"),
        vec!["D", "o", "&shy;", "n", "a"]
    );
    assert_eq!(
        fuzz::text_atoms("a&#xAD;b&#173;"),
        vec!["a", "&#xAD;", "b", "&#173;"]
    );
    // 组合附加符序列与泰文上下标是一个字素簇。
    assert_eq!(
        fuzz::text_atoms("e\u{302}\u{301}x"),
        vec!["e\u{302}\u{301}", "x"]
    );
    assert_eq!(fuzz::text_atoms("น้ำ").len(), 1);
    // 不是实体的 & 照常按簇切。
    assert_eq!(fuzz::text_atoms("a & b"), vec!["a", " ", "&", " ", "b"]);
}

#[test]
fn classify_ignores_stale_declaration_and_reads_content() {
    let html = r#"<!DOCTYPE html>
<html lang="ja">
<head>
<meta name="fl-features" content="vertical,ruby,emphasis-marks,tate-chu-yoko">
<style>
body { font-family: var(--fl-font-japanese); }
</style>
</head>
<body>
<p>かな</p>
</body>
</html>
"#;
    let (script, features) = fuzz::classify_html(html);
    assert_eq!(script, "japanese");
    assert_eq!(features, vec!["horizontal".to_owned()]);
    // 正文里出现 CSS 字样不算特性。
    let (_, f2) = fuzz::classify_html(
        "<html><head><style>body { font-family: var(--fl-font-hangul); }</style></head><body><p>word-break: keep-all 한국어</p></body></html>",
    );
    assert!(!f2.contains(&"word-break-keep-all".to_owned()));
    assert!(f2.contains(&"font-fallback".to_owned()));
}

/// scripts.toml 后来登记的特性也由内容推断，且只落在登记了它的文字上。
#[test]
fn classify_infers_later_registered_features_from_css() {
    let page = |font: &str, css: &str, body: &str| {
        format!(
            "<html><head><style>body {{ font-family: var(--fl-font-{font}); }} {css}</style></head><body>{body}</body></html>"
        )
    };
    let has = |html: &str, feat: &str| fuzz::classify_html(html).1.contains(&feat.to_owned());

    let latin = page(
        "latin",
        ".a { max-inline-size: 5em; font-variant-caps: small-caps; }",
        "<p class=a>word</p>",
    );
    assert!(has(&latin, "max-inline-size"));
    assert!(has(&latin, "opentype-features"));
    assert!(has(
        &page("latin", ".a { font-kerning: normal; }", "<p>x</p>"),
        "opentype-features"
    ));

    // 绘制分支后来登记的 latin 特性同样按 CSS 推断。
    let latin = page(
        "latin",
        ".a { text-underline-offset: 2px; -webkit-text-stroke: 1px red; font-stretch: 75%; }",
        "<p class=a>word</p>",
    );
    for feat in ["text-decoration-geometry", "text-stroke", "font-matching"] {
        assert!(has(&latin, feat), "{feat}");
    }
    let plain = page("latin", "", "<p>word</p>");
    for feat in ["text-decoration-geometry", "text-stroke", "font-matching"] {
        assert!(!has(&plain, feat), "{feat}");
    }

    // 定位与溢出分支登记的特性：latin 全部推断；japanese 只登记竖排截断两项。
    let latin = page(
        "latin",
        ".a { position: sticky; overflow: clip; scrollbar-gutter: stable; text-overflow: ellipsis; \
         -webkit-line-clamp: 2; contain: paint; }",
        "<p class=a>word</p>",
    );
    let layout_feats = [
        "positioning",
        "overflow-clip",
        "scrollbar-gutter",
        "text-overflow",
        "line-clamp",
        "containment",
    ];
    for feat in layout_feats {
        assert!(has(&latin, feat), "{feat}");
        assert!(!has(&plain, feat), "{feat}");
    }
    let unpositioned = page(
        "latin",
        ".a { position: static; contain: none; overflow: visible; }",
        "<p class=a>word</p>",
    );
    for feat in ["positioning", "containment", "overflow-clip"] {
        assert!(!has(&unpositioned, feat), "{feat}");
    }
    let ja = page(
        "japanese",
        ".v { writing-mode: vertical-rl; text-overflow: ellipsis; -webkit-line-clamp: 2; position: relative; }",
        "<p class=v>かな</p>",
    );
    assert!(has(&ja, "text-overflow"));
    assert!(has(&ja, "line-clamp"));
    assert!(!has(&ja, "positioning"));

    let arabic = page("arabic", "", "<p>نص <bdi>abc</bdi></p>");
    assert!(has(&arabic, "unicode-bidi"));
    assert!(has(
        &page("arabic", "b { unicode-bidi: isolate; }", "<p>نص</p>"),
        "unicode-bidi"
    ));

    let ja = page(
        "japanese",
        ".v { writing-mode: sideways-rl; text-orientation: upright; max-inline-size: 50%; } \
         ol { list-style-type: cjk-decimal; } p { text-spacing-trim: trim-start; text-autospace: normal; }",
        "<div class=v><p>かな</p></div><ol><li>一</li></ol>",
    );
    for feat in [
        "sideways-writing-mode",
        "text-orientation",
        "orthogonal-max-inline-size",
        "counter-styles",
        "line-edge-trim",
        "text-autospace",
    ] {
        assert!(has(&ja, feat), "{feat}");
    }
    let ja_deco = page(
        "japanese",
        ".v { writing-mode: vertical-rl; text-decoration: underline; text-emphasis-style: open dot; }",
        "<div class=v><p>かな</p></div>",
    );
    for feat in ["vertical-decoration", "emphasis-styles"] {
        assert!(has(&ja_deco, feat), "{feat}");
    }
    assert!(!has(
        &page(
            "japanese",
            "p { text-decoration: underline; }",
            "<p>かな</p>"
        ),
        "vertical-decoration"
    ));
    // 日文没有登记横排的 max-inline-size 格子；竖排时才单列正交格子。
    assert!(!has(&ja, "max-inline-size"));
    assert!(!has(
        &page("japanese", "p { max-inline-size: 5em; }", "<p>かな</p>"),
        "orthogonal-max-inline-size"
    ));
    // 未登记的文字不会输出这些特性。
    let cyr = page(
        "cyrillic",
        "p { font-feature-settings: 'liga' 0; list-style-type: decimal; }",
        "<p>слово</p>",
    );
    assert!(!has(&cyr, "opentype-features"));
    assert!(!has(&cyr, "counter-styles"));
}

#[test]
fn reduce_html_shrinks_blocks_css_rules_declarations_and_text() {
    let full = r#"<!DOCTYPE html>
<html lang="ja">
<head>
<meta charset="utf-8">
<meta name="fl-features" content="vertical,tate-chu-yoko,emphasis-marks">
<link rel="stylesheet" href="../../../fonts/fonts.css">
<style>
body { margin: 8px; font-family: var(--fl-font-japanese); }
.unused { color: red; padding: 10px; }
.stage { writing-mode: vertical-rl; height: 14em; border: 1px solid #888; padding: 8px; }
.tcy { text-combine-upright: all; color: blue; }
.em { text-emphasis: filled sesame; }
</style>
</head>
<body>
<div class="stage">
<p>无关段落一：这里是干扰文字，用来测试块级缩减。</p>
<p>前缀文字很多很多令和<span class="tcy">12</span>年后缀文字很多很多</p>
<p><span class="em">強調</span>无关段落二：更多干扰文本。</p>
</div>
</body>
</html>
"#;

    let report = fuzz::reduce_html(full, |cand| {
        Ok(
            if cand.contains("writing-mode: vertical-rl")
                && cand.contains("text-combine-upright: all")
                && cand.contains("<span class=\"tcy\">12</span>")
            {
                Verdict::Reproduced
            } else {
                Verdict::NotReproduced
            },
        )
    })
    .unwrap();

    assert!(
        report.minimized_bytes < report.original_bytes / 2,
        "应显著缩减体积：{} -> {}",
        report.original_bytes,
        report.minimized_bytes
    );
    let min = &report.minimized_html;
    assert!(!min.contains("无关段落"));
    assert!(!min.contains(".unused"));
    assert!(!min.contains("border: 1px solid #888"));
    assert!(!min.contains("color: blue"));
    assert!(!min.contains("前缀文字"));
    assert!(min.contains("<span class=\"tcy\">12</span>"));
    assert_eq!(report.inferred_script, "japanese");
    // 缩减掉的着重号不再被声明；fl-features 与推断一致。
    assert_eq!(meta_features(min), report.inferred_features);
    assert!(report.inferred_features.contains(&"vertical".to_owned()));
    assert!(report
        .inferred_features
        .contains(&"tate-chu-yoko".to_owned()));
    assert!(!report
        .inferred_features
        .contains(&"emphasis-marks".to_owned()));
}

#[test]
fn reduce_html_keeps_nested_divs_balanced_inside_stage() {
    // flex 行在 stage 里面：找 stage 的结束标签不能停在 .row 的 </div> 上。
    let full = "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<style>\nbody { font-family: var(--fl-font-latin); }\n.row { display: flex; }\n</style>\n</head>\n<body>\n<div class=\"stage\">\n<p>one two three</p>\n<div class=\"row\"><span class=\"chip\">alpha</span><span class=\"chip\">beta</span></div>\n<p>four five six</p>\n</div>\n</body>\n</html>\n";
    let mut seen_unbalanced = false;
    let report = fuzz::reduce_html(full, |cand| {
        if cand.matches("<div").count() != cand.matches("</div>").count() {
            seen_unbalanced = true;
        }
        Ok(
            if cand.contains("display: flex") && cand.contains("class=\"chip\">alpha") {
                Verdict::Reproduced
            } else {
                Verdict::NotReproduced
            },
        )
    })
    .unwrap();
    assert!(!seen_unbalanced, "任何候选都不应出现不配对的 div");
    assert!(!report.minimized_html.contains("one two three"));
    assert!(!report.minimized_html.contains("four five six"));
}

#[test]
fn reduce_text_never_splits_entities_or_clusters() {
    let full = "<html><head><style>body { font-family: var(--fl-font-latin); }</style></head><body>\n<p>Donau&shy;dampf&shy;schiff Nguye\u{302}\u{303}n</p>\n</body></html>";
    let mut candidates: Vec<String> = Vec::new();
    fuzz::reduce_html(full, |cand| {
        candidates.push(cand.to_owned());
        Ok(if cand.contains("&shy;") {
            Verdict::Reproduced
        } else {
            Verdict::NotReproduced
        })
    })
    .unwrap();
    for c in &candidates {
        assert_entities_intact(c);
        // 组合符永远跟在基字后面，不会落单。
        for mark in ['\u{302}', '\u{303}'] {
            if let Some(p) = c.find(mark) {
                let prev = c[..p].chars().next_back().unwrap();
                assert!(prev == 'e' || prev == '\u{302}', "组合符被切成孤立簇：{c}");
            }
        }
    }
}

#[test]
fn reduce_html_requires_reproduction_and_aborts_on_tool_error() {
    let html = "<html><body><p>ok</p></body></html>";
    assert!(fuzz::reduce_html(html, |_| Ok(Verdict::NotReproduced)).is_err());
    assert!(fuzz::reduce_html(html, |_| Ok(Verdict::Unresolved)).is_err());
    assert!(fuzz::reduce_html(html, |_| Err("boom".to_owned())).is_err());

    // 原用例复现，但缩减过程中工具出错：必须中止并报错，而不是把错误当「仍复现」继续缩。
    let big = "<html><body>\n<p>a</p>\n<p>b</p>\n<p>c</p>\n<p>d</p>\n</body></html>";
    let mut calls = 0;
    let res = fuzz::reduce_html(big, |_| {
        calls += 1;
        if calls == 1 {
            Ok(Verdict::Reproduced)
        } else {
            Err("校验脚本崩溃".to_owned())
        }
    });
    let err = res.unwrap_err();
    assert!(err.contains("校验脚本崩溃"), "{err}");
    assert_eq!(calls, 2, "工具错误后不应再调用校验");

    // 无法判定的候选被丢弃。
    let report = fuzz::reduce_html(big, |c| {
        Ok(if !c.contains("<p>a</p>") {
            Verdict::Unresolved
        } else if c.contains("<p>b</p>") {
            Verdict::Reproduced
        } else {
            Verdict::NotReproduced
        })
    })
    .unwrap();
    assert!(
        report.minimized_html.contains("<p>a</p>") && report.minimized_html.contains("<p>b</p>")
    );
    assert!(!report.minimized_html.contains("<p>c</p>"));
}

#[test]
fn verdict_exit_code_contract() {
    assert_eq!(
        fuzz_run::verdict_from_exit(Some(0), ""),
        Ok(Verdict::NotReproduced)
    );
    assert_eq!(
        fuzz_run::verdict_from_exit(Some(1), ""),
        Ok(Verdict::Reproduced)
    );
    assert_eq!(
        fuzz_run::verdict_from_exit(Some(125), ""),
        Ok(Verdict::Unresolved)
    );
    assert!(fuzz_run::verdict_from_exit(Some(2), "").is_err());
    assert!(fuzz_run::verdict_from_exit(Some(127), "").is_err());
    assert!(fuzz_run::verdict_from_exit(None, "").is_err());
}

#[test]
fn rebase_relative_urls_moves_font_reference_with_case() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let from = root.join("a/b/c");
    let to = root.join("x/y");
    let html = r##"<link rel="stylesheet" href="../../../fonts/fonts.css"><img src="https://e.x/a.png"><a href="#t">t</a><style>p{background:url('img/p.png')}</style>"##;
    let out = fuzz::rebase_relative_urls(html, &from, &to).unwrap();
    assert!(out.contains(r#"href="../../fonts/fonts.css""#), "{out}");
    assert!(out.contains(r#"src="https://e.x/a.png""#));
    assert!(out.contains(r##"href="#t""##));
    assert!(out.contains("url('../../a/b/c/img/p.png')"), "{out}");
}

/// 写一个只依赖 node 的「对照校验器」：模拟参考端——字体表引用解析不到就给不出答案。
fn write_oracle(dir: &Path) -> PathBuf {
    let path = dir.join("oracle.mjs");
    fs::write(
        &path,
        r#"import { readFileSync, existsSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
const file = process.argv[2];
if (process.argv[3] === 'usage-error') process.exit(2);
const s = readFileSync(file, 'utf8');
const m = s.match(/<link rel="stylesheet" href="([^"]+)">/);
// 参考端：字体加载不到 → 无法判定（125），绝不是「仍复现」。
if (!m || !existsSync(resolve(dirname(file), m[1]))) process.exit(125);
process.exit(s.includes('writing-mode: vertical-rl') && s.includes('<ruby>') ? 1 : 0);
"#,
    )
    .unwrap();
    path
}

const FAILING_CASE: &str = r#"<!DOCTYPE html>
<html lang="ja">
<head>
<meta charset="utf-8">
<meta name="fl-features" content="vertical,vertical-ruby,emphasis-marks,kinsoku">
<link rel="stylesheet" href="../../../fonts/fonts.css">
<style>
body { font-family: var(--fl-font-japanese); margin: 8px; }
.extra { padding: 20px; color: green; line-break: strict; }
.em { text-emphasis: filled sesame; }
.v { writing-mode: vertical-rl; height: 12em; border: 1px solid #000; }
</style>
</head>
<body>
<p class="extra">干扰内容 A</p>
<div class="v"><ruby>漢字<rt>かんじ</rt></ruby></div>
<p><span class="em">強調</span>干扰内容 B</p>
</body>
</html>
"#;

/// 在 `<tmp>/conformance/corpus/x/y/` 放一个失败用例，字体表在 `<tmp>/conformance/fonts/`。
fn stage_case(tmp: &Path) -> PathBuf {
    let conf = tmp.join("conformance");
    fs::create_dir_all(conf.join("fonts")).unwrap();
    fs::write(conf.join("fonts/fonts.css"), ":root{}").unwrap();
    let case_dir = conf.join("corpus/x/y");
    fs::create_dir_all(&case_dir).unwrap();
    let case = case_dir.join("fail case.html");
    fs::write(&case, FAILING_CASE).unwrap();
    case
}

#[test]
fn cli_fuzz_generate_and_reduce_end_to_end() {
    let bin = env!("CARGO_BIN_EXE_fl-conformance");
    let tmp = temp_dir("reduce");
    let gen_dir = tmp.join("gen");

    let status = Command::new(bin)
        .args([
            "fuzz",
            "generate",
            gen_dir.to_str().unwrap(),
            "--script",
            "all",
            "--count",
            "1",
            "--seed",
            "42",
        ])
        .status()
        .unwrap();
    assert!(status.success());
    for script in fuzz::T0_SCRIPTS {
        assert!(gen_dir.join(script).join("fuzz-42.html").exists());
    }

    let case = stage_case(&tmp);
    let oracle = write_oracle(&tmp);
    let corpus_dir = tmp.join("conformance/corpus");
    let reduced_out = tmp.join("out dir/reduced.html");
    // {file} 不加引号：工具负责加；路径里有空格。
    let cmd = format!("node \"{}\" {{file}}", oracle.display());
    let output = Command::new(bin)
        .args([
            "fuzz",
            "reduce",
            case.to_str().unwrap(),
            "--cmd",
            &cmd,
            "--out",
            reduced_out.to_str().unwrap(),
            "--archive-corpus",
            corpus_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let reduced = fs::read_to_string(&reduced_out).unwrap();
    assert!(!reduced.contains("干扰内容"));
    assert!(!reduced.contains(".extra"));
    assert!(reduced.contains("writing-mode: vertical-rl"));
    assert!(reduced.contains("<ruby>"));
    // 字体表引用被保留（参考端需要它），并按 --out 的位置改写成可解析的相对路径。
    let href = "../conformance/fonts/fonts.css";
    assert!(reduced.contains(href), "{reduced}");
    assert!(reduced_out.parent().unwrap().join(href).exists());

    // 归档：fl-features 按缩减后的内容重写，相对路径改写到归档目录。
    let archived_dir = corpus_dir.join("fuzz/japanese");
    let archived: Vec<PathBuf> = fs::read_dir(&archived_dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    assert_eq!(archived.len(), 1);
    let a = fs::read_to_string(&archived[0]).unwrap();
    assert_eq!(
        meta_features(&a),
        vec!["vertical".to_owned(), "vertical-ruby".to_owned()]
    );
    assert!(a.contains(r#"href="../../../fonts/fonts.css""#), "{a}");
    // 放回语料目录后用同一个校验器复现。
    let replay = Command::new(fl_conformance::tool_path::resolve_executable("node").unwrap())
        .arg(&oracle)
        .arg(&archived[0])
        .status()
        .unwrap();
    assert_eq!(replay.code(), Some(1), "归档用例放回语料目录后必须仍复现");

    // 候选文件已清理。
    let leftovers: Vec<_> = fs::read_dir(case.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".fl-reduce-"))
        .collect();
    assert!(leftovers.is_empty());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn cli_fuzz_reduce_stops_on_tool_error_and_unreproduced_original() {
    let bin = env!("CARGO_BIN_EXE_fl-conformance");
    let tmp = temp_dir("reduce-err");
    let case = stage_case(&tmp);
    let oracle = write_oracle(&tmp);
    let corpus_dir = tmp.join("conformance/corpus");

    // 校验命令用法错误（退出 2）：工具错误，退出码 2，不归档。
    let cmd = format!("node \"{}\" {{file}} usage-error", oracle.display());
    let out = Command::new(bin)
        .args([
            "fuzz",
            "reduce",
            case.to_str().unwrap(),
            "--cmd",
            &cmd,
            "--archive-corpus",
            corpus_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(!corpus_dir.join("fuzz").exists());

    // 原用例本身不复现（字体表解析不到 → 无法判定）：先验证就失败，不缩减。
    let elsewhere = tmp.join("elsewhere.html");
    fs::write(&elsewhere, FAILING_CASE).unwrap();
    let cmd = format!("node \"{}\" {{file}}", oracle.display());
    let out = Command::new(bin)
        .args([
            "fuzz",
            "reduce",
            elsewhere.to_str().unwrap(),
            "--cmd",
            &cmd,
            "--archive-corpus",
            corpus_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("无法判定"));
    assert!(!corpus_dir.join("fuzz").exists());

    let _ = fs::remove_dir_all(&tmp);
}

/// 假的参考端 / 被测端：写 fl-tree/2 转储。参考端在字体表解析不到时退出 1（不可信）；
/// 被测端遇到 `<ruby` 时把根盒宽度算错（制造 L1 不一致），`crash` 模式退出 3（工具错误）。
fn write_fake_sides(dir: &Path) -> PathBuf {
    let path = dir.join("sides.mjs");
    fs::write(
        &path,
        r#"import { readFileSync, writeFileSync, existsSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
const [role, html, out, caseId, variant] = process.argv.slice(2);
const s = readFileSync(html, 'utf8');
if (role === 'crash') process.exit(3);
if (role === 'ref') {
  const m = s.match(/<link rel="stylesheet" href="([^"]+)">/);
  if (!m || !existsSync(resolve(dirname(html), m[1]))) process.exit(1);
}
const width = role === 'engine-ruby-bug' && s.includes('<ruby') ? 200 : 100;
writeFileSync(out, JSON.stringify({
  schema: 'fl-tree/2',
  meta: { engine: role, case_id: caseId, variant: variant ?? 'v', viewport: { width: 360, height: 640 }, device_pixel_ratio: 2 },
  root: { path: '', tag: 'html', rect: { x: 0, y: 0, width, height: 10 } },
}));
"#,
    )
    .unwrap();
    path
}

fn run_pipeline_cli(tmp: &Path, engine_role: &str) -> std::process::Output {
    run_pipeline_cli_with(tmp, engine_role, Some("freetype"))
}

/// `glyph_metrics` 为 `None` 时清掉 `FL_GLYPH_METRICS`，检验 `--ref-cmd` 下不按本机平台猜后端。
fn run_pipeline_cli_with(
    tmp: &Path,
    engine_role: &str,
    glyph_metrics: Option<&str>,
) -> std::process::Output {
    let bin = env!("CARGO_BIN_EXE_fl-conformance");
    let conf = tmp.join("conformance");
    fs::create_dir_all(conf.join("fonts")).unwrap();
    fs::write(conf.join("fonts/fonts.css"), ":root{}").unwrap();
    let sides = write_fake_sides(tmp);
    let ref_cmd = format!(
        "node \"{}\" ref {{html}} {{out}} {{case_id}}",
        sides.display()
    );
    let engine_cmd = format!(
        "node \"{}\" {engine_role} {{html}} {{out}} {{case_id}} {{variant}}",
        sides.display()
    );
    let mut command = Command::new(bin);
    match glyph_metrics {
        Some(name) => command.env("FL_GLYPH_METRICS", name),
        None => command.env_remove("FL_GLYPH_METRICS"),
    };
    command
        .args([
            "fuzz",
            "run",
            tmp.join("work dir").to_str().unwrap(),
            "--script",
            "japanese",
            "--count",
            "6",
            "--seed",
            "1",
            "--conformance",
            conf.to_str().unwrap(),
            "--ref-cmd",
            &ref_cmd,
            "--engine-cmd",
            &engine_cmd,
        ])
        .output()
        .unwrap()
}

#[test]
fn cli_fuzz_run_generates_compares_reduces_and_archives() {
    let tmp = temp_dir("pipeline");
    let out = run_pipeline_cli(&tmp, "engine-ruby-bug");
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["generated"], 6);
    assert_eq!(report["reference_unavailable"].as_array().unwrap().len(), 0);
    let failures = report["failures"].as_array().unwrap();
    assert!(!failures.is_empty(), "种子 1..=6 里应有带 ruby 的日文用例");
    assert_eq!(
        report["passed"].as_u64().unwrap() as usize + failures.len(),
        6
    );
    for f in failures {
        assert_eq!(f["kind"], "mismatch");
        assert_eq!(f["script"], "japanese");
        let archived = PathBuf::from(f["archived"].as_str().unwrap());
        assert!(archived.starts_with(tmp.join("conformance/corpus/fuzz/japanese")));
        let html = fs::read_to_string(&archived).unwrap();
        assert!(html.contains("<ruby"));
        // 字体表引用保留且在归档位置可解析；fl-features 与内容一致。
        assert!(
            html.contains(r#"href="../../../fonts/fonts.css""#),
            "{html}"
        );
        let feats = meta_features(&html);
        assert_eq!(feats, fuzz::classify_html(&html).1);
        assert!(feats.iter().any(|f| f == "ruby" || f == "vertical-ruby"));
        assert!(f["minimized_bytes"].as_u64() < f["original_bytes"].as_u64());
    }
    // 归档用例能被批量运行器按 fuzz/<文字>/ 映射到本文字的 ratchet 格子，不会判映射失败。
    let cases = runner::discover_cases(&tmp.join("conformance/corpus")).unwrap();
    let fuzz_cases: Vec<&runner::CorpusCase> = cases
        .iter()
        .filter(|c| c.case_id.starts_with("fuzz/japanese/"))
        .collect();
    assert!(!fuzz_cases.is_empty());
    for c in fuzz_cases {
        assert_eq!(c.mapping_error, None, "{}", c.case_id);
        assert!(!c.cells.is_empty());
        assert!(
            c.cells.iter().all(|k| k.starts_with("japanese/")),
            "{:?}",
            c.cells
        );
    }
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn cli_fuzz_run_all_pass_and_tool_error() {
    let tmp = temp_dir("pipeline-pass");
    let out = run_pipeline_cli(&tmp, "engine-ok");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!tmp.join("conformance/corpus").exists());
    let _ = fs::remove_dir_all(&tmp);

    let tmp = temp_dir("pipeline-crash");
    let out = run_pipeline_cli(&tmp, "crash");
    assert_eq!(
        out.status.code(),
        Some(2),
        "被测端退出码不在约定内必须按工具错误中止"
    );
    assert!(!tmp.join("conformance/corpus").exists());
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn cli_fuzz_run_with_ref_cmd_requires_glyph_metrics() {
    // 自定义参考命令可能在别处生成参考答案，未设置 FL_GLYPH_METRICS 时必须报错，不按本机平台猜。
    let tmp = temp_dir("pipeline-no-backend");
    let out = run_pipeline_cli_with(&tmp, "engine-ok", None);
    assert_eq!(
        out.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("FL_GLYPH_METRICS"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!tmp.join("conformance/corpus").exists());
    let _ = fs::remove_dir_all(&tmp);
}
