use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use fl_conformance::{matrix, ratchet, runner};
use fl_tree::{BoxNode, Cluster, DumpMeta, LayoutDump, Rect, Size, TextRun, SCHEMA};

fn sample_dump(engine: &str, case_id: &str, variant: &str, x: f64) -> LayoutDump {
    LayoutDump {
        schema: SCHEMA.to_owned(),
        meta: DumpMeta {
            engine: engine.to_owned(),
            case_id: case_id.to_owned(),
            variant: variant.to_owned(),
            viewport: Size {
                width: 360.0,
                height: 640.0,
            },
            device_pixel_ratio: 2.0,
        },
        root: BoxNode {
            path: String::new(),
            tag: "html".to_owned(),
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 360.0,
                height: 640.0,
            },
            fragments: vec![],
            texts: vec![],
            children: vec![BoxNode {
                path: "1".to_owned(),
                tag: "body".to_owned(),
                rect: Rect {
                    x: 8.0,
                    y: 8.0,
                    width: 344.0,
                    height: 20.0,
                },
                fragments: vec![],
                texts: vec![TextRun {
                    node_index: 0,
                    clusters: vec![Cluster {
                        offset: 0,
                        text: "a".to_owned(),
                        rects: vec![Rect {
                            x,
                            y: 8.0,
                            width: 9.0,
                            height: 20.0,
                        }],
                    }],
                }],
                children: vec![],
            }],
        },
    }
}

#[test]
fn repository_matrix_pairwise_covers_every_pair_deterministically() {
    let matrix_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/matrix.toml");
    let config = matrix::MatrixConfig::from_toml(&fs::read_to_string(&matrix_path).unwrap())
        .expect("matrix.toml 可解析");

    let core_only = matrix::expand(&config, true).unwrap();
    assert_eq!(core_only.len(), config.core.len());
    assert!(core_only.iter().all(|v| v.core));

    let expanded = matrix::expand(&config, false).unwrap();
    let expanded_again = matrix::expand(&config, false).unwrap();
    assert_eq!(expanded, expanded_again, "矩阵展开必须完全确定性");
    assert!(
        expanded.len() >= 30 && expanded.len() <= 50,
        "pairwise 组合数应远小于全排列（4320）且紧凑，实际为 {}",
        expanded.len()
    );
    assert_eq!(&expanded[..core_only.len()], core_only.as_slice());

    // 穷举校验全部 7 个维度之间 C(7,2)=21 对维度的每一种二元取值组合均被覆盖。
    let d = &config.dimensions;
    let dim_values = |v: &matrix::ExpandedVariant| -> [String; 7] {
        [
            v.viewport.clone(),
            v.device_pixel_ratio.to_string(),
            v.font_size_px.to_string(),
            v.line_height.clone(),
            v.writing_mode.clone(),
            v.theme.clone(),
            v.ui_scale.to_string(),
        ]
    };
    let domains: [Vec<String>; 7] = [
        d.viewport.clone(),
        d.device_pixel_ratio.iter().map(f64::to_string).collect(),
        d.font_size_px.iter().map(u32::to_string).collect(),
        d.line_height.clone(),
        d.writing_mode.clone(),
        d.theme.clone(),
        d.ui_scale.iter().map(f64::to_string).collect(),
    ];

    let rows: Vec<[String; 7]> = expanded.iter().map(dim_values).collect();
    for d1 in 0..7 {
        for d2 in (d1 + 1)..7 {
            let covered: BTreeSet<(&str, &str)> = rows
                .iter()
                .map(|r| (r[d1].as_str(), r[d2].as_str()))
                .collect();
            for v1 in &domains[d1] {
                for v2 in &domains[d2] {
                    assert!(
                        covered.contains(&(v1.as_str(), v2.as_str())),
                        "缺少 pairwise 二元对：dim[{d1}]={v1} × dim[{d2}]={v2}"
                    );
                }
            }
        }
    }

    let active = matrix::dedup_active_extract(&expanded);
    assert!(!active.is_empty() && active.len() <= expanded.len());
    assert_eq!(active[0].extract_id, "w360-h640-dpr2-f16-lhnormal");
}

