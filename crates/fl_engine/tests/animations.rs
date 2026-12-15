//! CSS 动画 / Web Animations 在级联里的取样（与参考端 `script_clock.mjs` 的静止状态一致）：
//! 有限动画取 finish() 后的终态（含 fill-mode），无限动画取虚拟时钟结算结束那一刻，
//! 脚本侧状态经快照里的 `<meta name="fushi-layout-animations">` 标记带入。
use fl_engine::{
    dom::DomTree,
    fonts::FontRegistry,
    style::{load_document_styles, ComputedStyle, LengthOrAuto},
};
use std::path::Path;

fn styles_of(html: &str, tag: &str) -> Vec<ComputedStyle> {
    let dom = DomTree::parse(html);
    let mut fonts = FontRegistry::new();
    let engine = load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
    let all = engine.compute_tree_with_viewport(&dom, 360., 640.);
    all.into_iter()
        .filter(|(id, _)| dom.tag_name(*id) == Some(tag))
        .map(|(_, s)| s)
        .collect()
}

/// fl_script 写快照标记时用的实际 `name`（带进程级随机后缀）。
fn marker() -> &'static str {
    fl_script::reserved_name(fl_script::ANIMATION_MARKER_NAME)
}

fn div(css: &str) -> ComputedStyle {
    styles_of(
        &format!("<!doctype html><style>{css}</style><div></div>"),
        "div",
    )
    .remove(0)
}

#[test]
fn finished_animation_keeps_forwards_fill() {
    let kf = "@keyframes grow { from { width: 0; opacity: 0 } to { width: 200px; opacity: .5 } }";
    let s = div(&format!(
        "{kf} div {{ animation: grow 1s ease-in forwards }}"
    ));
    assert_eq!(s.width, LengthOrAuto::Px(200.));
    assert_eq!(s.opacity, 0.5);
    // 没有 fill：播完后不再起效。
    let s = div(&format!("{kf} div {{ width: 10px; animation: grow 1s }}"));
    assert_eq!(s.width, LengthOrAuto::Px(10.));
    assert_eq!(s.opacity, 1.);
}

#[test]
fn iteration_direction_and_fractional_counts() {
    let kf = "@keyframes w { from { width: 100px } to { width: 300px } }";
    // 偶数次 alternate 停在起点。
    assert_eq!(
        div(&format!(
            "{kf} div {{ animation: w 1s linear 2 alternate forwards }}"
        ))
        .width,
        LengthOrAuto::Px(100.)
    );
    // reverse 的终点是 from。
    assert_eq!(
        div(&format!(
            "{kf} div {{ animation: w 1s linear reverse both }}"
        ))
        .width,
        LengthOrAuto::Px(100.)
    );
    // 1.25 次：停在第二次迭代的 25%。
    assert_eq!(
        div(&format!(
            "{kf} div {{ animation: w 1s linear 1.25 forwards }}"
        ))
        .width,
        LengthOrAuto::Px(150.)
    );
    // steps(4, end) 在 1.5 次处取第 2 级。
    assert_eq!(
        div(&format!(
            "{kf} div {{ animation: w 1s steps(4) 1.5 forwards }}"
        ))
        .width,
        LengthOrAuto::Px(200.)
    );
}

#[test]
fn cascade_order_animation_between_normal_and_important() {
    let kf = "@keyframes o { to { opacity: .25 } }";
    let s = div(&format!(
        "{kf} div {{ opacity: .75; animation: o 1s forwards }}"
    ));
    assert_eq!(s.opacity, 0.25);
    let s = div(&format!(
        "{kf} div {{ opacity: .75 !important; animation: o 1s forwards }}"
    ));
    assert_eq!(s.opacity, 0.75);
}

#[test]
fn paused_and_delayed_animations_hold_start() {
    let kf = "@keyframes o { from { opacity: .2 } to { opacity: .8 } }";
    // 从一开始就暂停：停在本地时间 0；延迟期间只有 backwards 填充。
    assert_eq!(
        div(&format!(
            "{kf} div {{ animation: o 1s 500ms paused backwards }}"
        ))
        .opacity,
        0.2
    );
    assert_eq!(
        div(&format!("{kf} div {{ animation: o 1s 500ms paused }}")).opacity,
        1.
    );
    // 负延迟 + 暂停：从中途开始。
    assert_eq!(
        div(&format!(
            "{kf} div {{ animation: o 1s linear -500ms paused }}"
        ))
        .opacity,
        0.5
    );
}

