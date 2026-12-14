//! CSS Filter Effects 1 的逐通道颜色函数。按 sRGB 非预乘通道计算，
//! 每步单独保留，以便在两个矩阵之间钳制越界值。
use super::ComputedStyle;
use crate::frame::{Command, Scene};

pub(crate) type Matrix = [f32; 20];
const IDENTITY: Matrix = [
    1., 0., 0., 0., 0., 0., 1., 0., 0., 0., 0., 0., 1., 0., 0., 0., 0., 0., 1., 0.,
];

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    value: &str,
) -> bool {
    if key != "filter" {
        return false;
    }
    if value.eq_ignore_ascii_case("inherit") {
        style.color_filters.clone_from(&parent.color_filters);
    } else if let Some(filters) = parse(value) {
        style.color_filters = filters;
    }
    true
}

fn parse(raw: &str) -> Option<Vec<Matrix>> {
    let lower = raw.trim().to_ascii_lowercase();
    let mut s = lower.as_str();
    if matches!(s, "none" | "initial" | "unset") {
        return Some(Vec::new());
    }
    let mut filters = Vec::new();
    while !s.is_empty() {
        if filters.len() >= 32 {
            return None;
        }
        let (name, rest) = s.split_once('(')?;
        let (args, remaining) = rest.split_once(')')?;
        filters.push(matrix(name, args.trim())?);
        s = remaining.trim_start();
    }
    (!filters.is_empty()).then_some(filters)
}

fn matrix(name: &str, arg: &str) -> Option<Matrix> {
    let mut m = IDENTITY;
    if name == "hue-rotate" {
        let angle = if arg.is_empty() {
            0.
        } else {
            crate::rotated_surface::angle(arg)?
        };
        let (s, c) = libm::sincos(angle);
        let (s, c) = (s as f32, c as f32);
        m[..15].copy_from_slice(&[
            0.213 + c * 0.787 - s * 0.213,
            0.715 - c * 0.715 - s * 0.715,
            0.072 - c * 0.072 + s * 0.928,
            0.,
            0.,
            0.213 - c * 0.213 + s * 0.143,
            0.715 + c * 0.285 + s * 0.140,
            0.072 - c * 0.072 - s * 0.283,
            0.,
            0.,
            0.213 - c * 0.213 - s * 0.787,
            0.715 - c * 0.715 + s * 0.715,
            0.072 + c * 0.928 + s * 0.072,
            0.,
            0.,
        ]);
        return Some(m);
    }
    let v = if arg.is_empty() {
        1.
    } else if let Some(n) = arg.strip_suffix('%') {
        n.parse::<f32>().ok()? / 100.
    } else {
        arg.parse::<f32>().ok()?
    };
    if !v.is_finite() || v < 0. {
        return None;
    }
    let t = v.min(1.);
    match name {
        "brightness" | "contrast" | "invert" => {
            let (scale, bias) = match name {
                "contrast" => (v, (1. - v) * 0.5),
                "invert" => (1. - 2. * t, t),
                _ => (v, 0.),
            };
            for i in 0..3 {
                m[i * 6] = scale;
                m[i * 5 + 4] = bias;
            }
        }
        "opacity" => m[18] = t,
        "grayscale" | "sepia" | "saturate" => {
            let (amount, coefficients) = match name {
                "grayscale" => (t, [[0.2126, 0.7152, 0.0722]; 3]),
                "saturate" => (1. - v, [[0.213, 0.715, 0.072]; 3]),
                _ => (
                    t,
                    [
                        [0.393, 0.769, 0.189],
                        [0.349, 0.686, 0.168],
                        [0.272, 0.534, 0.131],
                    ],
                ),
            };
            for (i, row) in coefficients.iter().enumerate() {
                for (j, &value) in row.iter().enumerate() {
                    let idx = i * 5 + j;
                    m[idx] = IDENTITY[idx] + amount * (value - IDENTITY[idx]);
                }
            }
        }
        _ => return None,
    }
    Some(m)
}

