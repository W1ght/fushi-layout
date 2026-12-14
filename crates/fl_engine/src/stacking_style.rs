//! 建立层叠上下文的非继承属性（CSS 2.2 附录 E、CSS Compositing 1、CSS Masking 1、
//! CSS Will Change 1、CSS Containment 2、CSS Transforms 2、CSS View Transitions 1）。
//!
//! 这里只记录「是否会建立层叠上下文」这一事实，不改变各属性自身的渲染。
//! 对照 Blink `ComputedStyle::IsStackingContextWithoutContainment()` 与
//! `ComputedStyle::HasWillChangeStackingContextHint()`：这些属性取非初始值时，
//! 元素在 PaintLayer 树中成为层叠上下文，后代定位盒不再参与外层排序。
//!
//! 已有解析器的属性（`filter`、`transform`、`clip-path`、独立变换属性、`perspective`、
//! `transform-style`）只做旁路观察（返回 `false`），原有解析器照常处理取值。
use super::ComputedStyle;

/// 各触发条件按是否适用于非原子行内盒分组。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Triggers {
    /// `isolation: isolate`。
    isolate: bool,
    /// `mix-blend-mode` 非 `normal`。
    blend: bool,
    /// `filter` 非 `none`（含暂未绘制的函数，例如 `blur()`、`drop-shadow()`）。
    filter: bool,
    /// `backdrop-filter` 非 `none`。
    backdrop: bool,
    /// `clip-path` 非 `none`。
    clip_path: bool,
    /// `mask` / `mask-image` / `mask-border` 及 `-webkit-` 前缀形式非 `none`。
    mask: bool,
    /// `-webkit-box-reflect` 非 `none`。
    reflect: bool,
    /// `view-transition-name` 非 `none`。
    view_transition: bool,
    /// `transform` 声明非 `none`。函数是否被引擎支持不影响层叠上下文的建立。
    transform: bool,
    /// 独立变换属性 `translate` / `rotate` / `scale` 各自非 `none`。
    individual_transform: [bool; 3],
    /// `perspective` 非 `none`。
    perspective: bool,
    /// `transform-style: preserve-3d`。
    preserve_3d: bool,
    /// `offset-path` 非 `none`。
    offset_path: bool,
    /// `contain` 含 `layout` 或 `paint`（`strict`、`content` 都隐含两者）。
    contain_layout_paint: bool,
    /// `content-visibility: auto | hidden` 隐含绘制包含。
    content_visibility: bool,
    /// `will-change` 列出的某个属性取非初始值即会建立层叠上下文。
    will_change: bool,
    /// `will-change: z-index`。只有 z-index 能生效（定位盒或弹性、网格项目）时才建立。
    will_change_z_index: bool,
}

impl Triggers {
    /// 对非原子行内盒也生效的触发条件（合成、裁剪、遮罩类属性）。
    pub(crate) fn any_inline(self) -> bool {
        self.isolate
            || self.blend
            || self.filter
            || self.backdrop
            || self.clip_path
            || self.mask
            || self.reflect
            || self.view_transition
            || self.will_change
    }

    /// 仅对可变换盒与可包含盒生效的触发条件。CSS Transforms 1 §2：非原子行内盒不可变换；
    /// CSS Containment 2 §3.2/§3.3：布局与绘制包含对非原子行内盒无效。
    pub(crate) fn any_box(self) -> bool {
        self.transform
            || self.individual_transform.contains(&true)
            || self.perspective
            || self.preserve_3d
            || self.offset_path
            || self.contain_layout_paint
            || self.content_visibility
    }

    pub(crate) fn will_change_z_index(self) -> bool {
        self.will_change_z_index
    }
}

/// 值为 `none` 或 CSS 全局初始关键字时属性取初始值。
fn is_initial(val: &str, initial: &str) -> bool {
    let lower = val.trim().to_ascii_lowercase();
    lower.is_empty() || lower == initial || lower == "initial" || lower == "unset"
}

/// 解析 `contain` 是否隐含布局或绘制包含。
fn contains_layout_or_paint(val: &str) -> bool {
    val.split_ascii_whitespace().any(|word| {
        matches!(
            word.to_ascii_lowercase().as_str(),
            "layout" | "paint" | "strict" | "content"
        )
    })
}

/// 解析 `will-change` 的逗号分隔列表，返回（无条件建立, 依 z-index 建立）。
fn will_change_hints(val: &str) -> (bool, bool) {
    let mut always = false;
    let mut z_index = false;
    for item in val.split(',') {
        match item.trim().to_ascii_lowercase().as_str() {
            "opacity"
            | "transform"
            | "translate"
            | "rotate"
            | "scale"
            | "perspective"
            | "transform-style"
            | "filter"
            | "backdrop-filter"
            | "clip-path"
            | "mask"
            | "mask-image"
            | "mask-border"
            | "-webkit-mask"
            | "-webkit-mask-image"
            | "-webkit-mask-box-image"
            | "-webkit-box-reflect"
            | "isolation"
            | "mix-blend-mode"
            | "contain"
            | "offset-path"
            | "view-transition-name" => always = true,
            "z-index" => z_index = true,
            _ => {}
        }
    }
    (always, z_index)
}

