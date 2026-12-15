//! 外部样式表的图片相对声明处解析。规则只存短索引，级联和分辨率选择后才读取字节。
use super::{
    extract_top_level_func_arg, gradient::layers::LayerImage, image_style::ImageValue, is_data_url,
    split_top_level, unquote, ComputedStyle, Declaration, StyleEngine,
};
use crate::dom::NodeId;
use std::{collections::BTreeMap, path::Path};

impl StyleEngine {
    pub(super) fn record_image_urls(&mut self, declarations: &mut [Declaration], dir: &Path) {
        for decl in declarations {
            if !matches!(
                decl.key.as_str(),
                "background" | "background-image" | "border-image" | "border-image-source"
            ) {
                continue;
            }
            let mut changes = Vec::new();
            for layer in split_top_level(&decl.value, b',') {
                let candidates = extract_top_level_func_arg(layer, b"image-set(")
                    .or_else(|| extract_top_level_func_arg(layer, b"-webkit-image-set("));
                for option in split_top_level(candidates.unwrap_or(layer), b',') {
                    let raw = extract_top_level_func_arg(option, b"url(").or_else(|| {
                        let first = *super::split_top_level_ws(option).first()?;
                        (candidates.is_some()
                            && first.starts_with(['"', '\''])
                            && first.ends_with(first.chars().next()?))
                        .then_some(first)
                    });
                    let Some(raw) = raw else { continue };
                    let href = unquote(raw);
                    if href.is_empty()
                        || is_data_url(href)
                        || href.starts_with('#')
                        || super::is_remote_or_unsupported_scheme(href)
                    {
                        continue;
                    }
                    // raw 总是当前值的子切片。按位置替换，避免改动别的字符串或同名颜色。
                    let start = raw.as_ptr() as usize - decl.value.as_ptr() as usize;
                    changes.push((
                        start..start + raw.len(),
                        format!("\"fl-image:{}\"", self.image_urls.len()),
                    ));
                    self.image_urls.push((dir.to_owned(), href.to_owned()));
                }
            }
            for (range, value) in changes.into_iter().rev() {
                decl.value.replace_range(range, &value);
            }
        }
    }

    pub(crate) fn resolve_host_images(
        &self,
        styles: &mut BTreeMap<NodeId, ComputedStyle>,
        base: &Path,
    ) {
        if !self.resource_root.host_images() {
            return;
        }
        let mut remaining = 32 * 1024 * 1024;
        let mut resolve = |value: &mut ImageValue| {
            let Some((url, density)) = value.pick(self.device_pixel_ratio) else {
                return;
            };
            if is_data_url(url) {
                if !self.resource_root.valid_image(url) {
                    value.options.clear();
                }
                return;
            }
            if url.starts_with('#') || url.is_empty() {
                return;
            }
            let (dir, href) = match url
                .strip_prefix("fl-image:")
                .and_then(|i| i.parse::<usize>().ok())
                .and_then(|i| self.image_urls.get(i))
            {
                Some((dir, href)) => (dir.as_path(), href.as_str()),
                None => (base, url),
            };
            if let Some(data) = self.resource_root.image(dir, href, &mut remaining) {
                if self.resource_root.valid_image(&data) {
                    value.options = vec![(data, density)];
                } else {
                    value.options.clear();
                }
            }
        };
        for style in styles.values_mut() {
            if let Some(bg) = style.backgrounds.as_mut() {
                for layer in bg.images.iter_mut().flatten() {
                    if let LayerImage::Url(image) = layer {
                        resolve(image)
                    }
                }
            }
            if let Some(border) = &mut style.image.border_image.source {
                resolve(border)
            }
        }
    }
}
