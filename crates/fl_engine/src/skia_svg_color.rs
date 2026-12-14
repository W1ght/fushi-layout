//! 只接管 sRGB 的连续颜色矩阵，各级使用非预乘颜色并独立钳制。
//! 需要裁剪滤镜范围、读取其它输入或修改透明背景的情形交给完整 SVG 路径。
use resvg::usvg::{
    self,
    filter::{ColorInterpolation, ColorMatrixKind, Input, Kind},
};
use skia_safe::{color_filters, Paint};

pub(super) fn paint(group: &usvg::Group) -> Option<Paint> {
    let [filter] = group.filters() else {
        return None;
    };
    if group.opacity() != usvg::Opacity::ONE
        || group.isolate()
        || group.clip_path().is_some()
        || group.mask().is_some()
        || group.blend_mode() != usvg::BlendMode::Normal
        || filter.primitives().len() > 32
    {
        return None;
    }
    let ink = group.stroke_bounding_box();
    let region = filter.rect();
    if region.left() > ink.left()
        || region.top() > ink.top()
        || region.right() < ink.right()
        || region.bottom() < ink.bottom()
    {
        return None;
    }
    let mut chain = None;
    let mut previous = None;
    for primitive in filter.primitives() {
        if primitive.color_interpolation() != ColorInterpolation::SRGB || primitive.rect() != region
        {
            return None;
        }
        let Kind::ColorMatrix(matrix) = primitive.kind() else {
            return None;
        };
        match (matrix.input(), previous) {
            (Input::SourceGraphic, None) => {}
            (Input::Reference(name), Some(last)) if name.as_str() == last => {}
            _ => return None,
        }
        let ColorMatrixKind::Matrix(values) = matrix.kind() else {
            return None;
        };
        let values: &[f32; 20] = values.as_slice().try_into().ok()?;
        if values[15..18] != [0.; 3]
            || values[19] != 0.
            || !(0. ..=1.).contains(&values[18])
            || values.iter().any(|value| !value.is_finite())
        {
            return None;
        }
        let next = color_filters::matrix_row_major(values, None);
        chain = Some(match chain {
            None => next,
            Some(inner) => color_filters::compose(next, inner)?,
        });
        previous = Some(primitive.result());
    }
    let mut paint = Paint::default();
    paint.set_color_filter(chain?);
    Some(paint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine};
    use fl_engine::images::Image;

    fn accepts(color_space: &str, alpha: &str) -> bool {
        let text = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
          <defs><filter id="fx" color-interpolation-filters="{color_space}">
          <feColorMatrix values="1 0 0 0 0 0 1 0 0 0 0 0 1 0 0 0 0 0 1 {alpha}"/>
          </filter></defs><g filter="url(#fx)"><path d="M0 0H9V9Z"/></g></svg>"#
        );
        let src = format!("data:image/svg+xml;base64,{}", STANDARD.encode(text));
        let tree = Image::from_data_url(&src)
            .unwrap()
            .vector_tree([20, 20], [20., 20.])
            .unwrap()
            .unwrap();
        let [usvg::Node::Group(group)] = tree.tree.root().children() else {
            panic!()
        };
        paint(group).is_some()
    }

    #[test]
    fn refuses_linear_color_space_and_nontransparent_backdrop() {
        assert!(accepts("sRGB", "0"));
        assert!(!accepts("linearRGB", "0"));
        assert!(!accepts("sRGB", "0.4"));
    }
}