/// 由其他样式模块解析取值的属性：本模块只记录是否建立层叠上下文，不消费声明。
/// `filter` / `backdrop-filter` / `mix-blend-mode` / `isolation` 由 fx_style 绘制，
/// SVG 的 `mask` 由 svg_style 记录。
const OBSERVED: &[&str] = &[
    "filter",
    "backdrop-filter",
    "-webkit-backdrop-filter",
    "mix-blend-mode",
    "isolation",
    "mask",
    "transform",
    "clip-path",
    "translate",
    "rotate",
    "scale",
    "perspective",
    "transform-style",
];

/// 返回 `key` 是否已被本模块消费。[`OBSERVED`] 里的属性只旁路观察，交还原解析器。
pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
) -> bool {
    let inherit = val.trim().eq_ignore_ascii_case("inherit");
    let t = &mut style.stacking;
    let p = parent.stacking;
    match key {
        "filter" => {
            t.filter = if inherit {
                p.filter
            } else {
                !is_initial(val, "none")
            };
            return false;
        }
        "transform" => {
            t.transform = if inherit {
                p.transform
            } else {
                !is_initial(val, "none")
            };
            return false;
        }
        "isolation" => {
            t.isolate = if inherit {
                p.isolate
            } else {
                val.trim().eq_ignore_ascii_case("isolate")
            }
        }
        "mix-blend-mode" => {
            t.blend = if inherit {
                p.blend
            } else {
                !is_initial(val, "normal")
            }
        }
        "backdrop-filter" | "-webkit-backdrop-filter" => {
            t.backdrop = if inherit {
                p.backdrop
            } else {
                !is_initial(val, "none")
            }
        }
        "clip-path" => {
            t.clip_path = if inherit {
                p.clip_path
            } else {
                !is_initial(val, "none")
            }
        }
        "mask"
        | "mask-image"
        | "mask-border"
        | "mask-border-source"
        | "-webkit-mask"
        | "-webkit-mask-image"
        | "-webkit-mask-box-image" => {
            t.mask = if inherit {
                p.mask
            } else {
                !is_initial(val, "none")
            }
        }
        "-webkit-box-reflect" => {
            t.reflect = if inherit {
                p.reflect
            } else {
                !is_initial(val, "none")
            }
        }
        "view-transition-name" => {
            t.view_transition = if inherit {
                p.view_transition
            } else {
                !is_initial(val, "none")
            }
        }
        "translate" | "rotate" | "scale" => {
            // 三个属性分别记录，后一条声明为 none 时只清除自身。
            let i = match key {
                "translate" => 0,
                "rotate" => 1,
                _ => 2,
            };
            t.individual_transform[i] = if inherit {
                p.individual_transform[i]
            } else {
                !is_initial(val, "none")
            };
        }
        "perspective" => {
            t.perspective = if inherit {
                p.perspective
            } else {
                !is_initial(val, "none")
            }
        }
        "transform-style" => {
            t.preserve_3d = if inherit {
                p.preserve_3d
            } else {
                val.trim().eq_ignore_ascii_case("preserve-3d")
            }
        }
        "offset-path" => {
            t.offset_path = if inherit {
                p.offset_path
            } else {
                !is_initial(val, "none")
            }
        }
        "contain" => {
            t.contain_layout_paint = if inherit {
                p.contain_layout_paint
            } else {
                contains_layout_or_paint(val)
            }
        }
        "content-visibility" => {
            t.content_visibility = if inherit {
                p.content_visibility
            } else {
                matches!(val.trim().to_ascii_lowercase().as_str(), "auto" | "hidden")
            }
        }
        "will-change" => {
            if inherit {
                t.will_change = p.will_change;
                t.will_change_z_index = p.will_change_z_index;
            } else {
                (t.will_change, t.will_change_z_index) = will_change_hints(val);
            }
        }
        _ => return false,
    }
    !OBSERVED.contains(&key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn will_change_lists_only_stacking_properties() {
        assert_eq!(
            will_change_hints("scroll-position, contents"),
            (false, false)
        );
        assert_eq!(will_change_hints("left, opacity"), (true, false));
        assert_eq!(will_change_hints("Z-Index"), (false, true));
        assert_eq!(will_change_hints("auto"), (false, false));
    }

    #[test]
    fn contain_keywords_imply_layout_or_paint() {
        assert!(contains_layout_or_paint("strict"));
        assert!(contains_layout_or_paint("content"));
        assert!(contains_layout_or_paint("size paint"));
        assert!(!contains_layout_or_paint("size style"));
        assert!(!contains_layout_or_paint("inline-size"));
        assert!(!contains_layout_or_paint("none"));
    }

    #[test]
    fn initial_values_do_not_trigger() {
        assert!(is_initial(" none ", "none"));
        assert!(is_initial("unset", "normal"));
        assert!(!is_initial("multiply", "normal"));
    }
}
