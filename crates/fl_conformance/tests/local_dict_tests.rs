use std::fs;
use std::path::Path;
use std::process::Command;

use fl_conformance::diff::Mismatch;
use fl_conformance::local_dict;
use fl_tree::Rect;
use serde_json::json;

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

fn rect(x: f64) -> Rect {
    Rect {
        x,
        y: 8.0,
        width: 12.0,
        height: 20.0,
    }
}

const SECRET: &str = "SECRET_x-secretword";

/// 序列化后的脱敏结果不得含任何哨兵字符串（不区分大小写）。
fn assert_no_secret(r: &local_dict::RedactedMismatch) {
    let json = serde_json::to_string(r).unwrap().to_ascii_lowercase();
    assert!(!json.contains("secret"), "脱敏结果泄漏：{json}");
}

#[test]
fn redaction_whitelist_covers_every_mismatch_variant() {
    let s = || SECRET.to_owned();
    // 每个变体的每个字符串字段都放哨兵（包括 path：非纯数字路径必须被丢弃）。
    let all: Vec<Mismatch> = vec![
        Mismatch::Meta {
            field: "case_id",
            reference: s(),
            actual: s(),
        },
        Mismatch::Tag {
            path: s(),
            reference: s(),
            actual: s(),
        },
        Mismatch::Tag {
            path: "1/0".to_owned(),
            reference: "x-secretword".to_owned(),
            actual: "div".to_owned(),
        },
        Mismatch::MissingChild {
            path: s(),
            index: 3,
        },
        Mismatch::ExtraChild {
            path: s(),
            index: 4,
        },
        Mismatch::BoxRect {
            path: s(),
            reference: rect(0.0),
            actual: rect(1.5),
        },
        Mismatch::TextNodes {
            path: s(),
            reference: vec![0, 2],
            actual: vec![0],
        },
        Mismatch::Clusters {
            path: s(),
            node_index: 1,
            reference: vec![s(), s()],
            actual: vec![s()],
        },
        Mismatch::ClusterRect {
            path: "1/2".to_owned(),
            node_index: 0,
            offset: 5,
            text: s(),
            reference: vec![rect(0.0)],
            actual: vec![rect(0.25)],
        },
        Mismatch::Path {
            reference: s(),
            actual: s(),
        },
        Mismatch::ClusterOffset {
            path: s(),
            node_index: 2,
            index: 1,
            text: s(),
            reference: 3,
            actual: 6,
        },
        Mismatch::FragmentCount {
            path: s(),
            reference: 2,
            actual: 1,
        },
        Mismatch::FragmentRect {
            path: s(),
            index: 1,
            reference: rect(0.0),
            actual: rect(0.25),
        },
    ];
    // 每个变体都必须出现在上面的哨兵清单里：新增变体时这里的穷举匹配编译失败，逼着补哨兵。
    let mut covered = std::collections::BTreeSet::new();
    for m in &all {
        covered.insert(match m {
            Mismatch::Meta { .. } => "meta",
            Mismatch::Path { .. } => "path",
            Mismatch::Tag { .. } => "tag",
            Mismatch::MissingChild { .. } => "missing_child",
            Mismatch::ExtraChild { .. } => "extra_child",
            Mismatch::BoxRect { .. } => "box_rect",
            Mismatch::TextNodes { .. } => "text_nodes",
            Mismatch::Clusters { .. } => "clusters",
            Mismatch::ClusterOffset { .. } => "cluster_offset",
            Mismatch::ClusterRect { .. } => "cluster_rect",
            Mismatch::FragmentCount { .. } => "fragment_count",
            Mismatch::FragmentRect { .. } => "fragment_rect",
        });
    }
    assert_eq!(covered.len(), 12, "哨兵清单漏了变体：{covered:?}");
    for m in &all {
        let r = local_dict::redact_mismatch(m);
        assert_no_secret(&r);
        assert_ne!(r.kind, "unknown");
    }
    let co = local_dict::redact_mismatch(&all[10]);
    assert_eq!(
        (co.kind.as_str(), co.node_index, co.index, co.path),
        ("cluster_offset", Some(2), Some(1), None)
    );
    assert_eq!(local_dict::redact_mismatch(&all[9]).kind, "path");
    let tag = local_dict::redact_mismatch(&all[2]);
    assert_eq!(tag.kind, "tag");
    assert_eq!(tag.path.as_deref(), Some("1/0"));
    let cr = local_dict::redact_mismatch(&all[8]);
    assert_eq!(cr.offset, Some(5));
    assert_eq!(cr.max_rect_delta, Some(0.25));
    let cl = local_dict::redact_mismatch(&all[7]);
    assert_eq!((cl.reference_len, cl.actual_len), (Some(2), Some(1)));
    assert_eq!(local_dict::redact_mismatch(&all[0]).field, Some("case_id"));

    // 将来的变体（#22 的 path / cluster_offset，以及任意未知变体）按 JSON 形状走同一白名单。
    let future = [
        json!({"kind": "path", "reference": SECRET, "actual": SECRET}),
        json!({"kind": "cluster_offset", "path": "1", "node_index": 0, "index": 2,
               "text": SECRET, "reference": 3, "actual": 6}),
        json!({"kind": "brand_new", "path": SECRET, "label": SECRET, "text": SECRET,
               "reference": [SECRET], "actual": {"name": SECRET}}),
        json!({"kind": SECRET, "field": SECRET}),
    ];
    for v in &future {
        assert_no_secret(&local_dict::redact_mismatch_value(v));
    }
    let off = local_dict::redact_mismatch_value(&future[1]);
    assert_eq!((off.kind.as_str(), off.index), ("cluster_offset", Some(2)));
    assert_eq!(
        local_dict::redact_mismatch_value(&future[3]).kind,
        "unknown"
    );
}

