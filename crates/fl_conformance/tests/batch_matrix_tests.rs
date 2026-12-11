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
    for c in &cases {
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

#[test]
fn case_cells_maps_smoke_dict_and_explicit_cross_cells() {
    let smoke = runner::case_cells(
        "smoke/japanese/vertical.html",
        &["vertical".to_owned(), "latin/line-break".to_owned()],
    );
    assert_eq!(
        smoke,
        vec![
            "japanese/vertical".to_owned(),
            "latin/line-break".to_owned()
        ]
    );

    let dict = runner::case_cells(
        "dict/mdx/styled-entry.html",
        &["scripts".to_owned(), "flex".to_owned()],
    );
    assert_eq!(
        dict,
        vec!["dict-mdx/scripts".to_owned(), "dict-mdx/flex".to_owned()]
    );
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
