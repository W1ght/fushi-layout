use std::{fs, process::Command};

#[test]
fn diagnostic_does_not_change_layout_or_export_values() {
    let dir = std::env::temp_dir().join(format!("fl-css-diag-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let html = dir.join("sample.html");
    let report = dir.join("sub/report.json");
    let out = dir.join("tree.json");
    fs::write(&html,r#"<!doctype html><style>@unknown-rule {} @another-test; p { unknown-prop: secret; color: bad-value; width:20px; font-size:16px; direction:ltr; writing-mode:horizontal-tb; --private: secret; }</style><p>private body</p><p>private body</p>"#).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fl-engine"));
    cmd.arg(&html).arg("--out").arg(&out);
    assert!(cmd.status().unwrap().success());
    let before = fs::read(&out).unwrap();
    assert!(cmd
        .arg("--unsupported-out")
        .arg(&report)
        .status()
        .unwrap()
        .success());
    assert_eq!(before, fs::read(out).unwrap());
    let data = fs::read_to_string(&report).unwrap();
    assert!(!data.contains("secret") && !data.contains("private") && !data.contains("bad-value"));
    let counts: serde_json::Value = serde_json::from_str(&data).unwrap();
    assert_eq!(counts["unknown_properties"]["unknown-prop"], 1);
    assert_eq!(counts["unsupported_values"]["color"], 1);
    assert_eq!(counts["unknown_at_rules"]["unknown-rule"], 1);
    assert_eq!(counts["unknown_at_rules"]["another-test"], 1);
    assert!(counts["unknown_properties"].get("width").is_none());
    assert_eq!(counts["unknown_properties"].as_object().unwrap().len(), 1);
    assert_eq!(counts["unsupported_values"].as_object().unwrap().len(), 1);
    assert!(counts["dom_calls"].is_null());
    fs::remove_dir_all(dir).unwrap();
}
