// 设备坐标上的 8×8 Bayer 有序抖动。采用与 Skia 相同的格点次序。
// https://github.com/google/skia/blob/main/src/opts/SkRasterPipeline_opts.h
pub(super) fn dither(x: u32, y: u32) -> f64 {
    const QUADRANT: [[u32; 2]; 2] = [[0, 3], [2, 1]];
    let mut rank = 0;
    for bit in 0..3 {
        rank = rank * 4 + QUADRANT[((y >> bit) & 1) as usize][((x >> bit) & 1) as usize];
    }
    (f64::from(rank) + 0.5) / 64. - 0.5
}