#[test]
fn repository_smoke_declared_features_exist_in_ratchet() {
    let conf_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance");
    let baseline =
        ratchet::Ratchet::from_json(&fs::read_to_string(conf_dir.join("ratchet.json")).unwrap())
            .unwrap();
    let cases = runner::discover_cases(&conf_dir.join("corpus")).unwrap();

    assert!(cases.len() >= 9, "至少包含 9 个冒烟用例");
    assert!(
        cases.iter().all(|c| !c.case_id.starts_with("wpt/")),
        "wpt/ 是 L3 语料，不应进入 L1 ratchet 批量对照"
    );
    for c in &cases {
        assert!(
            c.mapping_error.is_none(),
            "用例 {} 格子映射失败：{:?}",
            c.case_id,
            c.mapping_error
        );
        assert!(
            !c.features.is_empty(),
            "用例 {} 缺少 <meta name=\"fl-features\"> 声明",
            c.case_id
        );
        for cell in &c.cells {
            assert!(
                baseline.cells.contains_key(cell),
                "用例 {} 声明的格子 {cell} 不在 ratchet.json 中",
                c.case_id
            );
        }
    }
}

#[test]
fn parse_declared_features_handles_quotes_comments_scripts_and_order() {
    let html = r#"<!DOCTYPE html>
<html>
<head>
<!-- <meta name="fl-features" content="commented-out"> -->
<meta content='vertical, vertical-ruby, kinsoku' NAME="fl-features">
<meta name=fl-features content="kinsoku, tate-chu-yoko">
<script>const fake = '<meta name="fl-features" content="from-script">';</script>
</head>
<body></body>
</html>"#;

    let features = runner::parse_declared_features(html);
    assert_eq!(
        features,
        vec![
            "vertical".to_owned(),
            "vertical-ruby".to_owned(),
            "kinsoku".to_owned(),
            "tate-chu-yoko".to_owned(),
        ]
    );
}

