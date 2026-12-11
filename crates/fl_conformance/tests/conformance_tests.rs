use std::fs;
use std::path::Path;
use std::process::Command;

use fl_conformance::{coverage, diff, ratchet};
use fl_tree::{BoxNode, Cluster, DumpMeta, LayoutDump, Rect, Size, TextRun, SCHEMA};

fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect {
        x,
        y,
        width: w,
        height: h,
    }
}

fn dump(engine: &str, cluster_x: f64) -> LayoutDump {
    LayoutDump {
        schema: SCHEMA.to_owned(),
        meta: DumpMeta {
            engine: engine.to_owned(),
            case_id: "smoke/latin/basic.html".to_owned(),
            variant: "w360-f16".to_owned(),
            viewport: Size {
                width: 360.0,
                height: 640.0,
            },
            device_pixel_ratio: 1.0,
        },
        root: BoxNode {
            path: String::new(),
            tag: "html".to_owned(),
            rect: rect(0.0, 0.0, 360.0, 640.0),
            texts: vec![],
            children: vec![BoxNode {
                path: "1".to_owned(),
                tag: "body".to_owned(),
                rect: rect(8.0, 8.0, 344.0, 20.0),
                texts: vec![TextRun {
                    node_index: 0,
                    clusters: vec![
                        Cluster {
                            offset: 0,
                            text: "a".to_owned(),
                            rects: vec![rect(8.0, 8.0, 9.0, 20.0)],
                        },
                        Cluster {
                            offset: 1,
                            text: "b".to_owned(),
                            rects: vec![rect(cluster_x, 8.0, 9.0, 20.0)],
                        },
                    ],
                }],
                children: vec![],
            }],
        },
    }
}

#[test]
fn identical_dumps_pass_even_across_engines() {
    let r = dump("chromium/x", 17.0);
    let a = dump("fushi-layout/x", 17.0);
    assert!(diff::compare(&r, &a, diff::DEFAULT_TOLERANCE).is_empty());
}

#[test]
fn within_one_64th_passes_beyond_fails() {
    let r = dump("chromium/x", 17.0);
    assert!(diff::compare(&r, &dump("t", 17.0 + 1.0 / 64.0), diff::DEFAULT_TOLERANCE).is_empty());
    let out = diff::compare(&r, &dump("t", 17.0 + 1.0 / 32.0), diff::DEFAULT_TOLERANCE);
    assert_eq!(out.len(), 1);
    assert!(matches!(&out[0], diff::Mismatch::ClusterRect { text, offset: 1, .. } if text == "b"));
}

#[test]
fn different_variant_is_meta_mismatch() {
    let r = dump("chromium/x", 17.0);
    let mut a = dump("t", 17.0);
    a.meta.variant = "w768-f16".to_owned();
    let out = diff::compare(&r, &a, diff::DEFAULT_TOLERANCE);
    assert!(matches!(
        &out[0],
        diff::Mismatch::Meta {
            field: "variant",
            ..
        }
    ));
}

#[test]
fn json_roundtrip_and_schema_check() {
    let d = dump("chromium/x", 17.0);
    assert_eq!(LayoutDump::from_json(&d.to_json()).unwrap(), d);
    let wrong = d.to_json().replace(SCHEMA, "fl-tree/0");
    assert!(LayoutDump::from_json(&wrong).is_err());
}

