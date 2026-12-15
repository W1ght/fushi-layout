//! 渐进式 JPEG（SOF2，哈夫曼编码）解码：逐位对应 Chromium 158 所用 libjpeg-turbo 3.1 的
//! 缓冲图像（buffered-image）路径。移植自 Chromium 158 DEPS 钉的 libjpeg-turbo（chromium/deps/libjpeg_turbo
//! 提交 640f254a）`src/` 下的下列文件，IJG 许可，全文见 `crates/fl_engine/LICENSE-IJG`，登记在仓库根
//! THIRD_PARTY_NOTICES。This software is based in part on the work of the Independent JPEG Group.
//!
//! - 熵解码照 `jdphuff.c`：DC 首扫 / DC 精化 / AC 首扫 / AC 精化四种 MCU 解码、EOB 游程、
//!   重启间隔、`insufficient_data`（数据段提前结束后余下 MCU 保持不变）与 `coef_bits` 进度表。
//!   系数按 `JCOEF`（16 位）保存，左移与写回照 C 的截断语义。
//! - 量化表照 `jdinput.c` 的 `latch_quant_tables`：分量第一次出现在扫描里时锁定当时的表。
//! - 输出照 `jdcoefct.c`：Chromium 设 `do_block_smoothing = TRUE`（jpeg_image_decoder.cc），
//!   `smoothing_ok` 成立（仍有前 9 个 AC 系数不精确）时走 `decompress_smooth_data` 的
//!   5×5 DC 邻域估计，否则走 `decompress_data`；随后仍是 `jpeg_idct_islow`、fancy upsampling
//!   与 `ycc_rgb_convert`（与基线共用，见 [`super::decode`]）。
//!
//! Chromium 在数据完整、无「Corrupt JPEG」警告时，先把输入消费到 EOI 再以最后一次扫描输出，
//! 所以这里一次性解完全部扫描后输出一次，与它的最终帧一致。
//! 数据损坏时 Chromium 会边读边输出多遍、按当时的进度锁存平滑参数，这里不模拟该路径。

use super::decode::{extend, idct_islow, Bits, Component, Huffman, ZIGZAG};

/// `jpeg_natural_order` 末尾另有 16 个 63 作安全垫，越界的 k 一律落到 63。
fn natural(k: usize) -> usize {
    if k < 64 {
        ZIGZAG[k]
    } else {
        63
    }
}

/// libjpeg `coef_bits` 只为平滑保存前 10 个系数（`SAVED_COEFS`）。
const SAVED_COEFS: usize = 10;

/// 整幅图的渐进解码状态：每个分量的系数平面与进度表。
pub(super) struct Progressive {
    /// 每分量 `bw × bh` 个块（含 MCU 填充块），自然顺序、未反量化。
    pub(super) coefs: Vec<Vec<[i16; 64]>>,
    /// `cinfo->coef_bits[ci]`：每个系数最近一次扫描的 Al，未见过为 -1。
    coef_bits: Vec<[i32; 64]>,
    /// `cinfo->coef_bits[ci + num_components]`：上一次扫描前的进度（库里未初始化，这里取 -1）。
    prev_bits: Vec<[i32; 64]>,
    /// 分量首次入扫描时锁定的量化表（`compptr->quant_table`）。
    latched: Vec<Option<[i32; 64]>>,
    /// `input_scan_number`。
    scans: usize,
    /// `master->last_good_iMCU_row`。
    last_good_row: usize,
}

/// 一次扫描的参数（SOS 段尾三字节）。
#[derive(Clone, Copy)]
pub(super) struct ScanParams {
    pub(super) ss: usize,
    pub(super) se: usize,
    pub(super) ah: u32,
    pub(super) al: u32,
}

impl Progressive {
    pub(super) fn new(comps: &[Component]) -> Self {
        let n = comps.len();
        Self {
            coefs: comps
                .iter()
                .map(|c| vec![[0i16; 64]; c.bw * c.bh])
                .collect(),
            coef_bits: vec![[-1; 64]; n],
            prev_bits: vec![[-1; 64]; n],
            latched: vec![None; n],
            scans: 0,
            last_good_row: 0,
        }
    }