/// 只在图层的全部可见内容来自同一 SVG 时将滤镜封装进那份图像。
/// 多图层不能逐项预着色，否则半透明叠合会使用错误的输入颜色。
pub(crate) fn finish(scene: &mut Scene, start: usize, filters: &[Matrix]) {
    if filters.is_empty() {
        return;
    }
    let mut image = None;
    for (i, command) in scene.commands[start..].iter().enumerate() {
        match command {
            Command::Image { resource, .. } if image.is_none() => {
                image = Some((start + i, *resource))
            }
            Command::Push { .. } | Command::PushTransform { .. } | Command::Pop => {}
            Command::Box { color, .. } | Command::GlyphRun { color, .. } if color[3] == 0 => {}
            _ => return,
        }
    }
    let Some((i, index)) = image else {
        return;
    };
    let Some(source) = scene.images.get(index) else {
        return;
    };
    let Some(svg) = crate::images::colored_svg(source, filters) else {
        return;
    };
    let slot = scene
        .images
        .iter()
        .position(|v| *v == svg)
        .unwrap_or_else(|| {
            scene.images.push(svg);
            scene.images.len() - 1
        });
    if let Command::Image { resource, .. } = &mut scene.commands[i] {
        *resource = slot;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fragments::Rect, images::Image};
    use base64::{engine::general_purpose::STANDARD, Engine};

    fn pixel(filters: &[Matrix], mut pixel: [f32; 4]) -> [f32; 4] {
        for matrix in filters {
            let input = pixel;
            for (out, row) in pixel.iter_mut().zip(matrix.chunks_exact(5)) {
                *out =
                    (row[4] + input.iter().zip(row).map(|(v, c)| v * c).sum::<f32>()).clamp(0., 1.);
            }
        }
        pixel
    }

    #[test]
    fn preserves_order_opacity_and_clamps_each_stage() {
        let p = [0.75, 0.25, 0., 0.8];
        let a = parse("brightness(200%) invert(1) opacity(.5)").unwrap();
        let b = parse("invert() brightness(2) opacity(50%)").unwrap();
        assert_eq!(pixel(&a, p), [0., 0.5, 1., 0.4]);
        assert_eq!(pixel(&b, p), [0.5, 1., 1., 0.4]);
        assert_eq!(parse("grayscale(300%)"), parse("grayscale()"));
        assert_eq!(parse("hue-rotate(.25turn)"), parse("hue-rotate(90deg)"));
        assert_eq!(parse("sepia(0)"), Some(vec![IDENTITY]));
    }

    #[test]
    fn rejects_unknown_or_invalid_functions_as_a_unit() {
        for css in [
            "invert(-1)",
            "contrast(NaN)",
            "saturate(inf)",
            "hue-rotate(90)",
            "invert(.5) url(#unresolved)",
            "opacity(50% 10%)",
            "invert(1) junk",
            "url(data:text/plain,x)",
        ] {
            assert!(parse(css).is_none(), "{css}");
        }
        assert!(parse(&"invert(1) ".repeat(33)).is_none());
        assert!(parse("none").unwrap().is_empty());
    }

    #[test]
    fn svg_is_filtered_without_mutating_shared_resource_or_alpha_coverage() {
        let xml = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect id="__fl_color" width="5" height="10"/></svg>"#;
        let src = format!("data:image/svg+xml;base64,{}", STANDARD.encode(xml));
        let mut scene = Scene::new(1., crate::frame::RasterMode::Portable);
        let rect = Rect {
            x: 0.,
            y: 0.,
            width: 10.,
            height: 10.,
        };
        scene.image(&src, rect);
        scene.image(&src, rect);
        let fx = parse("invert(100%)").unwrap();
        finish(&mut scene, 1, &fx);
        let sample = |n: usize| {
            let Command::Image { resource, .. } = scene.commands[n] else {
                panic!()
            };
            Image::from_data_url(&scene.images[resource])
                .unwrap()
                .rasterize(10, 10)
                .unwrap()
        };
        assert_eq!(sample(0).pixel(2, 2).unwrap().red(), 0);
        assert_eq!(sample(1).pixel(2, 2).unwrap().red(), 255);
        assert_eq!(sample(1).pixel(8, 2).unwrap().alpha(), 0);
        let original = scene.commands.clone();
        finish(&mut scene, 0, &fx);
        assert_eq!(scene.commands, original);
    }
}