#[test]
fn ratchet_rejects_regression_and_missing_cell() {
    let base = ratchet::Ratchet::from_json(r#"{"cells":{"latin/line-break":{"pass":3,"total":5},"arabic/joining":{"pass":0,"total":4}}}"#).unwrap();
    let worse =
        ratchet::Ratchet::from_json(r#"{"cells":{"latin/line-break":{"pass":2,"total":5}}}"#)
            .unwrap();
    assert_eq!(ratchet::check(&base, &worse).len(), 2);
    let better = ratchet::Ratchet::from_json(r#"{"cells":{"latin/line-break":{"pass":5,"total":5},"arabic/joining":{"pass":1,"total":4}}}"#).unwrap();
    assert!(ratchet::check(&base, &better).is_empty());
    let bumped = ratchet::bump(&base, &better);
    assert_eq!(bumped.cells["latin/line-break"].pass, 5);
}

/// 真实登记源必须自洽：Fushi 全部界面语言都有 T0 文字、冒烟语料和守卫格子。
#[test]
fn repository_registry_is_complete() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance");
    let errors = coverage::check_dir(&dir).expect("登记源可读");
    assert!(errors.is_empty(), "语言覆盖守卫红：\n{}", errors.join("\n"));
}

#[test]
fn coverage_catches_unmapped_ui_locale() {
    let scripts: coverage::ScriptsFile = toml::from_str(
        r#"
[locales]
en = "latin"
[scripts.latin]
name = "Latin"
tier = 0
features = ["line-break"]
"#,
    )
    .unwrap();
    let r = ratchet::Ratchet::from_json(r#"{"cells":{"latin/line-break":{"pass":0,"total":0}}}"#)
        .unwrap();
    let locales = vec!["en".to_owned(), "fa".to_owned()];
    let errors = coverage::check(&scripts, &locales, &r, |_| true);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("fa"));
}

#[test]
fn dictionary_guard_catches_unregistered_format_and_bad_target() {
    use fl_conformance::dictionaries;
    let dicts: dictionaries::DictionariesFile = toml::from_str(
        r#"
[formats.mdx]
name = "MDict"
content = "html"
capabilities = ["scripts"]

[[targets]]
name = "Some MDX"
format = "mdx"
needs = ["scripts", "jquery"]
"#,
    )
    .unwrap();
    let r = ratchet::Ratchet::from_json(r#"{"cells":{"dict-mdx/scripts":{"pass":0,"total":0}}}"#)
        .unwrap();
    let formats = vec!["mdx".to_owned(), "epwing".to_owned()];
    let errors = dictionaries::check(&dicts, &formats, &r, |_| true);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors.iter().any(|e| e.contains("epwing")));
    assert!(errors.iter().any(|e| e.contains("jquery")));
}

#[test]
fn diff_catches_box_path_and_cluster_offset_mismatch() {
    let r = dump("chromium/x", 17.0);
    let mut a = dump("fushi-layout/x", 17.0);
    a.root.children[0].path = "0".to_owned();
    a.root.children[0].texts[0].clusters[1].offset = 3;

    let out = diff::compare(&r, &a, diff::DEFAULT_TOLERANCE);
    assert_eq!(out.len(), 2, "{out:?}");
    assert!(matches!(
        &out[0],
        diff::Mismatch::Path { reference, actual } if reference == "1" && actual == "0"
    ));
    assert!(matches!(
        &out[1],
        diff::Mismatch::ClusterOffset {
            index: 1,
            reference: 1,
            actual: 3,
            ..
        }
    ));
}

#[test]
fn diff_rejects_invalid_tolerance_and_computes_max_delta() {
    let r = dump("chromium/x", 17.0);
    let a = dump("fushi-layout/x", 17.5);
    assert!(!diff::compare(&r, &r, -1.0).is_empty());
    assert!(!diff::compare(&r, &r, f64::NAN).is_empty());
    assert!(!diff::compare(&r, &r, f64::INFINITY).is_empty());

    let out = diff::compare(&r, &a, diff::DEFAULT_TOLERANCE);
    assert_eq!(diff::max_rect_delta(&out), Some(0.5));
}

#[test]
fn ratchet_rejects_invalid_new_cell_and_corrupted_baseline() {
    let base =
        ratchet::Ratchet::from_json(r#"{"cells":{"latin/line-break":{"pass":4,"total":3}}}"#)
            .unwrap();
    let results = ratchet::Ratchet::from_json(
        r#"{"cells":{"latin/line-break":{"pass":4,"total":4},"thai/marks":{"pass":2,"total":1}}}"#,
    )
    .unwrap();
    let errors = ratchet::check(&base, &results);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors.iter().any(|e| e.contains("基线非法")));
    assert!(errors.iter().any(|e| e.contains("新增格子")));
}

#[test]
fn coverage_catches_duplicates_bad_tier_stale_locale_and_orphan_cell() {
    let scripts: coverage::ScriptsFile = toml::from_str(
        r#"
[locales]
en = "latin"
fr = "latin"
[scripts.latin]
name = "Latin"
tier = 0
features = ["line-break", "line-break"]
[scripts.weird]
name = "Weird"
tier = 2
features = ["basic"]
"#,
    )
    .unwrap();
    let r = ratchet::Ratchet::from_json(
        r#"{"cells":{"latin/line-break":{"pass":1,"total":0},"latin/typo":{"pass":0,"total":0}}}"#,
    )
    .unwrap();
    let locales = vec!["en".to_owned(), "en".to_owned()];
    let errors = coverage::check(&scripts, &locales, &r, |_| true);
    assert!(errors.iter().any(|e| e.contains("重复界面语言")));
    assert!(errors.iter().any(|e| e.contains("不在 ui_locales.txt")));
    assert!(errors.iter().any(|e| e.contains("重复特性")));
    assert!(errors.iter().any(|e| e.contains("tier 必须为 0 或 1")));
    assert!(errors.iter().any(|e| e.contains("大于总数")));
    assert!(errors.iter().any(|e| e.contains("latin/typo")));
}

#[test]
fn coverage_accepts_dict_cells_registered_in_dictionaries_toml() {
    let scripts: coverage::ScriptsFile = toml::from_str(
        r#"
[locales]
en = "latin"
[scripts.latin]
name = "Latin"
tier = 0
features = ["line-break"]
"#,
    )
    .unwrap();
    // 与词典登记源（dictionaries.toml）同形：未知字段（name / content / targets）忽略。
    let dict_cells = coverage::dictionary_cells(
        r#"
[formats.mdx]
name = "MDict"
content = "html"
capabilities = ["scripts", "ruby"]

[[targets]]
name = "Some MDX"
format = "mdx"
needs = ["scripts"]
"#,
    )
    .unwrap();
    assert!(dict_cells.contains("dict-mdx/scripts"));
    assert!(dict_cells.contains("dict-mdx/ruby"));

    let r = ratchet::Ratchet::from_json(
        r#"{"cells":{
            "latin/line-break":{"pass":0,"total":0},
            "dict-mdx/scripts":{"pass":0,"total":0},
            "dict-mdx/jquery":{"pass":0,"total":0}
        }}"#,
    )
    .unwrap();
    let locales = vec!["en".to_owned()];
    let errors =
        coverage::check_with_registered_cells(&scripts, &locales, &r, |_| true, &dict_cells);
    // 登记过的 dict 格子放行；没登记的能力（jquery）仍判孤儿。
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("dict-mdx/jquery"));

    // 没有词典登记源时，dict 格子一律无登记来源。
    let errors = coverage::check(&scripts, &locales, &r, |_| true);
    assert_eq!(errors.len(), 2, "{errors:?}");

    assert!(coverage::dictionary_cells("formats = 1").is_err());
}