    /// 解一次扫描，返回消费的熵编码字节数。`order` 为本扫描的分量下标。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn scan(
        &mut self,
        data: &[u8],
        comps: &mut [Component],
        order: &[usize],
        params: ScanParams,
        quant: &[[i32; 64]; 4],
        (dc, ac): (&[Huffman; 4], &[Huffman; 4]),
        [mcux, mcuy]: [usize; 2],
        [width, height, hmax, vmax]: [usize; 4],
        restart: usize,
    ) -> Result<usize, String> {
        let ScanParams { ss, se, ah, al } = params;
        // jdmarker.c get_sos：每个 SOS 计数一次（扫描数上限 MAX_SCANS 由调用方统一检查）。
        self.scans += 1;
        // start_pass_phuff_decoder 的参数校验（JERR_BAD_PROGRESSION 为致命错误）。
        let is_dc = ss == 0;
        let mut bad = if is_dc {
            se != 0
        } else {
            ss > se || se >= 64 || order.len() != 1
        };
        if ah != 0 && al + 1 != ah {
            bad = true;
        }
        if al > 13 {
            bad = true;
        }
        if bad {
            return Err("渐进式 JPEG 扫描参数非法".into());
        }
        // jdphuff.c start_pass_phuff_decoder：DC 首扫建 DC 派生表，AC 扫描（首扫与细化）
        // 建 AC 派生表，DC 细化不用表。
        for &ci in order {
            let (table, is_dc_table) = match (is_dc, ah == 0) {
                (true, true) => (dc.get(comps[ci].td), true),
                (true, false) => continue,
                (false, _) => (ac.get(comps[ci].ta), false),
            };
            table
                .ok_or("JPEG 引用了未定义的哈夫曼表")?
                .validate(is_dc_table)?;
        }
        // latch_quant_tables：分量首次出现时锁定量化表。
        for &ci in order {
            if self.latched[ci].is_none() {
                self.latched[ci] = Some(quant[comps[ci].tq]);
            }
        }
        // 更新进度表：先保存旧值，再把本扫描覆盖的系数记为 Al。
        for &ci in order {
            let (lo, hi) = (ss.min(1), se.max(9));
            let first = self.scans <= 1;
            let cur = self.coef_bits[ci];
            for (p, &c) in self.prev_bits[ci][lo..=hi].iter_mut().zip(&cur[lo..=hi]) {
                *p = if first { 0 } else { c };
            }
            self.coef_bits[ci][ss..=se].fill(al as i32);
        }
        for c in comps.iter_mut() {
            c.pred = 0;
        }

        let mut bits = Bits::new(data);
        let mut eobrun: u32 = 0;
        let mut togo = restart;
        // 每个 MCU 开始前：重启标记处理（process_restart）与 last_good_iMCU_row。
        let mut begin_mcu = |bits: &mut Bits<'_>,
                             comps: &mut [Component],
                             eobrun: &mut u32,
                             last_good: &mut usize,
                             imcu_row: usize| {
            if restart > 0 {
                if togo == 0 {
                    bits.restart();
                    for c in comps.iter_mut() {
                        c.pred = 0;
                    }
                    *eobrun = 0;
                    togo = restart;
                }
                togo -= 1;
            }
            if !bits.exhausted {
                *last_good = imcu_row;
            }
        };

        if order.len() == 1 {
            // 非交错扫描：一块一 MCU，只覆盖分量实际尺寸内的块；iMCU 行 = 块行 / v。
            let ci = order[0];
            let (h, v) = (comps[ci].h, comps[ci].v);
            let cw = (width * h).div_ceil(hmax).div_ceil(8);
            let ch = (height * v).div_ceil(vmax).div_ceil(8);
            let bw = comps[ci].bw;
            for by in 0..ch {
                for bx in 0..cw {
                    begin_mcu(
                        &mut bits,
                        comps,
                        &mut eobrun,
                        &mut self.last_good_row,
                        by / v,
                    );
                    if is_dc && ah == 0 && bits.exhausted {
                        // DC 首扫在数据不足时整 MCU 保持原样。
                        continue;
                    }
                    let block = &mut self.coefs[ci][by * bw + bx];
                    let comp = &mut comps[ci];
                    decode_block(&mut bits, block, comp, params, dc, ac, &mut eobrun)?;
                }
            }
        } else {
            // 交错扫描（只可能是 DC 扫描）：MCU 内含填充块。
            for my in 0..mcuy {
                for mx in 0..mcux {
                    begin_mcu(&mut bits, comps, &mut eobrun, &mut self.last_good_row, my);
                    if is_dc && ah == 0 && bits.exhausted {
                        // DC 首扫在数据不足时整 MCU 保持原样。
                        continue;
                    }
                    for &ci in order {
                        let (h, v, bw) = (comps[ci].h, comps[ci].v, comps[ci].bw);
                        for y in 0..v {
                            for x in 0..h {
                                let idx = (my * v + y) * bw + mx * h + x;
                                let block = &mut self.coefs[ci][idx];
                                let comp = &mut comps[ci];
                                decode_block(&mut bits, block, comp, params, dc, ac, &mut eobrun)?;
                            }
                        }
                    }
                }
            }
        }
        Ok(bits.pos)
    }

    /// 全部扫描结束后反变换到各分量平面（`decompress_data` / `decompress_smooth_data`）。
    pub(super) fn output(
        &self,
        comps: &mut [Component],
        [width, height, hmax, vmax]: [usize; 4],
        total_rows: usize,
    ) {
        let smoothing = self.smoothing_latch();
        for (ci, c) in comps.iter_mut().enumerate() {
            let quant = self.latched[ci].unwrap_or([0; 64]);
            let coefs = &self.coefs[ci];
            let width_in_blocks = (width * c.h).div_ceil(hmax).div_ceil(8);
            let height_in_blocks = (height * c.v).div_ceil(vmax).div_ceil(8);
            let (v, bw) = (c.v, c.bw);
            let stride = c.bw * 8;
            let last_row = total_rows - 1;
            for r in 0..total_rows {
                // 「本 iMCU 行的非填充块行数」：末行取 height_in_blocks % v。
                let block_rows = if r < last_row {
                    v
                } else {
                    match height_in_blocks % v {
                        0 => v,
                        b => b,
                    }
                };
                // 不完整的末次扫描之后的行用上一次扫描的进度（last_good_iMCU_row）。
                let bits = smoothing.as_ref().map(|(cur, prev)| {
                    if r > self.last_good_row {
                        prev[ci]
                    } else {
                        cur[ci]
                    }
                });
                for br in 0..block_rows {
                    let row = r * v + br;
                    let mut write = |b: usize, block: &[i16; 64]| {
                        let coef: [i32; 64] = std::array::from_fn(|k| i32::from(block[k]));
                        let mut out = [0u8; 64];
                        idct_islow(&coef, &quant, &mut out);
                        for y in 0..8 {
                            let o = (row * 8 + y) * stride + b * 8;
                            c.plane[o..o + 8].copy_from_slice(&out[y * 8..y * 8 + 8]);
                        }
                    };
                    match bits {
                        None => {
                            for b in 0..width_in_blocks {
                                write(b, &coefs[row * bw + b]);
                            }
                        }
                        Some(cb) => {
                            let rows = neighbour_rows(r, br, block_rows, total_rows, v);
                            smooth_row(coefs, bw, rows, width_in_blocks, &cb, &quant, &mut write);
                        }
                    }
                }
            }
        }
    }

    /// `smoothing_ok`：返回 (当前, 上一次) 两份锁存的前 10 个系数进度；不需要平滑时为 None。
    #[allow(clippy::type_complexity)]
    fn smoothing_latch(&self) -> Option<(Vec<[i32; SAVED_COEFS]>, Vec<[i32; SAVED_COEFS]>)> {
        // 反量化表前 10 个（之字形序）位置必须非零，避免除零。
        const QPOS: [usize; SAVED_COEFS] = [0, 1, 8, 16, 9, 2, 3, 10, 17, 24];
        let mut useful = false;
        let mut cur = Vec::new();
        let mut prev = Vec::new();
        let per_comp = self
            .latched
            .iter()
            .zip(&self.coef_bits)
            .zip(&self.prev_bits);
        for ((latched, bits), prev_bits) in per_comp {
            let q = (*latched)?;
            if QPOS.iter().any(|&p| q[p] == 0) {
                return None;
            }
            if bits[0] < 0 {
                return None;
            }
            let mut c = [0i32; SAVED_COEFS];
            c.copy_from_slice(&bits[..SAVED_COEFS]);
            let mut p = [-1i32; SAVED_COEFS];
            if self.scans > 1 {
                p.copy_from_slice(&prev_bits[..SAVED_COEFS]);
            }
            useful |= bits[1..SAVED_COEFS].iter().any(|&b| b != 0);
            cur.push(c);
            prev.push(p);
        }
        useful.then_some((cur, prev))
    }
}

