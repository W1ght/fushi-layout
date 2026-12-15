//! Windows 字形测量与栅格化共用相同的可变字体实例。
use skia_safe::{
    font_arguments::{variation_position::Coordinate, VariationPosition},
    FontArguments, FourByteTag, Typeface,
};

pub(super) fn weighted(face: &Typeface, index: u32, weight: u16) -> Result<Typeface, String> {
    let wght = FourByteTag::from_chars('w', 'g', 'h', 't');
    let Some(axis) = face
        .variation_design_parameters()
        .unwrap_or_default()
        .into_iter()
        .find(|a| a.tag == wght)
    else {
        return Ok(face.clone());
    };
    let value = f32::from(weight).clamp(axis.min, axis.max);
    if value == axis.def {
        return Ok(face.clone());
    }
    let coordinates = [Coordinate { axis: wght, value }];
    let mut args = FontArguments::new();
    args.set_collection_index(index as usize);
    let args = args.set_variation_design_position(VariationPosition {
        coordinates: &coordinates,
    });
    face.clone_with_arguments(&args)
        .ok_or_else(|| format!("Skia 无法实例化字重 {weight}"))
}

/// 字体匹配实例：按 (轴标签, 设计坐标) 构建 Skia 字体（Blink `GetFontPlatformData` 的
/// `makeClone`）。轴外的值由 Skia 钳到轴范围，字体没有的轴被忽略。
/// 帧协议 fl-display/2 的 `fonts[].variations` 与注册表里的实例都走这里。
pub(super) fn instanced(
    face: &Typeface,
    index: u32,
    variations: &[([u8; 4], f32)],
) -> Result<Typeface, String> {
    if variations.is_empty() {
        return Ok(face.clone());
    }
    let coordinates: Vec<Coordinate> = variations
        .iter()
        .map(|&([a, b, c, d], value)| Coordinate {
            axis: FourByteTag::from_chars(
                char::from(a),
                char::from(b),
                char::from(c),
                char::from(d),
            ),
            value,
        })
        .collect();
    let mut args = FontArguments::new();
    args.set_collection_index(index as usize);
    let args = args.set_variation_design_position(VariationPosition {
        coordinates: &coordinates,
    });
    face.clone_with_arguments(&args)
        .ok_or_else(|| "Skia 无法实例化可变字体坐标".to_owned())
}