#[test]
fn fonts_guard_catches_manifest_css_and_t0_mismatches() {
    let scripts: coverage::ScriptsFile = toml::from_str(
        r#"
[locales]
en = "latin"
[scripts.latin]
name = "Latin"
tier = 0
features = ["line-break"]
"#,
    )
    .unwrap();
    let manifest: coverage::FontsManifest = serde_json::from_str(
        r#"{
            "source": "https://example.invalid/",
            "files": [
                { "family": "A", "path": "a.ttf", "file": "A.ttf", "sha256": "not-hex" },
                { "family": "B", "path": "b.ttf", "file": "B.ttf", "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" }
            ]
        }"#,
    )
    .unwrap();
    let css = r#"
/* --fl-font-latin: "A"; */
@font-face { font-family: "A"; src: url("files/A.ttf"); }
@font-face { font-family: "C"; src: url("files/C.ttf"); }
"#;
    let errors = coverage::check_fonts(&manifest, css, &scripts);
    assert!(errors.iter().any(|e| e.contains("sha256 格式非法")));
    assert!(errors.iter().any(|e| e.contains("C.ttf")));
    assert!(errors.iter().any(|e| e.contains("B.ttf")));
    assert!(errors.iter().any(|e| e.contains("--fl-font-latin")));
}