/// 解一个块（一个分量在一个 MCU 内的一块），按扫描类型分派到四种 MCU 解码。
#[allow(clippy::too_many_arguments)]
fn decode_block(
    bits: &mut Bits<'_>,
    block: &mut [i16; 64],
    comp: &mut Component,
    ScanParams { ss, se, ah, al }: ScanParams,
    dc: &[Huffman; 4],
    ac: &[Huffman; 4],
    eobrun: &mut u32,
) -> Result<(), String> {
    match (ss == 0, ah == 0) {
        // decode_mcu_DC_first
        (true, true) => {
            // DC 表已在扫描开始时校验，符号 ≤ 15。
            let t = u32::from(bits.decode(&dc[comp.td])?);
            let diff = if t > 0 { extend(bits.bits(t), t) } else { 0 };
            let s = comp.pred.checked_add(diff).ok_or("JPEG 直流系数溢出")?;
            comp.pred = s;
            block[0] = ((s as u32) << al) as i16;
        }
        // decode_mcu_DC_refine：数据不足时读到的是补零位，不改变系数。
        (true, false) => {
            if bits.bits(1) != 0 {
                block[0] |= (1i32 << al) as i16;
            }
        }
        // decode_mcu_AC_first
        (false, true) => {
            if bits.exhausted {
                return Ok(());
            }
            if *eobrun > 0 {
                *eobrun -= 1;
                return Ok(());
            }
            let table = &ac[comp.ta];
            let mut k = ss;
            while k <= se {
                let rs = bits.decode(table)?;
                let (r, s) = (u32::from(rs >> 4), u32::from(rs & 15));
                if s != 0 {
                    k += r as usize;
                    let v = extend(bits.bits(s), s);
                    block[natural(k)] = ((v as u32) << al) as i16;
                } else if r == 15 {
                    k += 15;
                } else {
                    let mut run = 1u32 << r;
                    if r > 0 {
                        run += bits.bits(r) as u32;
                    }
                    *eobrun = run - 1;
                    break;
                }
                k += 1;
            }
        }
        // decode_mcu_AC_refine
        (false, false) => {
            if bits.exhausted {
                return Ok(());
            }
            ac_refine(bits, block, &ac[comp.ta], ss, se, al, eobrun)?;
        }
    }
    Ok(())
}

/// `decode_mcu_AC_refine`：为已非零的系数追加校正位，并放置新的 ±1<<Al 系数。
fn ac_refine(
    bits: &mut Bits<'_>,
    block: &mut [i16; 64],
    table: &Huffman,
    ss: usize,
    se: usize,
    al: u32,
    eobrun: &mut u32,
) -> Result<(), String> {
    let p1 = (1i32 << al) as i16;
    let m1 = ((-1i32) << al) as i16;
    // 校正位为 1 时增大非零系数的绝对值（同一位已加过则不重复）。
    let correct = |bits: &mut Bits<'_>, coef: &mut i16| {
        if bits.bits(1) != 0 && (*coef & p1) == 0 {
            *coef = if *coef >= 0 {
                coef.wrapping_add(p1)
            } else {
                coef.wrapping_add(m1)
            };
        }
    };
    let mut k = ss;
    if *eobrun == 0 {
        while k <= se {
            let rs = bits.decode(table)?;
            let mut r = i32::from(rs >> 4);
            let s = rs & 15;
            let mut value = 0i16;
            if s != 0 {
                // 新系数的幅度应恒为 1（否则 libjpeg 只发警告）。
                value = if bits.bits(1) != 0 { p1 } else { m1 };
            } else if r != 15 {
                *eobrun = 1u32 << r;
                if r > 0 {
                    *eobrun += bits.bits(r as u32) as u32;
                }
                break;
            }
            // 跳过已非零系数（追加校正位）与 r 个仍为零的系数。
            loop {
                let pos = natural(k);
                if block[pos] != 0 {
                    correct(bits, &mut block[pos]);
                } else {
                    r -= 1;
                    if r < 0 {
                        break;
                    }
                }
                k += 1;
                if k > se {
                    break;
                }
            }
            if value != 0 {
                block[natural(k)] = value;
            }
            k += 1;
        }
    }
    if *eobrun > 0 {
        // EOB 游程内：只为剩余位置上已非零的系数追加校正位。
        while k <= se {
            let pos = natural(k);
            if block[pos] != 0 {
                correct(bits, &mut block[pos]);
            }
            k += 1;
        }
        *eobrun -= 1;
    }
    Ok(())
}

/// `decompress_smooth_data` 的五行（前前、前、本、后、后后）在系数数组里的块行号。
/// 边界判定照库里的 `image_block_row` / `image_block_rows`（末 iMCU 行按实际块行数计算）。
fn neighbour_rows(
    r: usize,
    br: usize,
    block_rows: usize,
    total_rows: usize,
    v: usize,
) -> [usize; 5] {
    let row = r * v + br;
    let ibr = (r * block_rows + br) as isize;
    let ibrs = (block_rows * total_rows) as isize;
    let prev = if ibr > 0 { row - 1 } else { row };
    let prev_prev = if ibr > 1 { row - 2 } else { prev };
    let next = if ibr < ibrs - 1 { row + 1 } else { row };
    let next_next = if ibr < ibrs - 2 { row + 2 } else { next };
    [prev_prev, prev, row, next, next_next]
}

