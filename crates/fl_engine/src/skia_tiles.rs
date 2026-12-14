//! Windows Chrome 的物理像素分块，控件绘制与阴影裁剪共享同一坐标系。
//! 预留一圈采样余量，仅写回负责的半开区间，避免相邻分块重复合成。

pub(crate) const SIDE: i32 = 256;
const INSET: i32 = 1;
const STEP: i32 = SIDE - 2 * INSET;

pub(crate) fn index(v: i32) -> i32 {
    (v - INSET).max(0) / STEP
}

pub(crate) fn regions([x0, y0, x1, y1]: [i32; 4]) -> impl Iterator<Item = ([i32; 2], [i32; 4])> {
    (index(y0)..=index(y1 - 1)).flat_map(move |row| {
        (index(x0)..=index(x1 - 1)).filter_map(move |col| {
            let (x, y) = (col * STEP, row * STEP);
            let left = if col == 0 { x0 } else { x0.max(x + INSET) };
            let top = if row == 0 { y0 } else { y0.max(y + INSET) };
            let right = x1.min(x + SIDE - INSET);
            let bottom = y1.min(y + SIDE - INSET);
            (left < right && top < bottom).then_some(([x, y], [left, top, right, bottom]))
        })
    })
}