#[test]
fn matrix_and_divergences_guards_catch_invalid_entries() {
    let matrix: coverage::MatrixFile = toml::from_str(
        r#"
[dimensions]
viewport = ["0x640", "360x640"]
device_pixel_ratio = [1.0, 2.0]
font_size_px = [16]
line_height = ["normal"]
writing_mode = ["horizontal-tb"]
theme = ["light"]
ui_scale = [1.0]

[[core]]
viewport = "360x640"
device_pixel_ratio = 3.0
font_size_px = 16
line_height = "normal"
writing_mode = "horizontal-tb"
theme = "dark"
ui_scale = 1.0
"#,
    )
    .unwrap();
    let m_errors = coverage::check_matrix(&matrix);
    assert!(m_errors.iter().any(|e| e.contains("0x640")));
    assert!(m_errors.iter().any(|e| e.contains("device_pixel_ratio=3")));
    assert!(m_errors.iter().any(|e| e.contains("theme=dark")));

    let divs: coverage::DivergencesFile = toml::from_str(
        r#"
[[divergence]]
case = "smoke/japanese/vertical.html"
variant = "*"
chromium = "A"
webkit = "B"
spec = "none"
ruling = "gecko"
decided_by = ""
date = "2026-12-11"
"#,
    )
    .unwrap();
    let d_errors = coverage::check_divergences(&divs);
    assert!(d_errors.iter().any(|e| e.contains("ruling=gecko")));
    assert!(d_errors.iter().any(|e| e.contains("decided_by")));
}

#[test]
fn cli_validates_tolerance_and_ratchet_bump_exit_code() {
    let bin = env!("CARGO_BIN_EXE_fl-conformance");
    let tmp = std::env::temp_dir().join(format!("fl-conformance-test-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();

    let dump_path = tmp.join("dump.json");
    fs::write(&dump_path, dump("chromium/x", 17.0).to_json()).unwrap();

    for bad in ["-0.1", "NaN", "inf"] {
        let status = Command::new(bin)
            .args([
                "diff",
                dump_path.to_str().unwrap(),
                dump_path.to_str().unwrap(),
                "--tolerance",
                bad,
            ])
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(2), "容差 {bad} 应返回退出码 2");
    }

    let base_path = tmp.join("base.json");
    let worse_path = tmp.join("worse.json");
    let base_content = "{\n  \"cells\": {\n    \"latin/line-break\": {\n      \"pass\": 3,\n      \"total\": 5\n    }\n  }\n}\n";
    fs::write(&base_path, base_content).unwrap();
    fs::write(
        &worse_path,
        r#"{"cells":{"latin/line-break":{"pass":2,"total":5}}}"#,
    )
    .unwrap();

    let status = Command::new(bin)
        .args([
            "ratchet",
            "bump",
            base_path.to_str().unwrap(),
            worse_path.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1), "ratchet bump 遇退步应返回退出码 1");
    assert_eq!(
        fs::read_to_string(&base_path).unwrap(),
        base_content,
        "遇退步时不得改写基线文件"
    );

    let _ = fs::remove_dir_all(&tmp);
}