/// 一个块行的平滑估计与反变换。`cb` 为锁存的前 10 个系数进度。
fn smooth_row(
    coefs: &[[i16; 64]],
    bw: usize,
    rows: [usize; 5],
    width_in_blocks: usize,
    cb: &[i32; SAVED_COEFS],
    quant: &[i32; 64],
    write: &mut dyn FnMut(usize, &[i16; 64]),
) {
    let at = |row: usize, col: usize| i32::from(coefs[row * bw + col][0]);
    // 只有前 9 个 AC 都没收到任何数据时才同时估计 DC 与高阶系数。
    let change_dc = cb[1..SAVED_COEFS].iter().all(|&b| b == -1);
    let q = |pos: usize| i64::from(quant[pos]);
    let (q00, q01, q10, q20, q11, q02) = (q(0), q(1), q(8), q(16), q(9), q(2));
    let (q03, q12, q21, q30) = if change_dc {
        (q(3), q(10), q(17), q(24))
    } else {
        (0, 0, 0, 0)
    };
    // DC01..DC25 按库里的滑动寄存器（下标 1 起，行优先 5×5）。
    let mut d = [0i32; 26];
    for (ri, &row) in rows.iter().enumerate() {
        d[ri * 5 + 1..=ri * 5 + 5].fill(at(row, 0));
    }
    let last_block_column = width_in_blocks - 1;
    for b in 0..width_in_blocks {
        let mut ws = coefs[rows[2] * bw + b];
        if b == 0 && b < last_block_column {
            for (ri, &row) in rows.iter().enumerate() {
                let v = at(row, 1);
                d[ri * 5 + 4] = v;
                d[ri * 5 + 5] = v;
            }
        }
        if b + 1 < last_block_column {
            for (ri, &row) in rows.iter().enumerate() {
                d[ri * 5 + 5] = at(row, b + 2);
            }
        }
        let dc = |i: usize| i64::from(d[i]);
        // 估计值只写入仍为零、且不确知精确的系数。
        let mut apply = |pos: usize, al: i32, qk: i64, expr: i64| {
            if al != 0 && ws[pos] == 0 {
                ws[pos] = estimate(q00 * expr, qk, al);
            }
        };
        apply(
            1,
            cb[1],
            q01,
            if change_dc {
                -dc(1) - dc(2) + dc(4) + dc(5) - 3 * dc(6) + 13 * dc(7) - 13 * dc(9) + 3 * dc(10)
                    - 3 * dc(11)
                    + 38 * dc(12)
                    - 38 * dc(14)
                    + 3 * dc(15)
                    - 3 * dc(16)
                    + 13 * dc(17)
                    - 13 * dc(19)
                    + 3 * dc(20)
                    - dc(21)
                    - dc(22)
                    + dc(24)
                    + dc(25)
            } else {
                -7 * dc(11) + 50 * dc(12) - 50 * dc(14) + 7 * dc(15)
            },
        );
        apply(
            8,
            cb[2],
            q10,
            if change_dc {
                -dc(1) - 3 * dc(2) - 3 * dc(3) - 3 * dc(4) - dc(5) - dc(6)
                    + 13 * dc(7)
                    + 38 * dc(8)
                    + 13 * dc(9)
                    - dc(10)
                    + dc(16)
                    - 13 * dc(17)
                    - 38 * dc(18)
                    - 13 * dc(19)
                    + dc(20)
                    + dc(21)
                    + 3 * dc(22)
                    + 3 * dc(23)
                    + 3 * dc(24)
                    + dc(25)
            } else {
                -7 * dc(3) + 50 * dc(8) - 50 * dc(18) + 7 * dc(23)
            },
        );
        apply(
            16,
            cb[3],
            q20,
            if change_dc {
                dc(3) + 2 * dc(7) + 7 * dc(8) + 2 * dc(9) - 5 * dc(12) - 14 * dc(13) - 5 * dc(14)
                    + 2 * dc(17)
                    + 7 * dc(18)
                    + 2 * dc(19)
                    + dc(23)
            } else {
                -dc(3) + 13 * dc(8) - 24 * dc(13) + 13 * dc(18) - dc(23)
            },
        );
        apply(
            9,
            cb[4],
            q11,
            if change_dc {
                -dc(1) + dc(5) + 9 * dc(7) - 9 * dc(9) - 9 * dc(17) + 9 * dc(19) + dc(21) - dc(25)
            } else {
                dc(10) + dc(16) - 10 * dc(17) + 10 * dc(19) - dc(2) - dc(20) + dc(22) - dc(24)
                    + dc(4)
                    - dc(6)
                    + 10 * dc(7)
                    - 10 * dc(9)
            },
        );
        apply(
            2,
            cb[5],
            q02,
            if change_dc {
                2 * dc(7) - 5 * dc(8) + 2 * dc(9) + dc(11) + 7 * dc(12) - 14 * dc(13)
                    + 7 * dc(14)
                    + dc(15)
                    + 2 * dc(17)
                    - 5 * dc(18)
                    + 2 * dc(19)
            } else {
                -dc(11) + 13 * dc(12) - 24 * dc(13) + 13 * dc(14) - dc(15)
            },
        );
        if change_dc {
            apply(
                3,
                cb[6],
                q03,
                dc(7) - dc(9) + 2 * dc(12) - 2 * dc(14) + dc(17) - dc(19),
            );
            apply(
                10,
                cb[7],
                q12,
                dc(7) - 3 * dc(8) + dc(9) - dc(17) + 3 * dc(18) - dc(19),
            );
            apply(
                17,
                cb[8],
                q21,
                dc(7) - dc(9) - 3 * dc(12) + 3 * dc(14) + dc(17) - dc(19),
            );
            apply(
                24,
                cb[9],
                q30,
                dc(7) + 2 * dc(8) + dc(9) - dc(17) - 2 * dc(18) - dc(19),
            );
            // DC 本身按高斯状核重估（不做 Al 夹限）。
            let num = q00
                * (-2 * dc(1) - 6 * dc(2) - 8 * dc(3) - 6 * dc(4) - 2 * dc(5) - 6 * dc(6)
                    + 6 * dc(7)
                    + 42 * dc(8)
                    + 6 * dc(9)
                    - 6 * dc(10)
                    - 8 * dc(11)
                    + 42 * dc(12)
                    + 152 * dc(13)
                    + 42 * dc(14)
                    - 8 * dc(15)
                    - 6 * dc(16)
                    + 6 * dc(17)
                    + 42 * dc(18)
                    + 6 * dc(19)
                    - 6 * dc(20)
                    - 2 * dc(21)
                    - 6 * dc(22)
                    - 8 * dc(23)
                    - 6 * dc(24)
                    - 2 * dc(25));
            ws[0] = estimate(num, q00, 0);
        }
        write(b, &ws);
        // 滑动到下一列。
        for ri in 0..5 {
            d.copy_within(ri * 5 + 2..=ri * 5 + 5, ri * 5 + 1);
        }
    }
}