/// 测试用的已登记文字集合（与 `scripts.toml` 的 id 同形）。
fn cells(case_id: &str, features: &[String]) -> Result<Vec<String>, String> {
    let scripts: std::collections::BTreeSet<String> = ["latin", "cyrillic", "japanese", "arabic"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    runner::case_cells(case_id, features, &scripts)
}

#[test]
fn case_cells_maps_smoke_dict_and_own_prefix_explicit_cells() {
    let smoke = cells(
        "smoke/japanese/vertical.html",
        &["vertical".to_owned(), "japanese/kinsoku".to_owned()],
    )
    .unwrap();
    assert_eq!(
        smoke,
        vec![
            "japanese/vertical".to_owned(),
            "japanese/kinsoku".to_owned()
        ]
    );

    let dict = cells(
        "dict/mdx/styled-entry.html",
        &[
            "scripts".to_owned(),
            "flex".to_owned(),
            "dict-mdx/flex".to_owned(),
        ],
    )
    .unwrap();
    assert_eq!(
        dict,
        vec!["dict-mdx/scripts".to_owned(), "dict-mdx/flex".to_owned()]
    );
}

#[test]
fn case_cells_rejects_foreign_prefix_unmapped_dir_and_empty_features() {
    let f = |s: &str| s.to_owned();
    // 文字用例不能给其他文字 / 词典格式的格子计数；词典用例同理。
    let e = cells(
        "smoke/japanese/vertical.html",
        &[f("vertical"), f("latin/line-break")],
    )
    .unwrap_err();
    assert!(e.contains("latin/line-break"), "{e}");
    assert!(cells("smoke/latin/basic.html", &[f("dict-mdx/scripts")]).is_err());
    assert!(cells("dict/mdx/a.html", &[f("dict-dsl/images")]).is_err());
    assert!(cells("dict/mdx/a.html", &[f("mdx/images")]).is_err());
    assert!(cells("smoke/latin/basic.html", &[f("latin/a/b")]).is_err());
    // 不在 smoke/<文字>/ 或 dict/<格式>/ 下、或没有声明特性的用例映射不到格子。
    assert!(cells("wpt/css-text/a.html", &[f("line-break")]).is_err());
    assert!(cells("smoke/latin.html", &[f("line-break")]).is_err());
    let e = cells("smoke/latin/basic.html", &[]).unwrap_err();
    assert!(e.contains("fl-features"), "{e}");
    // features/<文字>/ 同样只能用本文字前缀。
    assert!(cells("features/arabic/bidi.html", &[f("latin/line-break")]).is_err());
}

#[test]
fn case_cells_maps_fuzz_archive_like_script_dirs() {
    let f = |s: &str| s.to_owned();
    // fuzz 缩减归档到 corpus/fuzz/<文字>/，与 smoke/、features/ 同等按文字映射。
    assert_eq!(
        cells(
            "fuzz/japanese/reduced-0123456789abcdef.html",
            &[f("vertical"), f("japanese/kinsoku")]
        )
        .unwrap(),
        vec![f("japanese/vertical"), f("japanese/kinsoku")]
    );
    // 只能用本文字前缀，不能借用已登记文字或词典格式的格子。
    assert!(cells("fuzz/japanese/a.html", &[f("latin/line-break")]).is_err());
    assert!(cells("fuzz/japanese/a.html", &[f("dict-mdx/scripts")]).is_err());
    // 必须位于 fuzz/<文字>/ 之下，且声明了特性。
    assert!(cells("fuzz/a.html", &[f("line-break")]).is_err());
    assert!(cells("fuzz/latin/a.html", &[]).is_err());
}

#[test]
fn case_cells_lets_dict_cases_count_registered_script_cells() {
    let f = |s: &str| s.to_owned();
    // 词典条目是多语言内容：可以给已登记文字的格子计数。
    assert_eq!(
        cells(
            "dict/dsl/nested-indents.html",
            &[f("indentation"), f("cyrillic/line-break")]
        )
        .unwrap(),
        vec![f("dict-dsl/indentation"), f("cyrillic/line-break")]
    );
    // 未登记的前缀（不是文字 id）仍然拒绝。
    assert!(cells("dict/mdx/a.html", &[f("thai/marks")]).is_err());
    // features/<文字>/ 目录按文字映射。
    assert_eq!(
        cells(
            "features/arabic/bidi.html",
            &[f("arabic/bidi"), f("joining")]
        )
        .unwrap(),
        vec![f("arabic/bidi"), f("arabic/joining")]
    );
}

#[test]
fn batch_runner_fails_cases_without_reference_or_cells_and_scopes_discovery() {
    let tmp = std::env::temp_dir().join(format!("fl-batch-case-errors-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let corpus = tmp.join("corpus");
    let ref_dir = tmp.join("ref");
    let actual_dir = tmp.join("actual");
    fs::create_dir_all(corpus.join("smoke/latin")).unwrap();
    fs::create_dir_all(corpus.join("smoke/thai")).unwrap();
    fs::create_dir_all(corpus.join("misc")).unwrap();
    fs::create_dir_all(corpus.join("wpt/css-text")).unwrap();
    let meta = |features: &str| {
        format!(r#"<!DOCTYPE html><head><meta name="fl-features" content="{features}"></head>"#)
    };
    fs::write(corpus.join("smoke/latin/basic.html"), meta("line-break")).unwrap();
    // 参考端提取失败：没有任何参考转储。
    fs::write(corpus.join("smoke/thai/basic.html"), meta("marks")).unwrap();
    // 无 fl-features、且不在 smoke/ dict/ 下。
    fs::write(corpus.join("misc/a.html"), "<!DOCTYPE html><p>x</p>").unwrap();
    // wpt/ 是 L3 语料（verify_reftests.mjs 校验），整目录扫描时跳过，不算用例级失败。
    fs::write(
        corpus.join("wpt/css-text/b.html"),
        "<!DOCTYPE html><p>x</p>",
    )
    .unwrap();

    let v1 = "w360-h640-dpr2-f16-lhnormal";
    let stem = "smoke/latin/basic";
    for (base, engine) in [(&ref_dir, "chromium/1"), (&actual_dir, "fushi/0.1")] {
        let path = base.join(stem).join(format!("{v1}.json"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            sample_dump(engine, "smoke/latin/basic.html", v1, 8.0).to_json(),
        )
        .unwrap();
    }

    // 自动发现 variant：thai 无参考转储、misc 无格子，都计为用例级失败，不被静默跳过。
    let cases = runner::discover_cases(&corpus).unwrap();
    assert_eq!(cases.len(), 3);
    let report = runner::run_batch(&cases, &[], &ref_dir, &actual_dir, 1.0 / 64.0, None).unwrap();
    assert_eq!(report.total_runs, 1);
    assert_eq!(report.failed_runs, 0);
    let errored: Vec<&str> = report
        .case_errors
        .iter()
        .map(|e| e.case_id.as_str())
        .collect();
    assert_eq!(errored, vec!["misc/a.html", "smoke/thai/basic.html"]);
    assert!(!report.is_success());

    // 限定范围后只比对 latin：case_id 仍相对语料根，整批通过。
    let scoped = runner::discover_cases_in(&corpus, &[corpus.join("smoke/latin")]).unwrap();
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].case_id, "smoke/latin/basic.html");
    assert_eq!(scoped[0].cells, vec!["latin/line-break".to_owned()]);
    let report = runner::run_batch(&scoped, &[], &ref_dir, &actual_dir, 1.0 / 64.0, None).unwrap();
    assert!(report.is_success(), "{report:?}");
    let single =
        runner::discover_cases_in(&corpus, &[corpus.join("smoke/latin/basic.html")]).unwrap();
    assert_eq!(single, scoped);
    // 范围不在语料根下判错。
    assert!(runner::discover_cases_in(&corpus, std::slice::from_ref(&ref_dir)).is_err());

    // CLI：整个语料 → 退出码 1；--scope 只比 latin → 退出码 0。
    let bin = env!("CARGO_BIN_EXE_fl-conformance");
    let report_out = tmp.join("report.json");
    let base_args = [
        "batch",
        corpus.to_str().unwrap(),
        ref_dir.to_str().unwrap(),
        actual_dir.to_str().unwrap(),
        "--variant",
        v1,
        "--report-out",
        report_out.to_str().unwrap(),
    ];
    let whole = Command::new(bin).args(base_args).status().unwrap();
    assert_eq!(whole.code(), Some(1));
    let latin_scope = corpus.join("smoke/latin");
    let scoped_cli = Command::new(bin)
        .args(base_args)
        .args(["--scope", latin_scope.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(scoped_cli.success());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn matrix_rejects_duplicate_dimension_values() {
    let base = r#"
[dimensions]
viewport = ["360x640", "390x844"]
device_pixel_ratio = [2, 3]
font_size_px = [16, 20]
line_height = ["normal", "1.5"]
writing_mode = ["horizontal-tb", "vertical-rl"]
theme = ["light", "dark"]
ui_scale = [1, 1.25]
"#;
    let config = matrix::MatrixConfig::from_toml(base).unwrap();
    assert!(matrix::expand(&config, false).is_ok());

    for (from, to, dim) in [
        (
            r#"["360x640", "390x844"]"#,
            r#"["360x640", "360x640"]"#,
            "viewport",
        ),
        ("[2, 3]", "[2, 2.0]", "device_pixel_ratio"),
        ("[16, 20]", "[16, 16]", "font_size_px"),
        (r#"["normal", "1.5"]"#, r#"["1.5", "1.5"]"#, "line_height"),
        (r#"["light", "dark"]"#, r#"["dark", "dark"]"#, "theme"),
        ("[1, 1.25]", "[1.25, 1.25]", "ui_scale"),
    ] {
        let config = matrix::MatrixConfig::from_toml(&base.replace(from, to)).unwrap();
        let err = matrix::expand(&config, false).unwrap_err();
        assert!(err.contains(dim) && err.contains("重复"), "{dim}: {err}");
    }
}

#[test]
fn batch_runner_aggregates_pass_fail_missing_and_seeds_baseline() {
    let tmp = std::env::temp_dir().join(format!("fl-batch-runner-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let corpus = tmp.join("corpus");
    let ref_dir = tmp.join("ref");
    let actual_dir = tmp.join("actual");

    fs::create_dir_all(corpus.join("smoke/latin")).unwrap();
    fs::create_dir_all(corpus.join("smoke/arabic")).unwrap();
    fs::write(
        corpus.join("smoke/latin/basic.html"),
        r#"<!DOCTYPE html><head><meta name="fl-features" content="line-break,hyphens"></head><body></body>"#,
    )
    .unwrap();
    fs::write(
        corpus.join("smoke/arabic/basic.html"),
        r#"<!DOCTYPE html><head><meta name="fl-features" content="bidi"></head><body></body>"#,
    )
    .unwrap();

    let v1 = "w360-h640-dpr2-f16-lhnormal";
    let v2 = "w390-h844-dpr3-f20-lh1.5";
    let write_dump = |base: &Path, case_id: &str, variant: &str, engine: &str, x: f64| {
        let stem = case_id.strip_suffix(".html").unwrap();
        let path = base.join(stem).join(format!("{variant}.json"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, sample_dump(engine, case_id, variant, x).to_json()).unwrap();
    };

    // latin: v1 通过，v2 几何不一致
    write_dump(&ref_dir, "smoke/latin/basic.html", v1, "chromium/1", 8.0);
    write_dump(&actual_dir, "smoke/latin/basic.html", v1, "fushi/0.1", 8.0);
    write_dump(&ref_dir, "smoke/latin/basic.html", v2, "chromium/1", 8.0);
    write_dump(&actual_dir, "smoke/latin/basic.html", v2, "fushi/0.1", 10.0);

    // arabic: v1 通过，v2 缺少被测输出
    write_dump(&ref_dir, "smoke/arabic/basic.html", v1, "chromium/1", 8.0);
    write_dump(&actual_dir, "smoke/arabic/basic.html", v1, "fushi/0.1", 8.0);
    write_dump(&ref_dir, "smoke/arabic/basic.html", v2, "chromium/1", 8.0);

    let baseline = ratchet::Ratchet::from_json(
        r#"{"cells":{"arabic/bidi":{"pass":1,"total":2},"latin/hyphens":{"pass":1,"total":2},"latin/line-break":{"pass":1,"total":2},"thai/marks":{"pass":0,"total":0}}}"#,
    )
    .unwrap();

    let cases = runner::discover_cases(&corpus).unwrap();
    let report = runner::run_batch(
        &cases,
        &[v1.to_owned(), v2.to_owned()],
        &ref_dir,
        &actual_dir,
        1.0 / 64.0,
        Some(&baseline),
    )
    .unwrap();

    assert_eq!(report.total_runs, 4);
    assert_eq!(report.passed_runs, 2);
    assert_eq!(report.q1_geometry_runs, 2);
    assert_eq!(report.q2_passed_runs, 2);
    assert_eq!(report.failed_runs, 2);
    assert_eq!(report.ratchet.cells["latin/line-break"].pass, 1);
    assert_eq!(report.ratchet.cells["latin/line-break"].total, 2);
    assert_eq!(report.ratchet.cells["arabic/bidi"].pass, 1);
    assert_eq!(report.ratchet.cells["arabic/bidi"].total, 2);
    assert_eq!(report.ratchet.cells["thai/marks"].pass, 0);
    assert_eq!(report.ratchet.cells["thai/marks"].total, 0);
    assert!(
        ratchet::check(&baseline, &report.ratchet).is_empty(),
        "未退步的批次汇总应通过 ratchet check"
    );

    // CLI 端到端验证：matrix + batch + ratchet check
    let bin = env!("CARGO_BIN_EXE_fl-conformance");
    let matrix_toml = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/matrix.toml");
    let mat_out = Command::new(bin)
        .args([
            "matrix",
            matrix_toml.to_str().unwrap(),
            "--core-only",
            "--active-dims",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(mat_out.status.success());
    let parsed: Vec<matrix::ExpandedVariant> = serde_json::from_slice(&mat_out.stdout).unwrap();
    assert_eq!(parsed.len(), 3);

    let baseline_path = tmp.join("baseline.json");
    let ratchet_out = tmp.join("ratchet-out.json");
    let report_out = tmp.join("report-out.json");
    fs::write(&baseline_path, baseline.to_json()).unwrap();

    // 有 2 处失败，batch 应返回退出码 1，但仍产出 ratchet-out 与 report-out
    let batch_fail = Command::new(bin)
        .args([
            "batch",
            corpus.to_str().unwrap(),
            ref_dir.to_str().unwrap(),
            actual_dir.to_str().unwrap(),
            "--variant",
            v1,
            "--variant",
            v2,
            "--baseline",
            baseline_path.to_str().unwrap(),
            "--ratchet-out",
            ratchet_out.to_str().unwrap(),
            "--report-out",
            report_out.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert_eq!(batch_fail.code(), Some(1));

    let check_ok = Command::new(bin)
        .args([
            "ratchet",
            "check",
            baseline_path.to_str().unwrap(),
            ratchet_out.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(check_ok.success());

    // 仅跑 v1（全通过）时 batch 应返回退出码 0
    let batch_ok = Command::new(bin)
        .args([
            "batch",
            corpus.to_str().unwrap(),
            ref_dir.to_str().unwrap(),
            actual_dir.to_str().unwrap(),
            "--variant",
            v1,
            "--report-out",
            report_out.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(batch_ok.success());

    let _ = fs::remove_dir_all(&tmp);
}
