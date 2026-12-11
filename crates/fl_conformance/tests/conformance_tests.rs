use std::path::Path;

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
