use std::fs;
use std::path::Path;
use std::process::Command;

use fl_conformance::{fuzz, ratchet};

#[test]
fn generate_case_is_deterministic_and_uses_only_locked_fonts_and_registered_cells() {
    let conf_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance");
    let baseline =
        ratchet::Ratchet::from_json(&fs::read_to_string(conf_dir.join("ratchet.json")).unwrap())
            .unwrap();

    for script in fuzz::T0_SCRIPTS {
        for seed in 0..5 {
            let a = fuzz::generate_case(script, seed, "../../../fonts/fonts.css").unwrap();
            let b = fuzz::generate_case(script, seed, "../../../fonts/fonts.css").unwrap();
            assert_eq!(a, b, "同一种子必须产生完全相同的模糊用例");
            assert!(a.html.contains(&format!("var(--fl-font-{script})")));
            assert!(!a.features.is_empty());
            for feat in &a.features {
                let key = format!("{script}/{feat}");
                assert!(
                    baseline.cells.contains_key(&key),
                    "模糊用例声明的特性 {key} 必须在 ratchet.json 中登记"
                );
            }
        }
    }
    assert!(fuzz::generate_case("unknown-script", 1, "../../../fonts/fonts.css").is_err());
}

#[test]
fn reduce_html_shrinks_blocks_css_rules_declarations_and_text() {
    let full = r#"<!DOCTYPE html>
<html lang="ja">
<head>
<meta charset="utf-8">
<link rel="stylesheet" href="../../../fonts/fonts.css">
<style>
body { margin: 8px; font-family: var(--fl-font-japanese); }
.unused { color: red; padding: 10px; }
.stage { writing-mode: vertical-rl; height: 14em; border: 1px solid #888; padding: 8px; }
.tcy { text-combine-upright: all; color: blue; }
</style>
</head>
<body>
<div class="stage">
<p>无关段落一：这里是干扰文字，用来测试块级缩减。</p>
<p>前缀文字很多很多令和<span class="tcy">12</span>年后缀文字很多很多</p>
<p>无关段落二：更多干扰文本。</p>
</div>
</body>
</html>
"#;

    // 模拟真实对照失败：仅当同时包含 `writing-mode: vertical-rl`、`text-combine-upright: all` 与 `<span class="tcy">12</span>` 时触发。
    let report = fuzz::reduce_html(full, |cand| {
        cand.contains("writing-mode: vertical-rl")
            && cand.contains("text-combine-upright: all")
            && cand.contains("<span class=\"tcy\">12</span>")
    })
    .unwrap();

    assert!(
        report.minimized_bytes < report.original_bytes / 2,
        "应显著缩减体积：{} -> {}",
        report.original_bytes,
        report.minimized_bytes
    );
    assert!(!report.minimized_html.contains("无关段落"));
    assert!(!report.minimized_html.contains(".unused"));
    assert!(!report.minimized_html.contains("border: 1px solid #888"));
    assert!(!report.minimized_html.contains("color: blue"));
    assert!(!report.minimized_html.contains("前缀文字"));
    assert!(report
        .minimized_html
        .contains("<span class=\"tcy\">12</span>"));
    assert_eq!(report.inferred_script, "japanese");
    assert!(report.inferred_features.contains(&"vertical".to_owned()));
    assert!(report
        .inferred_features
        .contains(&"tate-chu-yoko".to_owned()));
}

#[test]
fn reduce_html_errors_when_original_does_not_fail() {
    let res = fuzz::reduce_html("<html><body><p>ok</p></body></html>", |_| false);
    assert!(res.is_err());
}

#[test]
fn cli_fuzz_generate_and_reduce_end_to_end() {
    let bin = env!("CARGO_BIN_EXE_fl-conformance");
    let tmp = std::env::temp_dir().join(format!("fl-fuzz-cli-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let gen_dir = tmp.join("gen");
    let corpus_dir = tmp.join("corpus");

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

    // 用 node 作为跨平台校验器：只要候选 HTML 仍包含 `writing-mode: vertical-rl` 和 `<ruby>` 就退出 1（复现失败）。
    let sample = tmp.join("fail.html");
    fs::write(
        &sample,
        r#"<!DOCTYPE html>
<html lang="ja">
<head>
<meta charset="utf-8">
<style>
body { font-family: var(--fl-font-japanese); margin: 8px; }
.extra { padding: 20px; color: green; }
.v { writing-mode: vertical-rl; height: 12em; border: 1px solid #000; }
</style>
</head>
<body>
<p>干扰内容 A</p>
<div class="v"><ruby>漢字<rt>かんじ</rt></ruby></div>
<p>干扰内容 B</p>
</body>
</html>
"#,
    )
    .unwrap();

    let reduced_out = tmp.join("reduced.html");
    let oracle_js = tmp.join("oracle.mjs");
    fs::write(
        &oracle_js,
        "import { readFileSync } from 'node:fs';\nconst s = readFileSync(process.argv[2], 'utf8');\nprocess.exit(s.includes('writing-mode: vertical-rl') && s.includes('<ruby>') ? 1 : 0);\n",
    )
    .unwrap();
    let cmd = format!("node \"{}\" {{file}}", oracle_js.display());
    let reduce_status = Command::new(bin)
        .args([
            "fuzz",
            "reduce",
            sample.to_str().unwrap(),
            "--cmd",
            &cmd,
            "--out",
            reduced_out.to_str().unwrap(),
            "--archive-corpus",
            corpus_dir.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(reduce_status.success());

    let reduced = fs::read_to_string(&reduced_out).unwrap();
    assert!(!reduced.contains("干扰内容"));
    assert!(!reduced.contains(".extra"));
    assert!(reduced.contains("writing-mode: vertical-rl"));
    assert!(reduced.contains("<ruby>"));

    let archived_dir = corpus_dir.join("fuzz").join("japanese");
    assert!(fs::read_dir(&archived_dir)
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e.path().extension().is_some_and(|x| x == "html")));

    let _ = fs::remove_dir_all(&tmp);
}
