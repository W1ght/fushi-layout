//! 单元测试用的预乘 RGBA8 位图（行优先、无行填充），代替 tiny-skia 的 `Pixmap`：本 crate 不依赖
//! tiny-skia（tiny-skia 反过来依赖本 crate 的扫描器）。

pub(crate) struct Pixmap {
    data: Vec<u8>,
    width: u32,
}

impl Pixmap {
    pub(crate) fn new(width: u32, height: u32) -> Option<Pixmap> {
        let len = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        (width > 0 && height > 0).then(|| Pixmap {
            data: vec![0; len],
            width,
        })
    }

    pub(crate) fn width(&self) -> u32 {
        self.width
    }

    pub(crate) fn data(&self) -> &[u8] {
        &self.data
    }

    pub(crate) fn data_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }
}
