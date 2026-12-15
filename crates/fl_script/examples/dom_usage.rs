//! 逐份读取本机 HTML，仅输出固定字段。脚本仅在 --runtime 下以独立的默认受限会话执行。
use fl_script::{
    dom::{DomLimits, ScriptDom},
    ScriptConfig, ScriptSession,
};
use serde_json::json;
use std::{
    collections::BTreeSet,
    io::{self, Read},
};

const MAX: u64 = 4 * 1024 * 1024;

fn signals(text: &str, out: &mut BTreeSet<&'static str>) {
    let lower = text.to_ascii_lowercase();
    for (key, tokens) in [
        ("MathJax", &["mathjax", "math/tex"][..]),
        (
            "canvas",
            &["getcontext", "offscreencanvas", "'canvas'", "\"canvas\""],
        ),
        ("localStorage", &["localstorage"]),
        ("audio", &["new audio(", "'audio'", "\"audio\"", "sound://"]),
        ("pycmd", &["pycmd"]),
        ("selection", &["getselection", "createrange"]),
    ] {
        if tokens.iter().any(|t| lower.contains(t)) {
            out.insert(key);
        }
    }
}

fn scan(html: &str, run: bool, repo: bool) -> Option<serde_json::Value> {
    let config = ScriptConfig {
        media_requests: true,
        script_sources: Some(Default::default()),
        ..ScriptConfig::default()
    };
    let limits = DomLimits {
        max_nodes: config.max_dom_nodes,
        max_depth: config.max_dom_depth,
        max_string_bytes: config.max_dom_string_bytes,
        max_attributes: config.max_dom_attributes,
    };
    let dom = ScriptDom::parse_document_limited(html, &limits).ok()?;
    let mut features = BTreeSet::new();
    let mut external = false;
    let mut has_script = false;
    dom.walk_descendant_elements(dom.document, false, &mut |id| {
        match dom.tag_name(id) {
            Some("script") => {
                has_script = true;
                signals(&dom.text_content(id), &mut features);
                if let Some(src) = dom.attr(id, "src") {
                    signals(src, &mut features);
                    external |= !repo || src != "vendor/jquery-3.7.1.min.js";
                }
                if let Some(t) = dom.attr(id, "type") {
                    signals(t, &mut features);
                }
            }
            Some("audio") => {
                features.insert("audio");
            }
            Some("canvas") => {
                features.insert("canvas");
            }
            _ => (),
        }
        for (name, value) in dom.attrs_pairs(id) {
            if name.starts_with("on") {
                signals(&value, &mut features);
            } else if name == "href" && value.to_ascii_lowercase().starts_with("sound://") {
                features.insert("audio");
            }
        }
    });
    drop(dom);
    let runtime = (run && !repo).then(|| {
        let Ok(mut session) = ScriptSession::new(html, config) else {
            return json!({"failure":"init"});
        };
        let report = match session.run_document_scripts() {
            Ok(report) => report,
            Err(err) => {
                let reason = if err.contains("墙钟上限") {
                    "timeout"
                } else if err.contains("指令预算") {
                    "budget"
                } else {
                    "execution"
                };
                return json!({"failure":reason});
            }
        };
        json!({"calls":report.dom_gaps,"errors":report.errors.len(),"mediaDenied":report.media_denied})
    });
    Some(json!({"features":features,"scripts":has_script,"external":external,"runtime":runtime}))
}

fn main() {
    let mut html = String::new();
    let args: Vec<_> = std::env::args().skip(1).collect();
    let run = args.iter().any(|v| v == "--runtime");
    let repo = args.iter().any(|v| v == "--repo");
    if io::stdin().take(MAX + 1).read_to_string(&mut html).is_err() || html.len() as u64 > MAX {
        std::process::exit(2);
    }
    match scan(&html, run, repo) {
        Some(summary) => println!("{summary}"),
        None => std::process::exit(2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_autoplay_stays_visible_in_measurements() {
        let report = scan(
            "<script>new Audio('sound://private').play().catch(()=>{})</script>",
            true,
            false,
        )
        .unwrap();
        assert_eq!(report["runtime"]["mediaDenied"], 1);
        assert_eq!(report["runtime"]["errors"], 0);
        assert!(!report.to_string().contains("private"));
    }

    #[test]
    fn text_and_errors_are_not_exported() {
        let html="<p>private MathJax localStorage</p><audio></audio><script>document.createElement('canvas').getContext('secret')</script><script src='private.js'></script>";
        let offline = scan(html, false, false).unwrap();
        assert!(offline["runtime"].is_null());
        assert_eq!(offline["features"], json!(["audio", "canvas"]));
        let live = scan(html, true, false).unwrap();
        assert_eq!(live["runtime"]["calls"]["getContext"], 1);
        assert_eq!(live["runtime"]["errors"], 2);
        assert_eq!(live["external"], true);
        let report = live.to_string();
        assert!(!report.contains("secret") && !report.contains("private"));
    }
}