#[test]
fn implicit_keyframes_and_media_conditions() {
    let s = div("@keyframes m { 50% { margin-left: 40px } } \
         @media (max-width: 100px) { @keyframes m { to { margin-left: 999px } } } \
         div { margin: 10px; animation: m 1s linear 1.5 forwards }");
    assert_eq!(s.margin[3], 40.);
    // 未知名字、名字为 none 的项不产生动画。
    let s = div("@keyframes a { to { opacity: 0 } } div { animation: none, b 1s forwards }");
    assert_eq!(s.opacity, 1.);
}

#[test]
fn infinite_animation_samples_virtual_now() {
    let kf = "@keyframes o { from { opacity: 0 } to { opacity: 1 } } div { animation: o 1s linear infinite }";
    // 无脚本：虚拟时间 0。
    assert_eq!(div(kf).opacity, 0.);
    // 脚本快照标记带来结算结束时刻 2250ms：第 3 次迭代的 25%。
    let html = format!(
        r#"<!doctype html><head><style>{kf}</style><meta name="{name}" content='{{"now":2250,"animations":[]}}'></head><div></div>"#,
        name = marker()
    );
    assert_eq!(styles_of(&html, "div").remove(0).opacity, 0.25);
    // 页面自写的基础名 `<meta>` 不是快照标记：静态页注入不了虚拟时间。
    let forged = html.replace(marker(), "fushi-layout-animations");
    assert_eq!(styles_of(&forged, "div").remove(0).opacity, 0.);
}

#[test]
fn script_animations_from_marker() {
    // 元素序号（文档先序，标记本身不计）：html=0、head=1、style=2、body=3、div=4。
    let marker = r#"{"now":100,"animations":[
      {"el":4,"kind":"web","time":1000,"rate":1,
       "timing":{"duration":1000,"fill":"forwards","iterations":1,"direction":"normal","easing":"linear","delay":0,"endDelay":0,"iterationStart":0},
       "keyframes":[{"offset":0,"easing":"linear","props":[["opacity","0"]]},{"offset":1,"easing":"linear","props":[["opacity","0.4"]]}]},
      {"el":4,"kind":"css","name":"o","index":0,"time":null}]}"#;
    let html = format!(
        "<!doctype html><head><style>@keyframes o {{ to {{ width: 50px }} }} div {{ animation: o 1s forwards }}</style>\
         <meta name=\"{}\" content='{}'></head><body><div></div>",
        self::marker(),
        marker.replace('\n', "")
    );
    let s = styles_of(&html, "div").remove(0);
    assert_eq!(s.opacity, 0.4);
    // 脚本取消了 CSS 动画（time 为 null）：不再起效。
    assert_eq!(s.width, LengthOrAuto::Auto);
    // 标记只是快照的传输载体：解析后摘下，`<head>` 里只剩 `<style>`（参考端的文档里没有它，
    // 留在树上会在 L1 转储里多出一个子元素）。
    let dom = DomTree::parse(&html);
    let head = dom
        .node(dom.document_element().unwrap())
        .children
        .iter()
        .copied()
        .find(|&id| dom.tag_name(id) == Some("head"))
        .unwrap();
    let head_tags: Vec<_> = dom
        .node(head)
        .children
        .iter()
        .filter_map(|&id| dom.tag_name(id))
        .collect();
    assert_eq!(head_tags, ["style"]);
}

#[test]
fn colors_and_transforms_interpolate() {
    let s = div(
        "@keyframes c { from { background-color: red } to { background-color: blue } } \
         div { animation: c 1s linear .5 forwards }",
    );
    assert_eq!(s.background_color, [128, 0, 128, 255]);
    let s = div(
        "@keyframes t { to { transform: translateX(100px) scale(3) } } \
         div { animation: t 1s linear .5 forwards }",
    );
    assert_eq!(s.transforms.len(), 2);
}