#[test]
fn decode_entry_follows_bom_and_meta_charset() {
    let text = "<p>机密释义</p>";
    let gbk_src = format!("<meta charset=\"gbk\">{text}");
    let (gbk, _, _) = encoding_rs::GBK.encode(&gbk_src);
    assert!(local_dict::decode_entry(&gbk).unwrap().contains("机密释义"));

    let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode(
        "<meta http-equiv=\"Content-Type\" content=\"text/html; charset=Shift_JIS\"><p>辞書</p>",
    );
    assert!(local_dict::decode_entry(&sjis).unwrap().contains("辞書"));

    let mut utf16 = vec![0xFF, 0xFE];
    for u in text.encode_utf16() {
        utf16.extend_from_slice(&u.to_le_bytes());
    }
    assert_eq!(local_dict::decode_entry(&utf16).unwrap(), text);

    let mut bom8 = vec![0xEF, 0xBB, 0xBF];
    bom8.extend_from_slice(text.as_bytes());
    assert_eq!(local_dict::decode_entry(&bom8).unwrap(), text);

    // 没有声明且不是合法 UTF-8：解不出来。
    assert!(local_dict::decode_entry(&[b'<', b'p', b'>', 0xC3, 0x28, 0xFF]).is_none());
}

#[test]
fn size_buckets_hide_exact_lengths() {
    assert_eq!(local_dict::size_bucket(0), "<1KiB");
    assert_eq!(local_dict::size_bucket(1023), "<1KiB");
    assert_eq!(local_dict::size_bucket(1024), "1-4KiB");
    assert_eq!(local_dict::size_bucket(20_000), "16-64KiB");
    assert_eq!(local_dict::size_bucket(1 << 20), ">=64KiB");
}

#[test]
fn entries_dir_inside_corpus_is_rejected() {
    assert!(local_dict::check_entries_dir_outside_corpus(Path::new(
        "/repo/conformance/corpus/dict/mine"
    ))
    .is_err());
    assert!(local_dict::check_entries_dir_outside_corpus(Path::new(
        "/repo/conformance/local-dict/mine"
    ))
    .is_ok());
}

