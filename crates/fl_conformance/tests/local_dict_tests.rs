use std::fs;
use std::path::Path;
use std::process::Command;

use fl_conformance::local_dict;
use fl_tree::{BoxNode, Cluster, DumpMeta, LayoutDump, Rect, Size, TextRun, SCHEMA};

fn entry_dump(
    engine: &str,
    case_id: &str,
    variant: &str,
    cluster_text: &str,
    cluster_x: f64,
) -> LayoutDump {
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
                    height: 40.0,
                },
                texts: vec![TextRun {
                    node_index: 0,
                    clusters: vec![Cluster {
                        offset: 0,
                        text: cluster_text.to_owned(),
                        rects: vec![Rect {
                            x: cluster_x,
                            y: 8.0,
                            width: 12.0,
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
fn fingerprint_detects_dictionary_css_and_script_features() {
    let html = r#"<!DOCTYPE html>
<style>
:root { --accent: #1d4e89; }
.hw { display: flex; }
.pron::before { content: "/"; position: absolute; }
.badge { border-radius: 4px; transform: translateY(-1px); }
</style>
<body>
<ruby>灯<rt>とう</rt></ruby>
<a href="entry://lamp">lamp</a><a href="sound://a.mp3">play</a>
<script src="jquery.min.js"></script>
</body>"#;
    let feats = local_dict::fingerprint_html(html);
    for expected in [
        "custom-properties",
        "flex",
        "pseudo-elements",
        "positioning",
        "box-decoration",
        "transforms-transitions",
        "ruby",
        "entry-links",
        "sound-links",
        "scripts",
        "script-src",
        "jquery",
    ] {
        assert!(
            feats.iter().any(|f| f == expected),
            "应检测到特征 {expected}，实际为 {feats:?}"
        );
    }
}

#[test]
fn local_dict_redacts_all_copyrighted_text_filenames_and_clusters() {
    let tmp = std::env::temp_dir().join(format!("fl-local-dict-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let entries_dir = tmp.join("entries");
    let ref_dir = tmp.join("ref");
    let actual_dir = tmp.join("actual");
    fs::create_dir_all(&entries_dir).unwrap();

    let variant = "w360-h640-dpr2-f16-lhnormal";
    let secret_headword_pass = "SECRET_HEADWORD_ALPHA_111";
    let secret_headword_fail = "SECRET_HEADWORD_BETA_222";
    let secret_body = "COPYRIGHTED_DICTIONARY_DEFINITION_999";
    let secret_cluster = "PRIVATE_CLUSTER_GLYPH_TOKEN";

    fs::write(
        entries_dir.join(format!("{secret_headword_pass}.html")),
        format!("<!DOCTYPE html><style>.a{{display:flex}}</style><body>{secret_body}</body>"),
    )
    .unwrap();
    fs::write(
        entries_dir.join(format!("{secret_headword_fail}.html")),
        format!(
            "<!DOCTYPE html><style>:root{{--c:#000}}.x::before{{content:'a'}}</style><body>{secret_body}<script>var j='jquery';</script></body>"
        ),
    )
    .unwrap();

    let write_dump = |base: &Path, stem: &str, dump: &LayoutDump| {
        let p = base.join(stem).join(format!("{variant}.json"));
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, dump.to_json()).unwrap();
    };

    // 条目 1 通过
    write_dump(
        &ref_dir,
        secret_headword_pass,
        &entry_dump(
            "chromium/1",
            &format!("{secret_headword_pass}.html"),
            variant,
            secret_cluster,
            8.0,
        ),
    );
    write_dump(
        &actual_dir,
        secret_headword_pass,
        &entry_dump(
            "fushi/0.1",
            &format!("{secret_headword_pass}.html"),
            variant,
            secret_cluster,
            8.0,
        ),
    );

    // 条目 2 几何失败 + 模拟 cluster 文本差异（也要脱敏！）
    write_dump(
        &ref_dir,
        secret_headword_fail,
        &entry_dump(
            "chromium/1",
            &format!("{secret_headword_fail}.html"),
            variant,
            secret_cluster,
            8.0,
        ),
    );
    write_dump(
        &actual_dir,
        secret_headword_fail,
        &entry_dump(
            "fushi/0.1",
            &format!("{secret_headword_fail}.html"),
            variant,
            secret_cluster,
            12.5,
        ),
    );

    let md_out = tmp.join("report.md");
    let bin = env!("CARGO_BIN_EXE_fl-conformance");
    let output = Command::new(bin)
        .args([
            "local-dict",
            entries_dir.to_str().unwrap(),
            ref_dir.to_str().unwrap(),
            actual_dir.to_str().unwrap(),
            "--name",
            "Sample Private Dict",
            "--format",
            "mdx",
            "--variant",
            variant,
            "--sample",
            "10",
            "--seed",
            "7",
            "--markdown-out",
            md_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    // 有 1 条失败，退出码应为 1。
    assert_eq!(output.status.code(), Some(1));
    let json_text = String::from_utf8(output.stdout).unwrap();
    let md_text = fs::read_to_string(&md_out).unwrap();
    let stderr_text = String::from_utf8(output.stderr).unwrap();

    // 严禁泄漏任何版权词头、正文或字素簇原文！
    for secret in [
        secret_headword_pass,
        secret_headword_fail,
        secret_body,
        secret_cluster,
    ] {
        assert!(
            !json_text.contains(secret),
            "JSON 报告泄漏了敏感内容 {secret}"
        );
        assert!(
            !md_text.contains(secret),
            "Markdown 报告泄漏了敏感内容 {secret}"
        );
        assert!(
            !stderr_text.contains(secret),
            "stderr 泄漏了敏感内容 {secret}"
        );
    }

    assert!(json_text.contains("\"passed\": 1"));
    assert!(json_text.contains("\"failed\": 1"));
    assert!(json_text.contains("\"cluster_rect\": 1"));
    assert!(md_text.contains("Sample Private Dict"));
    assert!(md_text.contains("50.00%"));
    assert!(md_text.contains("custom-properties"));
    assert!(md_text.contains("pseudo-elements"));

    let _ = fs::remove_dir_all(&tmp);
}