/// 库里的估计式：`pred = ((Q << 7) + |num|) / (Q << 8)`，Al > 0 时夹到 `(1 << Al) - 1`，再带回符号。
fn estimate(num: i64, q: i64, al: i32) -> i16 {
    let mut pred = (((q << 7) + num.abs()) / (q << 8)) as i32;
    if al > 0 && pred >= (1 << al) {
        pred = (1 << al) - 1;
    }
    if num < 0 {
        pred = -pred;
    }
    pred as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimate_rounds_and_clamps_like_libjpeg() {
        // Q = 4：(512 + 1000) / 1024 = 1；负数取绝对值后再取反。
        assert_eq!(estimate(1000, 4, 2), 1);
        assert_eq!(estimate(-1000, 4, 2), -1);
        // 估计值 (512 + 10000) / 1024 = 10，Al = 2 时夹到 3。
        assert_eq!(estimate(10000, 4, 2), 3);
        // Al = -1（从未收到）不夹限。
        assert_eq!(estimate(10000, 4, -1), 10);
    }

    #[test]
    fn neighbour_rows_follow_image_block_row_quirk() {
        // 两个 iMCU 行、v = 2、末行只有 1 个实块行：末行的 image_block_row = 1，不大于 1，
        // 前前行退化为前一行（而不是全局第 0 行）。
        assert_eq!(neighbour_rows(1, 0, 1, 2, 2), [1, 1, 2, 2, 2]);
        // 首行首块：前、前前都退化为自身。
        assert_eq!(neighbour_rows(0, 0, 2, 3, 2), [0, 0, 0, 1, 2]);
    }

    // 以下向量由程序生成：21×23 的原创渐变图案，Pillow（libjpeg-turbo 3.2）以 quality 80、4:2:0
    // 编码；「部分」向量删去全部 AC 精化扫描，「仅 DC」向量删去全部 AC 扫描与 DC 精化扫描，
    // 期望像素是 libjpeg-turbo 默认参数（islow、fancy upsampling、block smoothing）解出的 RGB。
    // 两组都让 smoothing_ok 成立，覆盖 5×5 DC 估计与 change_dc 分支；23 行高、v = 2
    // 让末 iMCU 行只有 1 个实块行，覆盖 image_block_row 的边界判定。
    const PROG: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAYEBQYFBAYGBQYHBwYIChAKCgkJChQODwwQFxQYGBcUFhYaHSUfGhsjHBYWICwgIyYnKSopGR8tMC0oMCUoKSj/2wBDAQcHBwoIChMKChMoGhYaKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCj/wgARCAAXABUDASIAAhEBAxEB/8QAFwABAQEBAAAAAAAAAAAAAAAAAAUGBP/EABcBAQADAAAAAAAAAAAAAAAAAAQBAgP/2gAMAwEAAhADEAAAAcncp9roxzUCm47gW0wbF//EABsQAAMBAAMBAAAAAAAAAAAAAAECAwQFEhMi/9oACAEBAAEFAs8OpSH3vRgVkCJSCrqh5tm1ezLq6U5CtMtf/8QAHhEAAQMEAwAAAAAAAAAAAAAAAgABBAMFERMhMUH/2gAIAQMBAT8Bt8xi5U+6VBkEzOoQju146bKrRqZm5P6v/8QAHxEAAgIBBAMAAAAAAAAAAAAAAgMAAQQREhQhQqHw/9oACAECAQE/AW5fE7+qKDaFVReopIi1gV41rMRQsVRT/8QAIhAAAAUDBAMAAAAAAAAAAAAAAAECERIhMUEEEzKBFCOh/9oACAEBAAY/Aqh8BBIfoUEcgpEziOkIp39lm6G0si8i1OL4D61KGXw2vtx//8QAHhABAQACAgIDAAAAAAAAAAAAAREAITFBYXGBobH/2gAIAQEAAT8h24hO8iQWjeMWQGqS4CN3KB8cshB0neNAiVP6OdmMbzQJ5vazZctY+sDavJn/2gAMAwEAAgADAAAAEGjwwP/EABwRAAIDAQADAAAAAAAAAAAAAAEhABExQVGB4f/aAAgBAwEBPxAwOoUZQKZCocX3XsGLJrtrT4eQJzKzRoWWh7n/xAAgEQACAQQCAwEAAAAAAAAAAAABESEAMUFRgZGhseHw/9oACAECAQE/EDOzJ4h22+PQkJ28z8tFqBtAA25zkftUU0XCFoJGXqv/xAAeEAEBAAMBAAIDAAAAAAAAAAABEQAhMUFhcYGxwf/aAAgBAQABPxBdiougcxdgBHCT3FpSDCZrXZ/cQOTUiQ/P3hFdhNHS8/eeGoErJbC0p1SSTeIrILgCDKO3wS4haocx2Xi4L2eYM7UBeXSTwnzn/9k=";
    const BASE: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAYEBQYFBAYGBQYHBwYIChAKCgkJChQODwwQFxQYGBcUFhYaHSUfGhsjHBYWICwgIyYnKSopGR8tMC0oMCUoKSj/2wBDAQcHBwoIChMKChMoGhYaKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCj/wAARCAAXABUDASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwDyfw/oBtZt0q7FK4y3AHSu5s9AK3yyKu6Pcp3DoMY7101vpcc0apAd7A5IwRgfj9a2dK0uO3thbuf3xBG3B4J6fzr3cXmzyi8r3b+XLb773v8AL8p4eziNRqXU8d8fWVzHPZw2DTqqKxZ4mZQxOOOOuP60V6j4q0P+zruN7iBY1mX5XXBLkYznAzkZHUkYxjHNFeXhKKp0YwjUt/27f8df+Btpsedn3FOIp5hVhGTsnpq1pZdNP+DvruY3hnxQ2s3BtvCcMS3yr5jnU0IjEYIBx5bE7ssvtjNdxa+KGsdTXSL+GJvEbOsatAh+yCR8eXklt+3DLu4z1x2oory8Lg6VLFYmhFaU4qS73169V/XY0ySlTWMeG5dIw5r9b6bvtrscz8QtV1Pwvqwn8aW1m8N9/wAeZ0sE/cVBJv8AMYY+8uMe9FFFdeU4SniMJCo9N1ZbaNrrfseVjMsw9avOrJayd3Z2V3rovmf/2Q==";
    const PROG_RST: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAYEBQYFBAYGBQYHBwYIChAKCgkJChQODwwQFxQYGBcUFhYaHSUfGhsjHBYWICwgIyYnKSopGR8tMC0oMCUoKSj/2wBDAQcHBwoIChMKChMoGhYaKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCj/wgARCAAXABUDASIAAhEBAxEB/8QAGAABAAMBAAAAAAAAAAAAAAAAAAQFBgP/xAAYAQEAAwEAAAAAAAAAAAAAAAAEAAECBf/dAAQAA//aAAwDAQACEAMQAAAByd5ZzXVjmoFNDvAuv//Q6Cc3/8QAGxAAAwEAAwEAAAAAAAAAAAAAAQIDBAUSEyL/2gAIAQEAAQUCzw6lIfe9GB//0FkCJSCrqh5t/9HNq9mXV0pyFaZa/wD/xAAeEQABAwQDAAAAAAAAAAAAAAACAAEEAwUREyExQf/aAAgBAwEBPwG3zGLlT7pUGQTM6hCO7Xjpsr//0K0amZuT+r//xAAfEQACAgEEAwAAAAAAAAAAAAACAwABBBESFCFCofD/2gAIAQIBAT8Bbl8Tv6ooNoVVF6ikiLWBXjWs/9DEULFUU//EACIQAAAFAwQDAAAAAAAAAAAAAAABAhESITFBBBMygRQjof/aAAgBAQAGPwKofAQSH6H/0KCOQUiZx//RjpCKd/ZZuhtLIvItTi+A+tShl8Nr7cf/xAAeEAEBAAICAgMAAAAAAAAAAAABEQAhMUFhcYGhsf/aAAgBAQABPyHbiE7yJBaN4xZAapLn/9AEbuUD45ZCDpO8/9FoESp/RzsxjeaBPN7WbLlrH1gbV5M//9oADAMBAAIAAwAAABBo8P8A/9AD/8QAHBEAAgMBAAMAAAAAAAAAAAAAASEAETFBUYHh/9oACAEDAQE/EDA6hRlApkKhxfdewYsmu2tPh5P/0AnMrNGhZaHuf//EACARAAIBBAIDAQAAAAAAAAAAAAERIQAxQVGBkaGx4fD/2gAIAQIBAT8QM7MniHbb49CQnbzPy0WoG0ADbnOR+1X/0Cmi4QtBIy9V/8QAHhABAQADAQACAwAAAAAAAAAAAREAITFBYXGBscH/2gAIAQEAAT8QXYqLoHMXYARwk9xaUgwma12f3P/QQOTUiQ/P3hFdhNHS8/eeGoErJbC0p1SSTef/0UVkFwBBlHb4JcQtUOY7LxcF7PMGdqAvLpJ4T5z/2Q==";
    const PARTIAL: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAYEBQYFBAYGBQYHBwYIChAKCgkJChQODwwQFxQYGBcUFhYaHSUfGhsjHBYWICwgIyYnKSopGR8tMC0oMCUoKSj/2wBDAQcHBwoIChMKChMoGhYaKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCj/wgARCAAXABUDASIAAhEBAxEB/8QAFwABAQEBAAAAAAAAAAAAAAAAAAUGBP/EABcBAQADAAAAAAAAAAAAAAAAAAQBAgP/2gAMAwEAAhADEAAAAcncp9roxzUCm47gW0wbF//EABsQAAMBAAMBAAAAAAAAAAAAAAECAwQFEhMi/9oACAEBAAEFAs8OpSH3vRgVkCJSCrqh5tm1ezLq6U5CtMtf/8QAHhEAAQMEAwAAAAAAAAAAAAAAAgABBAMFERMhMUH/2gAIAQMBAT8Bt8xi5U+6VBkEzOoQju146bKrRqZm5P6v/8QAHxEAAgIBBAMAAAAAAAAAAAAAAgMAAQQREhQhQqHw/9oACAECAQE/AW5fE7+qKDaFVReopIi1gV41rMRQsVRT/8QAIhAAAAUDBAMAAAAAAAAAAAAAAAECERIhMUEEEzKBFCOh/9oACAEBAAY/Aqh8BBIfoUEcgpEziOkIp39lm6G0si8i1OL4D61KGXw2vtx//8QAHhABAQACAgIDAAAAAAAAAAAAAREAITFBYXGBobH/2gAMAwEAAgADAAAAEGjwwP/EABwRAAIDAQADAAAAAAAAAAAAAAEhABExQVGB4f/EACARAAIBBAIDAQAAAAAAAAAAAAERIQAxQVGBkaGx4fD/xAAeEAEBAAMBAAIDAAAAAAAAAAABEQAhMUFhcYGxwf/Z";
    const PARTIAL_RGB: &str = "ChAgDxAsFRFDIRVdMRl3QSGOUyeaYCmedDGkeSqfgB+ihxaskhPFnxTjrxf/xx3V2hFI6yQh3jM5vDJCkCVDChAqDhE0FRNFIhdbMh51RCaIVSuXYy2deDWofCyngCCohRawkhPFoBbesRz6yiTQ4B9W7i0u2Dc/sCxBeRg5ChE/DxNDFhdNJB5aMyZrRi9/WDSOZzSbfj2zgjC2gSG2hhe7khXHohvZtCbszTDJ4S5l6TpBzz5Nny9IYxY6DhdYEhpYGiFYJyheODFnSTl3XT6Kaj2chUa7hznDhyjEih3ElR7IpibTuDLezz692zth4EZExUpPlTpJWSM7FSZ2GClxIC9oKzZkOz5nTUZyXkiGbUWbik/DjUPOjzTRlCvOnizKrTXLvkHN0E2q1k1V1lk7uFpBhUo6STIqHzmOITuGJz97MEVyP0xvUE93X1CHbk6ajVrDlE/QmEXVnz/Uq0DMtkfHwlDBzlmd1V5W0Wc9r2dBdlMzNjofJE2cJ0+VLFCKNFOCQFZ/T1iDXleNa1SaimK7lVzFoFfMqlXMtFbGvVi+xFy1ymKVzGRXxm9EpXBIb187MksrI1+dJV2aKl2UMVyPPFyPS1yQWVuUZ1iZh2mxk2e2oWa4rma4uGe0vmawwWapxmeTv19gumxYnnBgb2lZOFxOLHukMXuoOXywRHy3UHm5WXS3ZG+vb2umZlWJe1uKlWiRrHSbu3qiw3qlw3akxnGbv2KBrV14iV14aGR/SG+MJ4miLImqNIi3P4XBSoDIVXvEX3a5aXOoZGCBeml7lHd7q4SFuomNv4eUv3+XwXeYx26at2mZkWmbbW6eSXimJZqrKpm0NJbDPJLPSIzVUobRXYDAZ3ynZ3B/fXpzlYlvrZZ2vJp/v5aEvY2Jv4OP0IClw3urnn2sdn6sT4WxJKm6KqjBMaXOO6DWRpnbUpPTXo3BaImobYKFgot2m5lwr6Vwuql1vaV3vJx2vpCAz4qcxYippIyse46sUJKsH7DLJLHPLq/WOazYRqjXU6LNX5u9apiodpWQh5uAm6R3q6xwtbBsua9nuqlhvqBqzZWGxpWYppydfJybTZyXFrLaHbPYKLTXNbTURbPOUq7DYKq3baSnf6eejaeOmKl9pKxwrbBhtLNXuLVOwLBb06aFzqifra2hf6mbSqKSDa7lFLDgIbbXMbrNQbrCUrm4YrSucK+mhrSqj66claiIm6hyo6xbrbRKtr07wrtQ5cKc38C9vcS9hrivR6ecDrC7FrS3I7mtNL6kR8GcV8CXZ7uXdLeWicCji7aYi62Ij6dzl6lfprFVt7pPw71f89ut6NzEw9vDh8muQrCVDq1QHblWLL9UO8BTU8dccdJxhdSDh82Hh8eLot+misSKjbyFwt6rwsuevrGO796z2NKWnrJtjMN/asaDFp1aOs5ENcY5N8EwRsEyXMM8cclPitJsm92Gqeuhre6sks+ThraEpb+cwsOx4MPF+t7Q7e2ttdZ9isx0Y8l1NsFuK684IaEoMKcnVsFAb8lOdsNRiMpoo96Ki8R/k8mPptamq8umsLmk2MnC9czU17On+fO1yOGNdbBeRqNTRcV6b+GBYMxpZ8pgetNnaLZIM3YNEk0AFUwAOWwqWYNTrs2t2ufV0MfC7s7T77nGmGlhZFgeTWMRCDsAAFEJSLt6X7t4U6pjWqlaaa9ZWZk7LmcIEEkAEEUAPWovU3NOo6+jzsXKwqKx3aq94p+xk1xVYE8ZU2EUEzwAAkYJPJ1oAEkiAkkdEk4aKWAfR3wsaJ9EhcBimdN/mMiOhKGFh4aMiW+IiVd6qmmJ04idzpKK+eSt3eeen719WpBcLHpSAEAyEUw4FEUoDDoMKVsUZZ9IjtJvlNmAxfzCob6obGR7XjdmdTZriDtptmh+9bmu/+207vSs3/S5mMKUJ2ZJ";
    const DC_ONLY: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAYEBQYFBAYGBQYHBwYIChAKCgkJChQODwwQFxQYGBcUFhYaHSUfGhsjHBYWICwgIyYnKSopGR8tMC0oMCUoKSj/2wBDAQcHBwoIChMKChMoGhYaKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCj/wgARCAAXABUDASIAAhEBAxEB/8QAFwABAQEBAAAAAAAAAAAAAAAAAAUGBP/EABcBAQADAAAAAAAAAAAAAAAAAAQBAgP/2gAMAwEAAhADEAAAAcncp9roxzUCm47gW0wbF//EABsQAAMBAAMBAAAAAAAAAAAAAAECAwQFEhMi/8QAHhEAAQMEAwAAAAAAAAAAAAAAAgABBAMFERMhMUH/xAAfEQACAgEEAwAAAAAAAAAAAAACAwABBBESFCFCofD/xAAiEAAABQMEAwAAAAAAAAAAAAAAAQIREiExQQQTMoEUI6H/xAAeEAEBAAICAgMAAAAAAAAAAAABEQAhMUFhcYGhsf/EABwRAAIDAQADAAAAAAAAAAAAAAEhABExQVGB4f/EACARAAIBBAIDAQAAAAAAAAAAAAERIQAxQVGBkaGx4fD/xAAeEAEBAAMBAAIDAAAAAAAAAAABEQAhMUFhcYGxwf/Z";
    const DC_ONLY_RGB: &str = "MSBnMyJpOCRrOydsPytwRTJySTl4TD55VEaBVEuAWFGFWVeGWVqIWFuGVVqCUlqBSlR4RVR1QlFyO09qN0tkMyJpNSRqOiZtPSluQS5wRDRzSjp5TkB7U0iCVUyBWVKGWliHWluJWVyHVluDUlqBS1V5SFV3Q1JxP1BsOU1mNiVrOCdtOypwPi1xQjJzRzd2TT18UEJ9VUqEV06DW1SIXFqJXF2LWl2IV1yEVFyDTlh8Sld5RlV0QVJsPFBoOypwPSxwQC9zQjJzRjZ3Sjx6UEJ/UkeBV06FWVKGXFiKX12MXWCLXGGLWGCHVV+DUVt+TVp6SVh1RVZwP1RpQTJ1QzR1RTZ3SDl6Sz17UEJ/VkiFWE2HXFOKXleLYF6PYWKQYmWQYGWPXGSLWWOHVmGBUmB9Tl54Slx0RVpvSjx6TD58TkB+UUOBVEaDV0yGXFGLX1aNY1yQZGCSZ2WUaGuWaG2XZW2UYmuSYGqNXGeHWWeCVWV+UWN5TGF0UkeDVEmFVkuHWE2HW1CKYFWNZlyRaGCTbGWYa2mYbm+bcHOcbnadbHaaanSYZnOTYW+MYG6IXGyFWGqAU2h5WE+GWVCHW1KJXlWMYliNZVyRa2OWbmiYb2yZcXCccnWedXqgdHyhcH2fbXqca3mWZnSPZHSLYXGIXW+DWG99YVqNYluOZF2QZl+SaWGSbGaWcWuZc3CbeHefeHqhen6jeoOkeoWld4SkdYSjdISeb3+YbX6SaXyNZHqIXnmEZ2GPaWORamSSbGaSbmiUcG2YdXObeHiee32jfICjfoSkf4infYuoe4uleYqkeIqidIaacoWWbYORaICMY4CIbmyUcG6WcW+Wc3GYdXOaeXecfnyhgYGjg4anhImnhI2qhZGrhJKsg5OsgJKofZKleo+geI6cdIuZb4qVaomOdnSZd3WaeXiae3qcfXycgIGghYalh4qpiI2qiZCqipStipmwipuviJquhZqthJmqgZimf5ejepWgdZKacJKUenuZe3yafX6cf4CegYKehYaiiounjJCrjZOrjJetjpuuj56xj6CyjaCviqCuiKCshJ+qgZ6mfpujepmedJeZfH2ZfX+Yf4GagYOcg4WehYqgio+ljZOpj5esj5qskZ6vkaOxkaSzjqSxjKSwiaSthqOrg6KngJ+ke52fdZybe3+YfIGXfoOZgIWbgoedhoufi5CkjpWokpqtkp6ulKGxk6Wxk6a0kaeyj6exi6atiKWrhaSpgKGme56gdp6de4CTfYKVfoOWgIaWgoiYhYycipGhjZejlJ2slKCsk6Sulaexk6qykquwjqqujKmtiKeqhKaogKSke6KhdqCccXmEc3uGdX2Id4CJeoOMf4iRhI2Wh5KYiZaei5qfjaCkj6SnjaeoiqeliKWjhKShfqGdeJ+adJuWcJmTa5iRcXp/cXyAdX6DdoGFeoOIfomLg46ShZOUiZibiZubjKGijaajjqiliqmjh6ahhaWgfaKbeKCYc5yUb5qRa5mPb3p8bnx9c36Ac4GCeIOFe4mJgY+QhJSTh5mZiZ2bjKKgjKeijKmkiqmhh6ihg6affqOceKCYc5yUbZuRapqOa3p3bHx5b357cYF+doWCeYmGf4+MgZSQhpuWiJ+ZiqOdjaihi6ugiaqfhamdgqidfKSbeKKYcp2UbZuQapqOaXpyaX10bX52boJ5dIV9d4uCfZGIgJWMhp2ThqCViKaaiqqdi62fiKyehKqbgKmZfKSZeKKWc56UbJyOZ5qLZHptZnxvaX9ybIJ1cYV5dYt+e5GEfpaIhJ+QhqKTh6iXiauaia6ch66bg62ZgKuYfKaYeKSVcZ+SbJyMZ5qLYntmZH1oZ4BraoNub4Zyc4x3epOAfJeEg6CMhKSPhqmTiK6XhrCahLCZgq6Xf6yXe6eWdqWTcaCQap2KZpuJ";

    fn b64(s: &str) -> Vec<u8> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        STANDARD.decode(s).unwrap()
    }

    fn rgb(bytes: &[u8]) -> Vec<u8> {
        let image = super::super::decode::decode(super::super::decode::Kind::Jpeg, bytes).unwrap();
        assert_eq!((image.width(), image.height()), (21, 23));
        image
            .data()
            .chunks(4)
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect()
    }

    #[test]
    fn complete_progression_matches_baseline_coefficients() {
        // 完整渐进序列与同质量基线编码的量化系数相同，解码结果必须逐字节相同（含重启间隔）。
        let base = rgb(&b64(BASE));
        assert_eq!(rgb(&b64(PROG)), base);
        assert_eq!(rgb(&b64(PROG_RST)), base);
    }

    #[test]
    fn incomplete_ac_uses_block_smoothing() {
        assert_eq!(rgb(&b64(PARTIAL)), b64(PARTIAL_RGB));
    }

    #[test]
    fn dc_only_interpolates_dc_and_low_ac() {
        assert_eq!(rgb(&b64(DC_ONLY)), b64(DC_ONLY_RGB));
    }
}
