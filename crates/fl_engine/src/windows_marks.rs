//! Windows 对照专用。着重号通过实际字形墨迹的中心对齐，不能用设计轮廓的整数包围盒代替。
use crate::windows_face;

use super::{Command, FontRegistry, Scene};
use skia_safe::{font::Edging, Data, Font, FontHinting, FontMgr, Rect};
use std::collections::{btree_map::Entry, BTreeMap};

pub(super) fn align(scene: &mut Scene, registry: &FontRegistry) -> Result<(), String> {
    let manager = FontMgr::new();
    let mut faces = BTreeMap::new();
    let mut centers = BTreeMap::new();
    for (index, estimated) in scene.vertical_marks.drain(..) {
        let Some(Command::GlyphRun {
            font,
            font_size,
            font_weight,
            linear,
            glyphs,
            ..
        }) = scene.commands.get_mut(index)
        else {
            return Err("竖排着重号命令已失效".into());
        };
        let [glyph] = glyphs.as_mut_slice() else {
            return Err("竖排着重号不是单字形".into());
        };
        let size = crate::fonts::cached_font_size(*font_size) as f32;
        let center = match centers.entry((*font, *font_weight, size.to_bits(), glyph.glyph_id)) {
            Entry::Occupied(e) => *e.get(),
            Entry::Vacant(slot) => {
                let face = match faces.entry((*font, *font_weight)) {
                    Entry::Occupied(e) => e.into_mut(),
                    Entry::Vacant(e) => {
                        let file = registry
                            .get(&scene.families[*font])
                            .ok_or("着重号字体缺失")?;
                        let base = manager
                            .new_from_data(Data::new_copy(file.data.as_slice()), file.face_index)
                            .ok_or("无法读取着重号字体")?;
                        e.insert(match &file.instance {
                            Some(instance) => windows_face::instanced(
                                &base,
                                file.face_index,
                                &instance.resolved_variations(),
                            )?,
                            None => windows_face::weighted(&base, file.face_index, *font_weight)?,
                        })
                    }
                };
                let mut measure = Font::new(face.clone(), size);
                measure
                    .set_subpixel(true)
                    .set_hinting(FontHinting::Normal)
                    .set_edging(Edging::SubpixelAntiAlias);
                let mut bounds = [Rect::default()];
                measure.get_bounds(&[glyph.glyph_id], &mut bounds, None);
                if bounds[0].is_empty() {
                    continue;
                }
                let b = bounds[0];
                *slot.insert([
                    f64::from(b.left + b.right) / 2.,
                    f64::from(b.top + b.bottom) / 2.,
                ])
            }
        };
        let dx = estimated[0] - center[0];
        let dy = estimated[1] - center[1];
        let [a, b, c, d] = *linear;
        glyph.x += a * dx + c * dy;
        glyph.y += b * dx + d * dy;
    }
    Ok(())
}