/// 假参考端 / 被测端：按条目里的 ASCII 标记制造各类差异。转储里故意放满哨兵字符串
/// （自定义标签名、簇文本、case_id 带词头文件名），检验它们一个都不进报告。
fn write_fake_sides(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("sides.mjs");
    fs::write(
        &path,
        r#"import { readFileSync, writeFileSync } from 'node:fs';
const [role, html, out, caseId, variant] = process.argv.slice(2);
const s = readFileSync(html, 'latin1');
const has = (m) => s.includes(m);
if (role === 'crash') process.exit(3);
if (role === 'ref' && has('MODE_REF_FAIL')) process.exit(1);
if (role === 'engine' && has('MODE_ENGINE_FAIL')) process.exit(1);
const eng = role === 'engine';
const child = {
  path: '1',
  tag: eng && has('MODE_TAG') ? 'x-secretword-other' : 'x-secretword',
  rect: { x: 8, y: 8, width: 344, height: 40 },
  texts: [{ node_index: 0, clusters: [{
    offset: 0,
    text: eng && has('MODE_CLUSTERS') ? 'SECRET_CLUSTER_OTHER' : 'SECRET_CLUSTER',
    rects: [{ x: eng && has('MODE_RECT') ? 12.5 : 8, y: 8, width: 12, height: 20 }],
  }] }],
};
if (eng && has('MODE_CHILD')) child.children = [{ path: '1/0', tag: 'x-secretword', rect: { x: 0, y: 0, width: 1, height: 1 } }];
writeFileSync(out, JSON.stringify({
  schema: 'fl-tree/2',
  meta: { engine: role, case_id: eng && has('MODE_META') ? caseId + '-SECRET_META' : caseId,
          variant: variant ?? 'w360-h640-dpr2-f16-lhnormal', viewport: { width: 360, height: 640 }, device_pixel_ratio: 2 },
  root: { path: '', tag: 'html', rect: { x: 0, y: 0, width: 360, height: 640 }, children: [child] },
}));
"#,
    )
    .unwrap();
    path
}

struct Fixture {
    tmp: std::path::PathBuf,
    entries: std::path::PathBuf,
    sides: std::path::PathBuf,
}

