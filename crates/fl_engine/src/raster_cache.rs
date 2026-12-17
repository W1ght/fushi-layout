//! 文档独占的 CPU 图片栅格缓存。只保留成功的、按整图绘制的资源。
//! 缓存键使用 URL 全文与物理尺寸，不能依赖帧内索引或仅用摘要判等。
use crate::{fonts::FontRegistry, frame::Frame, images::Image};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tiny_skia::Pixmap;

const MAX_ENTRIES: usize = 32;
const MAX_BYTES: usize = 16 * 1024 * 1024;

pub(crate) enum Bitmap {
    /// 原尺寸预乘位图保留整数混合路径。
    Native(Pixmap),
    /// SVG 或重新缩放的位图保留通用合成路径。
    Rendered(Pixmap),
}

impl Bitmap {
    fn pixels(&self) -> &Pixmap {
        match self {
            Self::Native(p) | Self::Rendered(p) => p,
        }
    }
}

struct Entry {
    source: Box<str>,
    bitmap: Arc<Bitmap>,
}
impl Entry {
    fn cost(&self) -> usize {
        self.source.len() + self.bitmap.pixels().data().len()
    }
}

#[derive(Default)]
struct Store {
    entries: VecDeque<Entry>,
    bytes: usize,
}

impl Store {
    fn find(&mut self, src: &str, width: u32, height: u32) -> Option<Arc<Bitmap>> {
        let i = self.entries.iter().position(|e| {
            let p = e.bitmap.pixels();
            p.width() == width && p.height() == height && e.source.as_ref() == src
        })?;
        let entry = self.entries.remove(i)?;
        let hit = Arc::clone(&entry.bitmap);
        self.entries.push_front(entry);
        Some(hit)
    }

    fn remember(&mut self, src: &str, bitmap: &Arc<Bitmap>, budget: usize) {
        let size = bitmap.pixels().data().len().saturating_add(src.len());
        if size > budget {
            return;
        }
        while self.entries.len() >= MAX_ENTRIES || self.bytes > budget - size {
            let old = self.entries.pop_back().expect("缓存计数与条目一致");
            self.bytes -= old.cost();
        }
        self.entries.push_front(Entry {
            source: src.into(),
            bitmap: Arc::clone(bitmap),
        });
        self.bytes += size;
    }
}

/// 从空缓存开始，每篇文档单独创建。克隆仅共享同文档的内容，最后一个句柄释放时回收。
#[derive(Clone, Default)]
pub struct RasterCache(Arc<Mutex<Store>>);

impl RasterCache {
    /// 与 [`crate::rasterize`] 输出一致，跨帧复用相同资源的已解码像素。
    pub fn rasterize(&self, frame: &Frame, fonts: &FontRegistry) -> Result<Pixmap, String> {
        crate::painter::draw_cached(frame, fonts, self)
    }

    pub(crate) fn image(&self, src: &str, width: u32, height: u32) -> Result<Arc<Bitmap>, String> {
        if let Ok(mut store) = self.0.lock() {
            if let Some(hit) = store.find(src, width, height) {
                return Ok(hit);
            }
        }
        // 解码和 SVG 绘制发生在锁外。失败时不占用条目，锁不可用时仍按原路径出图。
        let bitmap = Arc::new(Image::from_data_url(src)?.into_bitmap(width, height)?);
        if let Ok(mut store) = self.0.lock() {
            if let Some(hit) = store.find(src, width, height) {
                return Ok(hit);
            }
            store.remember(src, &bitmap, MAX_BYTES);
        }
        Ok(bitmap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ICON:&str="data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><rect width='4' height='4' fill='red'/></svg>";

    #[test]
    fn keys_include_dimensions_and_source_and_are_document_local() {
        let cache = RasterCache::default();
        let a = cache.image(ICON, 4, 4).unwrap();
        assert!(Arc::ptr_eq(&a, &cache.clone().image(ICON, 4, 4).unwrap()));
        let b = cache.image(ICON, 8, 4).unwrap();
        assert_eq!(b.pixels().width(), 8);
        let c = cache.image(&ICON.replace("red", "blue"), 4, 4).unwrap();
        assert_ne!(a.pixels().data(), c.pixels().data());
        assert!(!Arc::ptr_eq(
            &a,
            &RasterCache::default().image(ICON, 4, 4).unwrap()
        ));
        assert!(cache.image("invalid", 4, 4).is_err());
        assert_eq!(cache.0.lock().unwrap().entries.len(), 3);
        drop(cache);
        assert_eq!(Arc::strong_count(&a), 1);
    }

    #[test]
    fn bounds_include_source_and_evict_least_recently_drawn() {
        let mut store = Store::default();
        let image = Arc::new(Bitmap::Native(Pixmap::new(2, 2).unwrap()));
        for key in ["a", "b"] {
            store.remember(key, &image, 34);
        }
        assert!(store.find("a", 2, 2).is_some());
        store.remember("c", &image, 34);
        assert!(store.find("b", 2, 2).is_none());
        store.remember("too large for this budget", &image, 34);
        assert_eq!(store.bytes, 34);
        assert!(store.find("a", 2, 2).is_some());
        for i in 0..100 {
            store.remember(&i.to_string(), &image, MAX_BYTES);
        }
        assert_eq!(store.entries.len(), MAX_ENTRIES);
        assert_eq!(
            store.bytes,
            store.entries.iter().map(Entry::cost).sum::<usize>()
        );
    }
}
