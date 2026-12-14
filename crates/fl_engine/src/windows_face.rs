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