fn fixture(name: &str) -> Fixture {
    let tmp = std::env::temp_dir().join(format!("fl local dict {name} {}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let entries = tmp.join("SECRET_DICT_ROOT");
    let sub = entries.join("SECRET_SUBDIR");
    fs::create_dir_all(&sub).unwrap();
    let page = |mode: &str| {
        format!(
            "<!DOCTYPE html><meta charset=\"utf-8\"><style>:root{{--c:#000}}.SECRET_CLASS::before{{content:'a'}}</style>\
             <body><x-secretword class=\"SECRET_CLASS\" data-k=\"SECRET_ATTR\">SECRET_BODY {mode}</x-secretword></body>"
        )
    };
    for mode in [
        "MODE_PASS",
        "MODE_TAG",
        "MODE_RECT",
        "MODE_CLUSTERS",
        "MODE_CHILD",
        "MODE_META",
        "MODE_ENGINE_FAIL",
        "MODE_REF_FAIL",
    ] {
        fs::write(sub.join(format!("SECRET_HEADWORD_{mode}.html")), page(mode)).unwrap();
    }
    let (gbk, _, _) = encoding_rs::GBK
        .encode("<!DOCTYPE html><meta charset=\"gbk\"><body>机密释义 MODE_PASS</body>");
    fs::write(entries.join("SECRET_HEADWORD_GBK.html"), gbk).unwrap();
    fs::write(
        entries.join("SECRET_HEADWORD_BROKEN.html"),
        [b"<p>SECRET_BODY ".as_slice(), &[0xC3, 0x28, 0xFF]].concat(),
    )
    .unwrap();
    let sides = write_fake_sides(&tmp);
    Fixture {
        tmp,
        entries,
        sides,
    }
}

fn run_cli(fx: &Fixture, engine_role: &str, md_out: &Path, list: &Path) -> std::process::Output {
    let bin = env!("CARGO_BIN_EXE_fl-conformance");
    let ref_cmd = format!(
        "node \"{}\" ref {{html}} {{out}} {{case_id}}",
        fx.sides.display()
    );
    let engine_cmd = format!(
        "node \"{}\" {engine_role} {{html}} {{out}} {{case_id}} {{variant}}",
        fx.sides.display()
    );
    Command::new(bin)
        // --ref-cmd 自定义参考时必须显式给后端（见 pair_run::PairRunner::run_engine）。
        .env("FL_GLYPH_METRICS", "freetype")
        .args([
            "local-dict",
            fx.entries.to_str().unwrap(),
            "--name",
            "Sample Private Dict",
            "--format",
            "mdx",
            "--sample",
            "100",
            "--seed",
            "7",
            "--ref-cmd",
            &ref_cmd,
            "--engine-cmd",
            &engine_cmd,
            "--markdown-out",
            md_out.to_str().unwrap(),
            "--sample-list",
            list.to_str().unwrap(),
            "--work",
            fx.tmp.to_str().unwrap(),
        ])
        .output()
        .unwrap()
}

const SENTINELS: [&str; 10] = [
    "secret", // 覆盖全部 SECRET_* 与自定义标签 x-secretword（不区分大小写）
    "SECRET_HEADWORD",
    "SECRET_SUBDIR",
    "SECRET_BODY",
    "SECRET_CLASS",
    "SECRET_ATTR",
    "SECRET_CLUSTER",
    "x-secretword",
    "机密释义",
    "SECRET_DICT_ROOT",
];

#[test]
fn local_dict_runs_both_sides_itself_and_reports_nothing_from_entries() {
    let fx = fixture("e2e");
    let md_out = fx.tmp.join("report.md");
    let list = fx.tmp.join("sample.local.json");
    let output = run_cli(&fx, "engine", &md_out, &list);

    let json_text = String::from_utf8(output.stdout).unwrap();
    let md_text = fs::read_to_string(&md_out).unwrap();
    let stderr_text = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{stderr_text}");

    for secret in SENTINELS {
        let s = secret.to_lowercase();
        assert!(
            !json_text.to_lowercase().contains(&s),
            "JSON 报告泄漏 {secret}：{json_text}"
        );
        assert!(
            !md_text.to_lowercase().contains(&s),
            "Markdown 报告泄漏 {secret}"
        );
        assert!(
            !stderr_text.to_lowercase().contains(&s),
            "stderr 泄漏 {secret}：{stderr_text}"
        );
    }

    let report: serde_json::Value = serde_json::from_str(&json_text).unwrap();
    assert_eq!(report["sampled"], 10);
    assert_eq!(report["reference_unavailable"], 1);
    assert_eq!(report["judged"], 9);
    // 通过：MODE_PASS 与 GBK 条目（非 UTF-8 不再让整次运行退出 2）。
    assert_eq!(report["passed"], 2);
    assert_eq!(report["failed"], 7);
    assert_eq!(report["variant"], "w360-h640-dpr2-f16-lhnormal");
    let by_kind = &report["mismatches_by_kind"];
    for k in ["tag", "cluster_rect", "clusters", "extra_child", "meta"] {
        assert_eq!(by_kind[k], 1, "{k}: {by_kind}");
    }
    let kinds: Vec<&str> = report["failures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.iter().filter(|k| **k == "engine_failed").count(), 1);
    assert_eq!(kinds.iter().filter(|k| **k == "undecodable").count(), 1);
    for f in report["failures"].as_array().unwrap() {
        assert!(f.get("html_bytes").is_none(), "不应输出精确字节数");
        assert!(f["size_bucket"].is_string());
    }
    assert!(md_text.contains("Sample Private Dict"));
    assert!(md_text.contains("2/9"));

    // 抽中了哪些条目只在本机清单里（供本机复现）。
    let manifest = fs::read_to_string(&list).unwrap();
    assert!(manifest.contains("SECRET_HEADWORD_MODE_TAG.html"));
    assert!(manifest.contains("entry-0001"));
    // 中间转储已清理。
    assert!(!fs::read_dir(&fx.tmp)
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e
            .file_name()
            .to_string_lossy()
            .starts_with("fl-local-dict-")));

    let _ = fs::remove_dir_all(&fx.tmp);
}

#[test]
fn local_dict_tool_error_aborts_without_leaking_paths() {
    let fx = fixture("crash");
    let md_out = fx.tmp.join("report.md");
    let list = fx.tmp.join("sample.local.json");
    let output = run_cli(&fx, "crash", &md_out, &list);
    assert_eq!(output.status.code(), Some(2));
    let stderr_text = String::from_utf8(output.stderr).unwrap().to_lowercase();
    for secret in SENTINELS {
        assert!(
            !stderr_text.contains(&secret.to_lowercase()),
            "stderr 泄漏 {secret}：{stderr_text}"
        );
    }
    assert!(output.stdout.is_empty());
    assert!(!md_out.exists());
    let _ = fs::remove_dir_all(&fx.tmp);
}

#[test]
fn local_dict_refuses_entries_inside_corpus() {
    let tmp = std::env::temp_dir().join(format!("fl-ld-corpus-{}", std::process::id()));
    let dir = tmp.join("conformance/corpus/dict/private");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a.html"), "<p>x</p>").unwrap();
    let bin = env!("CARGO_BIN_EXE_fl-conformance");
    let out = Command::new(bin)
        .args([
            "local-dict",
            dir.to_str().unwrap(),
            "--name",
            "n",
            "--format",
            "mdx",
            "--engine-cmd",
            "x",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("conformance/corpus"));
    let _ = fs::remove_dir_all(&tmp);
}
