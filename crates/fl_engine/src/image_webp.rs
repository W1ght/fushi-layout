//! WebP 解码（纯 Rust、无 unsafe），逐位对应 Chromium `WEBPImageDecoder` 所用 libwebp
//! （commit 68dd1c3040d500f56fe7ffb754b1813fb64b5887）的默认解码路径。下列 libwebp 文件的移植以 BSD-3-Clause
//! 使用（Copyright (c) 2010, Google Inc.），全文见 `crates/fl_engine/LICENSE-LIBWEBP`，登记在仓库根 THIRD_PARTY_NOTICES。
//!
//! - 容器：RIFF 内的 `VP8 `（简单有损）、`VP8L`（无损）与 `VP8X`（扩展：ALPH + VP8、VP8L、
//!   ANIM / ANMF 动画），块的切分与合法性按 libwebp demux（src/demux/demux.c 的 StoreFrame、
//!   ParseVP8XChunks、IsValidExtendedFormat）判定；ICCP / EXIF / XMP 与未知块跳过。
//! - 有损 VP8：src/dec/vp8_dec.c、tree_dec.c、quant_dec.c、frame_dec.c 与 src/dsp/dec.c：
//!   布尔解码、分段与量化、帧内预测、系数、逆 WHT / 逆 DCT、简单与常规环路滤波。
//!   Chrome 用 `WebPINewDecoder(NULL options)`：不旁路滤波、不抖动、开 fancy upsampling。
//! - YUV→RGB：src/dsp/upsampling.c 的 fancy upsampling（9/3/3/1 加权）与 src/dsp/yuv.h 的
//!   14 位定点 `VP8YUVToR/G/B`。
//! - 无损 VP8L：src/dec/vp8l_dec.c、src/utils/huffman_utils.c 与 src/dsp/lossless.c。
//! - ALPH：src/dec/alpha_dec.c 与 src/dsp/filters.c 的反滤波。
//! - 输出：Chrome `RGBOutputMode()` 在容器带 ALPHA_FLAG 时选 `MODE_bgrA`（预乘），否则
//!   `MODE_BGRA`；预乘按 src/dsp/alpha_processing.c 的 `ApplyAlphaMultiply`
//!   （`x * a * 32897 >> 23`，即 ⌊x·a/255⌋）。无 ALPHA_FLAG 且帧覆盖整个画布时 Chrome 把帧标成
//!   不透明（`SetHasAlpha(false)`），这里同样把 alpha 置 255。
//! - 动画只取首帧：画布初始全透明（Chrome 不用 ANIM 背景色），首帧按 ANMF 偏移（×2）直接写入。

use tiny_skia::Pixmap;

/// 只读头部：RIFF/WEBP 容器里 VP8 / VP8L / VP8X 的画布尺寸。
pub(crate) fn size(bytes: &[u8]) -> Result<(u32, u32), String> {
    let c = parse_container(bytes)?;
    check(c.canvas_width, c.canvas_height)?;
    Ok((c.canvas_width, c.canvas_height))
}

/// 解码为 tiny-skia Pixmap（预乘 RGBA）。动画 WebP 只取第一帧（ANMF 首帧，按 libwebp demux/Chrome 首帧语义合成到画布）。
pub(crate) fn decode(bytes: &[u8]) -> Result<Pixmap, String> {
    let c = parse_container(bytes)?;
    check(c.canvas_width, c.canvas_height)?;
    let f = &c.first;
    let rgba = decode_frame(f, c.alpha_flag)?;
    let canvas_w = c.canvas_width as usize;
    let frame_w = f.width as usize;
    let covers = f.x_offset == 0
        && f.y_offset == 0
        && f.width == c.canvas_width
        && f.height == c.canvas_height;
    let mut out = Pixmap::new(c.canvas_width, c.canvas_height).ok_or("创建图片画布失败")?;
    let dst = out.data_mut();
    // 无 ALPHA_FLAG 时帧按 MODE_BGRA（非预乘）输出，且原样写进预乘画布：Blink
    // `WEBPImageDecoder::DecodeSingleFrame` 把 libwebp 输出缓冲直接指向 kPremul 的 ImageFrame，
    // 帧未覆盖画布时 `frame_background_has_alpha_` 为真、不改写 alpha。这里逐字节保持一致。
    for (row_index, row) in rgba.chunks_exact(frame_w * 4).enumerate() {
        let start = ((f.y_offset as usize + row_index) * canvas_w + f.x_offset as usize) * 4;
        dst[start..start + frame_w * 4].copy_from_slice(row);
    }
    if !c.alpha_flag && covers {
        // Chrome：`SetHasAlpha((format_flags & ALPHA_FLAG) || frame_background_has_alpha)` 为假时整帧不透明。
        for px in dst.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }
    Ok(out)
}

fn check(w: u32, h: u32) -> Result<(), String> {
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > crate::images::MAX_PIXELS {
        return Err("无效或过大的图片尺寸".into());
    }
    Ok(())
}

// ───────────────────────── 容器（libwebp demux）─────────────────────────

const CHUNK_HEADER_SIZE: usize = 8;
/// Chrome `kWebpHeaderSize`：RIFF 头 12 字节 + 首块头 8 字节，不足即失败。
const MIN_FILE_SIZE: usize = 20;
const MAX_CHUNK_PAYLOAD: u32 = u32::MAX - 8 - 1;
const ALPHA_FLAG: u8 = 0x10;
const ANIMATION_FLAG: u8 = 0x02;
/// ALPHA | ANIMATION | ICCP | EXIF | XMP，其余位必须为 0（IsValidExtendedFormat）。
const ALL_VALID_FLAGS: u8 = 0x3e;
/// MAX_IMAGE_AREA：宽 × 高必须小于 2^32。
const MAX_IMAGE_AREA: u64 = 1 << 32;

/// 首帧：位置、位流尺寸与位流数据。
struct Frame<'a> {
    x_offset: u32,
    y_offset: u32,
    width: u32,
    height: u32,
    /// ALPH 块载荷（不含填充字节）。
    alpha: Option<&'a [u8]>,
    /// VP8 / VP8L 块载荷（含填充字节：Chrome 把整段 fragment 交给 WebPIDecode，最后一个分区读得到它）。
    image: &'a [u8],
    lossless: bool,
}

struct Container<'a> {
    canvas_width: u32,
    canvas_height: u32,
    /// 决定 Chrome 输出模式（预乘与否）的 ALPHA_FLAG。
    alpha_flag: bool,
    first: Frame<'a>,
}

struct ChunkRef {
    tag: [u8; 4],
    payload: usize,
    size: usize,
    next: usize,
}

struct Features {
    width: u32,
    height: u32,
    has_alpha: bool,
}

/// StoreFrame 收集到的块：首个 ALPH 与首个 VP8 / VP8L。
struct Stored<'a> {
    alpha: Option<&'a [u8]>,
    image: Option<(&'a [u8], bool)>,
    features: Option<Features>,
    /// ALPH 出现在图像块之后（扩展格式判为非法）。
    alpha_after_image: bool,
    end: usize,
}

fn le24(b: &[u8], at: usize) -> u32 {
    u32::from(b[at]) | (u32::from(b[at + 1]) << 8) | (u32::from(b[at + 2]) << 16)
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn chunk_at(buf: &[u8], pos: usize) -> Result<ChunkRef, String> {
    if buf.len() < pos + CHUNK_HEADER_SIZE {
        return Err("WebP 块头不完整".into());
    }
    let raw = le32(buf, pos + 4);
    if raw > MAX_CHUNK_PAYLOAD {
        return Err("WebP 块尺寸非法".into());
    }
    let size = raw as usize;
    let padded = size + (size & 1);
    let payload = pos + CHUNK_HEADER_SIZE;
    if buf.len() - payload < padded {
        return Err("WebP 块越过 RIFF 末尾".into());
    }
    let mut tag = [0u8; 4];
    tag.copy_from_slice(&buf[pos..pos + 4]);
    Ok(ChunkRef {
        tag,
        payload,
        size,
        next: payload + padded,
    })
}

/// VP8GetInfo：关键帧、可显示、profile ≤ 3、分区 0 长度小于块长、宽高非零。
fn vp8_features(p: &[u8]) -> Option<Features> {
    if p.len() < 10 || p[3..6] != [0x9d, 0x01, 0x2a] {
        return None;
    }
    let bits = u32::from(p[0]) | (u32::from(p[1]) << 8) | (u32::from(p[2]) << 16);
    if bits & 1 != 0 || ((bits >> 1) & 7) > 3 || (bits >> 4) & 1 == 0 {
        return None;
    }
    if (bits >> 5) as usize >= p.len() {
        return None;
    }
    let width = ((u32::from(p[7]) << 8) | u32::from(p[6])) & 0x3fff;
    let height = ((u32::from(p[9]) << 8) | u32::from(p[8])) & 0x3fff;
    if width == 0 || height == 0 {
        return None;
    }
    Some(Features {
        width,
        height,
        has_alpha: false,
    })
}

/// VP8LGetInfo：签名 0x2f、版本 0，14 位宽高减一与 alpha 位。
fn vp8l_features(p: &[u8]) -> Option<Features> {
    if p.len() < 5 || p[0] != 0x2f || (p[4] >> 5) != 0 {
        return None;
    }
    let v = u64::from(le32(p, 0)) | (u64::from(p[4]) << 32);
    Some(Features {
        width: ((v >> 8) & 0x3fff) as u32 + 1,
        height: ((v >> 22) & 0x3fff) as u32 + 1,
        has_alpha: (v >> 36) & 1 == 1,
    })
}

/// demux StoreFrame：从 `start` 起收 ALPH（首个）与首个 VP8 / VP8L，遇到其它块即停。
fn store_frame(buf: &[u8], start: usize) -> Result<Stored<'_>, String> {
    if buf.len() < start + CHUNK_HEADER_SIZE {
        return Err("WebP 帧数据不完整".into());
    }
    let mut s = Stored {
        alpha: None,
        image: None,
        features: None,
        alpha_after_image: false,
        end: start,
    };
    let mut pos = start;
    loop {
        let c = chunk_at(buf, pos)?;
        match &c.tag {
            b"ALPH" => {
                if s.alpha.is_some() {
                    break;
                }
                s.alpha_after_image = s.image.is_some();
                s.alpha = Some(&buf[c.payload..c.payload + c.size]);
            }
            b"VP8 " | b"VP8L" => {
                let lossless = c.tag == *b"VP8L";
                if lossless && s.alpha.is_some() {
                    return Err("VP8L 不能与 ALPH 块同用".into());
                }
                if s.image.is_some() {
                    break;
                }
                let unpadded = &buf[c.payload..c.payload + c.size];
                let features = if lossless {
                    vp8l_features(unpadded)
                } else {
                    vp8_features(unpadded)
                };
                s.features = Some(features.ok_or("WebP 位流头非法")?);
                s.image = Some((&buf[c.payload..c.next], lossless));
            }
            _ => break,
        }
        pos = c.next;
        if pos == buf.len() {
            break;
        }
        if buf.len() - pos < CHUNK_HEADER_SIZE {
            return Err("WebP 块头不完整".into());
        }
    }
    s.end = pos;
    Ok(s)
}

fn parse_container(bytes: &[u8]) -> Result<Container<'_>, String> {
    if bytes.len() < MIN_FILE_SIZE || bytes[..4] != *b"RIFF" || bytes[8..12] != *b"WEBP" {
        return Err("不是 WebP 文件".into());
    }
    let riff_size = le32(bytes, 4);
    if (riff_size as usize) < CHUNK_HEADER_SIZE || riff_size > MAX_CHUNK_PAYLOAD {
        return Err("WebP RIFF 尺寸非法".into());
    }
    let riff_end = riff_size as usize + CHUNK_HEADER_SIZE;
    if riff_end > bytes.len() {
        // 数据不足 RIFF 声明的长度：demux 停在 PARSING 状态，Chrome 按截断文件失败。
        return Err("WebP 文件被截断".into());
    }
    let buf = &bytes[..riff_end];
    if buf.len() < MIN_FILE_SIZE {
        return Err("WebP 文件被截断".into());
    }
    match &buf[12..16] {
        b"VP8X" => parse_extended(buf),
        b"VP8 " | b"VP8L" => parse_simple(buf),
        _ => Err("WebP 首块类型非法".into()),
    }
}

/// 简单格式（首块即 VP8 / VP8L）：画布即帧尺寸；没有 ALPHA_FLAG，ParseSingleImage 会丢掉 ALPH
/// 并清零 has_alpha，否则 has_alpha 取 VP8L 头的 alpha 位。
fn parse_simple(buf: &[u8]) -> Result<Container<'_>, String> {
    let s = store_frame(buf, 12)?;
    let (Some((image, lossless)), Some(f)) = (s.image, s.features) else {
        return Err("WebP 缺少图像块".into());
    };
    let has_alpha = s.alpha.is_none() && f.has_alpha;
    Ok(Container {
        canvas_width: f.width,
        canvas_height: f.height,
        alpha_flag: has_alpha,
        first: Frame {
            x_offset: 0,
            y_offset: 0,
            width: f.width,
            height: f.height,
            alpha: None,
            image,
            lossless,
        },
    })
}

/// 把 StoreFrame 结果转成帧；`keep_alpha` 为假时 ALPH 被丢弃（静态图无 ALPHA_FLAG）。
fn frame_from(s: Stored<'_>, x: u32, y: u32, keep_alpha: bool) -> Result<Frame<'_>, String> {
    let (Some((image, lossless)), Some(f)) = (s.image, s.features) else {
        return Err("WebP 帧缺少图像块".into());
    };
    if keep_alpha && s.alpha_after_image {
        return Err("WebP 的 ALPH 块必须在图像块之前".into());
    }
    Ok(Frame {
        x_offset: x,
        y_offset: y,
        width: f.width,
        height: f.height,
        alpha: if keep_alpha { s.alpha } else { None },
        image,
        lossless,
    })
}

fn parse_extended(buf: &[u8]) -> Result<Container<'_>, String> {
    let vp8x = chunk_at(buf, 12)?;
    if vp8x.size < 10 {
        return Err("VP8X 块过短".into());
    }
    let p = vp8x.payload;
    let flags = buf[p];
    let canvas_width = 1 + le24(buf, p + 4);
    let canvas_height = 1 + le24(buf, p + 7);
    if u64::from(canvas_width) * u64::from(canvas_height) >= MAX_IMAGE_AREA {
        return Err("WebP 画布过大".into());
    }
    if flags & !ALL_VALID_FLAGS != 0 {
        return Err("VP8X 标志位非法".into());
    }
    let is_animation = flags & ANIMATION_FLAG != 0;
    let alpha_flag = flags & ALPHA_FLAG != 0;
    let mut pos = vp8x.next;
    if buf.len() < pos + CHUNK_HEADER_SIZE {
        return Err("VP8X 之后缺少数据块".into());
    }
    let mut anim_seen = false;
    let mut single: Option<Frame<'_>> = None;
    let mut first_anim: Option<Frame<'_>> = None;
    loop {
        let c = chunk_at(buf, pos)?;
        match &c.tag {
            b"VP8X" => return Err("重复的 VP8X 块".into()),
            b"ALPH" | b"VP8 " | b"VP8L" => {
                // 动画文件的图像只能在 ANMF 里；静态图只允许一幅。
                if anim_seen || is_animation || single.is_some() {
                    return Err("WebP 图像块位置非法".into());
                }
                let s = store_frame(buf, pos)?;
                pos = s.end;
                let frame = frame_from(s, 0, 0, alpha_flag)?;
                if frame.width != canvas_width || frame.height != canvas_height {
                    return Err("WebP 图像尺寸与画布不符".into());
                }
                single = Some(frame);
            }
            b"ANIM" => {
                if c.next - c.payload < 6 {
                    return Err("ANIM 块过短".into());
                }
                anim_seen = true;
                pos = c.next;
            }
            b"ANMF" => {
                if !anim_seen {
                    return Err("ANMF 前缺少 ANIM 块".into());
                }
                let padded = c.next - c.payload;
                if padded < 16 {
                    return Err("ANMF 块过短".into());
                }
                let h = c.payload;
                let x = 2 * le24(buf, h);
                let y = 2 * le24(buf, h + 3);
                let w = 1 + le24(buf, h + 6);
                let hh = 1 + le24(buf, h + 9);
                if u64::from(w) * u64::from(hh) >= MAX_IMAGE_AREA {
                    return Err("ANMF 帧过大".into());
                }
                let start = h + 16;
                let s = store_frame(buf, start)?;
                if s.end - start > padded - 16 {
                    return Err("ANMF 子块越界".into());
                }
                pos = s.end;
                // ParseAnimationFrame：没收到任何块的帧不计入；动画标志未置时帧被丢弃。
                if is_animation && (s.image.is_some() || s.alpha.is_some()) {
                    let frame = frame_from(s, x, y, true)?;
                    if u64::from(frame.x_offset) + u64::from(frame.width) > u64::from(canvas_width)
                        || u64::from(frame.y_offset) + u64::from(frame.height)
                            > u64::from(canvas_height)
                    {
                        return Err("ANMF 帧越出画布".into());
                    }
                    if first_anim.is_none() {
                        first_anim = Some(frame);
                    }
                }
            }
            _ => pos = c.next,
        }
        if pos == buf.len() {
            break;
        }
        if buf.len() - pos < CHUNK_HEADER_SIZE {
            return Err("WebP 块头不完整".into());
        }
    }
    let first = if is_animation { first_anim } else { single };
    let first = first.ok_or("WebP 没有可解码的帧")?;
    Ok(Container {
        canvas_width,
        canvas_height,
        alpha_flag,
        first,
    })
}

// ───────────────────────── 帧输出 ─────────────────────────

/// 解出帧的 RGBA；`premultiply` 对应 Chrome 的 `MODE_bgrA`（预乘）与 `MODE_BGRA`。
fn decode_frame(f: &Frame<'_>, premultiply: bool) -> Result<Vec<u8>, String> {
    let (w, h) = (f.width as usize, f.height as usize);
    let mut rgba = if f.lossless {
        let (lw, lh, argb) = decode_vp8l(f.image)?;
        if lw != w || lh != h {
            return Err("VP8L 尺寸与容器不符".into());
        }
        let mut out = Vec::with_capacity(w * h * 4);
        for p in argb {
            out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8, (p >> 24) as u8]);
        }
        out
    } else {
        let planes = decode_vp8(f.image)?;
        if planes.width != w || planes.height != h {
            return Err("VP8 尺寸与容器不符".into());
        }
        let alpha = match f.alpha {
            Some(a) => Some(decode_alpha(a, w, h)?),
            None => None,
        };
        yuv_to_rgba(&planes, alpha.as_deref())
    };
    if premultiply {
        premultiply_rgba(&mut rgba);
    }
    Ok(rgba)
}

/// libwebp `ApplyAlphaMultiply`：`MULTIPLIER(a) = a * 32897`，`PREMULTIPLY(x, m) = x * m >> 23`，
/// 与 ⌊x·a/255⌋ 逐位相同（SSE2 版本用 `0x8081` 的 mulhi，结果一致）；alpha 为 255 的像素不动。
fn premultiply_rgba(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = u32::from(px[3]);
        if a != 255 {
            let m = a * 32897;
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * m) >> 23) as u8;
            }
        }
    }
}

// ───────────────────────── VP8 布尔解码器（bit_reader_utils / bit_reader_inl_utils）─────────────────────────

/// libwebp `VP8BitReader`：`range` 存「真实区间 − 1」，`bits` 为 `value` 中尚未消费的位数减 8。
/// 这里逐字节装载，与 libwebp 一次装 56 位的结果逐位相同（包括读到末尾补一个 0 字节并置 eof）。
struct BoolReader<'a> {
    buf: &'a [u8],
    pos: usize,
    value: u64,
    range: u32,
    bits: i32,
    eof: bool,
}

impl<'a> BoolReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        let mut br = BoolReader {
            buf,
            pos: 0,
            value: 0,
            range: 255 - 1,
            bits: -8,
            eof: false,
        };
        br.load_new_bytes();
        br
    }

    /// VP8LoadNewBytes / VP8LoadFinalBytes。
    fn load_new_bytes(&mut self) {
        if self.pos < self.buf.len() {
            self.bits += 8;
            self.value = u64::from(self.buf[self.pos]) | (self.value << 8);
            self.pos += 1;
        } else if !self.eof {
            self.value <<= 8;
            self.bits += 8;
            self.eof = true;
        } else {
            self.bits = 0;
        }
    }

    /// VP8GetBit。
    fn get_bit(&mut self, prob: u8) -> u32 {
        let mut range = self.range;
        if self.bits < 0 {
            self.load_new_bytes();
        }
        let pos = self.bits as u32;
        let split = (range * u32::from(prob)) >> 8;
        let value = (self.value >> pos) as u32;
        let bit = value > split;
        if bit {
            range -= split;
            self.value -= u64::from(split + 1) << pos;
        } else {
            range = split + 1;
        }
        let shift = 7 ^ (31 - range.leading_zeros());
        range <<= shift;
        self.bits -= shift as i32;
        self.range = range - 1;
        u32::from(bit)
    }

    /// VP8GetSigned：概率 0x80 的符号位，返回 ±v。
    fn get_signed(&mut self, v: i32) -> i32 {
        if self.bits < 0 {
            self.load_new_bytes();
        }
        let pos = self.bits as u32;
        let split = self.range >> 1;
        let value = (self.value >> pos) as u32;
        let mask = (split.wrapping_sub(value) as i32) >> 31;
        self.bits -= 1;
        self.range = self.range.wrapping_add(mask as u32) | 1;
        self.value -= u64::from((split + 1) & (mask as u32)) << pos;
        (v ^ mask) - mask
    }

    /// VP8GetValue：高位在前。
    fn get_value(&mut self, bits: u32) -> u32 {
        let mut v = 0;
        for i in (0..bits).rev() {
            v |= self.get_bit(0x80) << i;
        }
        v
    }

    /// VP8GetSignedValue：先取绝对值，再取符号位。
    fn get_signed_value(&mut self, bits: u32) -> i32 {
        let value = self.get_value(bits) as i32;
        if self.get_value(1) == 1 {
            -value
        } else {
            value
        }
    }
}

// ───────────────────────── VP8 表（tree_dec.c / quant_dec.c / vp8_dec.c）─────────────────────────

const NUM_BANDS: usize = 8;
const NUM_CTX: usize = 3;
const NUM_PROBAS: usize = 11;
const PROBA_LEN: usize = 4 * NUM_BANDS * NUM_CTX * NUM_PROBAS;

/// CoeffsProba0：系数默认概率 `[类型 4][band 8][上下文 3][节点 11]`，扁平为 `((t·8 + b)·3 + c)·11 + p`。
const COEFFS_PROBA0: [u8; 1056] = [
    128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128,
    128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 253, 136, 254, 255, 228,
    219, 128, 128, 128, 128, 128, 189, 129, 242, 255, 227, 213, 255, 219, 128, 128, 128, 106, 126,
    227, 252, 214, 209, 255, 255, 128, 128, 128, 1, 98, 248, 255, 236, 226, 255, 255, 128, 128,
    128, 181, 133, 238, 254, 221, 234, 255, 154, 128, 128, 128, 78, 134, 202, 247, 198, 180, 255,
    219, 128, 128, 128, 1, 185, 249, 255, 243, 255, 128, 128, 128, 128, 128, 184, 150, 247, 255,
    236, 224, 128, 128, 128, 128, 128, 77, 110, 216, 255, 236, 230, 128, 128, 128, 128, 128, 1,
    101, 251, 255, 241, 255, 128, 128, 128, 128, 128, 170, 139, 241, 252, 236, 209, 255, 255, 128,
    128, 128, 37, 116, 196, 243, 228, 255, 255, 255, 128, 128, 128, 1, 204, 254, 255, 245, 255,
    128, 128, 128, 128, 128, 207, 160, 250, 255, 238, 128, 128, 128, 128, 128, 128, 102, 103, 231,
    255, 211, 171, 128, 128, 128, 128, 128, 1, 152, 252, 255, 240, 255, 128, 128, 128, 128, 128,
    177, 135, 243, 255, 234, 225, 128, 128, 128, 128, 128, 80, 129, 211, 255, 194, 224, 128, 128,
    128, 128, 128, 1, 1, 255, 128, 128, 128, 128, 128, 128, 128, 128, 246, 1, 255, 128, 128, 128,
    128, 128, 128, 128, 128, 255, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 198, 35, 237,
    223, 193, 187, 162, 160, 145, 155, 62, 131, 45, 198, 221, 172, 176, 220, 157, 252, 221, 1, 68,
    47, 146, 208, 149, 167, 221, 162, 255, 223, 128, 1, 149, 241, 255, 221, 224, 255, 255, 128,
    128, 128, 184, 141, 234, 253, 222, 220, 255, 199, 128, 128, 128, 81, 99, 181, 242, 176, 190,
    249, 202, 255, 255, 128, 1, 129, 232, 253, 214, 197, 242, 196, 255, 255, 128, 99, 121, 210,
    250, 201, 198, 255, 202, 128, 128, 128, 23, 91, 163, 242, 170, 187, 247, 210, 255, 255, 128, 1,
    200, 246, 255, 234, 255, 128, 128, 128, 128, 128, 109, 178, 241, 255, 231, 245, 255, 255, 128,
    128, 128, 44, 130, 201, 253, 205, 192, 255, 255, 128, 128, 128, 1, 132, 239, 251, 219, 209,
    255, 165, 128, 128, 128, 94, 136, 225, 251, 218, 190, 255, 255, 128, 128, 128, 22, 100, 174,
    245, 186, 161, 255, 199, 128, 128, 128, 1, 182, 249, 255, 232, 235, 128, 128, 128, 128, 128,
    124, 143, 241, 255, 227, 234, 128, 128, 128, 128, 128, 35, 77, 181, 251, 193, 211, 255, 205,
    128, 128, 128, 1, 157, 247, 255, 236, 231, 255, 255, 128, 128, 128, 121, 141, 235, 255, 225,
    227, 255, 255, 128, 128, 128, 45, 99, 188, 251, 195, 217, 255, 224, 128, 128, 128, 1, 1, 251,
    255, 213, 255, 128, 128, 128, 128, 128, 203, 1, 248, 255, 255, 128, 128, 128, 128, 128, 128,
    137, 1, 177, 255, 224, 255, 128, 128, 128, 128, 128, 253, 9, 248, 251, 207, 208, 255, 192, 128,
    128, 128, 175, 13, 224, 243, 193, 185, 249, 198, 255, 255, 128, 73, 17, 171, 221, 161, 179,
    236, 167, 255, 234, 128, 1, 95, 247, 253, 212, 183, 255, 255, 128, 128, 128, 239, 90, 244, 250,
    211, 209, 255, 255, 128, 128, 128, 155, 77, 195, 248, 188, 195, 255, 255, 128, 128, 128, 1, 24,
    239, 251, 218, 219, 255, 205, 128, 128, 128, 201, 51, 219, 255, 196, 186, 128, 128, 128, 128,
    128, 69, 46, 190, 239, 201, 218, 255, 228, 128, 128, 128, 1, 191, 251, 255, 255, 128, 128, 128,
    128, 128, 128, 223, 165, 249, 255, 213, 255, 128, 128, 128, 128, 128, 141, 124, 248, 255, 255,
    128, 128, 128, 128, 128, 128, 1, 16, 248, 255, 255, 128, 128, 128, 128, 128, 128, 190, 36, 230,
    255, 236, 255, 128, 128, 128, 128, 128, 149, 1, 255, 128, 128, 128, 128, 128, 128, 128, 128, 1,
    226, 255, 128, 128, 128, 128, 128, 128, 128, 128, 247, 192, 255, 128, 128, 128, 128, 128, 128,
    128, 128, 240, 128, 255, 128, 128, 128, 128, 128, 128, 128, 128, 1, 134, 252, 255, 255, 128,
    128, 128, 128, 128, 128, 213, 62, 250, 255, 255, 128, 128, 128, 128, 128, 128, 55, 93, 255,
    128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128,
    128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128,
    128, 128, 128, 202, 24, 213, 235, 186, 191, 220, 160, 240, 175, 255, 126, 38, 182, 232, 169,
    184, 228, 174, 255, 187, 128, 61, 46, 138, 219, 151, 178, 240, 170, 255, 216, 128, 1, 112, 230,
    250, 199, 191, 247, 159, 255, 255, 128, 166, 109, 228, 252, 211, 215, 255, 174, 128, 128, 128,
    39, 77, 162, 232, 172, 180, 245, 178, 255, 255, 128, 1, 52, 220, 246, 198, 199, 249, 220, 255,
    255, 128, 124, 74, 191, 243, 183, 193, 250, 221, 255, 255, 128, 24, 71, 130, 219, 154, 170,
    243, 182, 255, 255, 128, 1, 182, 225, 249, 219, 240, 255, 224, 128, 128, 128, 149, 150, 226,
    252, 216, 205, 255, 171, 128, 128, 128, 28, 108, 170, 242, 183, 194, 254, 223, 255, 255, 128,
    1, 81, 230, 252, 204, 203, 255, 192, 128, 128, 128, 123, 102, 209, 247, 188, 196, 255, 233,
    128, 128, 128, 20, 95, 153, 243, 164, 173, 255, 203, 128, 128, 128, 1, 222, 248, 255, 216, 213,
    128, 128, 128, 128, 128, 168, 175, 246, 252, 235, 205, 255, 255, 128, 128, 128, 47, 116, 215,
    255, 211, 212, 255, 255, 128, 128, 128, 1, 121, 236, 253, 212, 214, 255, 255, 128, 128, 128,
    141, 84, 213, 252, 201, 202, 255, 219, 128, 128, 128, 42, 80, 160, 240, 162, 185, 255, 205,
    128, 128, 128, 1, 1, 255, 128, 128, 128, 128, 128, 128, 128, 128, 244, 1, 255, 128, 128, 128,
    128, 128, 128, 128, 128, 238, 1, 255, 128, 128, 128, 128, 128, 128, 128, 128,
];
/// CoeffsUpdateProba：逐项「是否更新」的概率，布局同上。
const COEFFS_UPDATE_PROBA: [u8; 1056] = [
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 176, 246, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 223, 241, 252, 255, 255, 255, 255, 255, 255, 255, 255, 249, 253,
    253, 255, 255, 255, 255, 255, 255, 255, 255, 255, 244, 252, 255, 255, 255, 255, 255, 255, 255,
    255, 234, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255, 253, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 246, 254, 255, 255, 255, 255, 255, 255, 255, 255, 239, 253, 254, 255,
    255, 255, 255, 255, 255, 255, 255, 254, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    248, 254, 255, 255, 255, 255, 255, 255, 255, 255, 251, 255, 254, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 253, 254, 255, 255, 255,
    255, 255, 255, 255, 255, 251, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255, 254, 255, 254,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 254, 253, 255, 254, 255, 255, 255, 255, 255, 255,
    250, 255, 254, 255, 254, 255, 255, 255, 255, 255, 255, 254, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 217, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 225, 252, 241, 253, 255, 255, 254, 255, 255, 255,
    255, 234, 250, 241, 250, 253, 255, 253, 254, 255, 255, 255, 255, 254, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 223, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255, 238, 253, 254, 254,
    255, 255, 255, 255, 255, 255, 255, 255, 248, 254, 255, 255, 255, 255, 255, 255, 255, 255, 249,
    254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 253, 255, 255, 255, 255, 255, 255, 255, 255, 255, 247, 254, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 253, 254,
    255, 255, 255, 255, 255, 255, 255, 255, 252, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 254, 254, 255, 255, 255, 255, 255,
    255, 255, 255, 253, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 254, 253, 255, 255, 255, 255, 255, 255, 255, 255, 250, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 186, 251, 250, 255,
    255, 255, 255, 255, 255, 255, 255, 234, 251, 244, 254, 255, 255, 255, 255, 255, 255, 255, 251,
    251, 243, 253, 254, 255, 254, 255, 255, 255, 255, 255, 253, 254, 255, 255, 255, 255, 255, 255,
    255, 255, 236, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255, 251, 253, 253, 254, 254, 255,
    255, 255, 255, 255, 255, 255, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255, 254, 254, 254,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 254, 254, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 248, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 250, 254, 252, 254, 255, 255, 255, 255, 255, 255, 255, 248, 254, 249,
    253, 255, 255, 255, 255, 255, 255, 255, 255, 253, 253, 255, 255, 255, 255, 255, 255, 255, 255,
    246, 253, 253, 255, 255, 255, 255, 255, 255, 255, 255, 252, 254, 251, 254, 254, 255, 255, 255,
    255, 255, 255, 255, 254, 252, 255, 255, 255, 255, 255, 255, 255, 255, 248, 254, 253, 255, 255,
    255, 255, 255, 255, 255, 255, 253, 255, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255, 251,
    254, 255, 255, 255, 255, 255, 255, 255, 255, 245, 251, 254, 255, 255, 255, 255, 255, 255, 255,
    255, 253, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 251, 253, 255, 255, 255, 255,
    255, 255, 255, 255, 252, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 254, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 252, 255, 255, 255, 255, 255, 255, 255, 255, 255, 249,
    255, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 254, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 253, 255, 255, 255, 255, 255, 255, 255, 255, 250, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
];
/// kBModesProba：4x4 模式概率 `[上方模式 10][左侧模式 10][9]`，扁平为 `(top·10 + left)·9 + k`。
const BMODES_PROBA: [u8; 900] = [
    231, 120, 48, 89, 115, 113, 120, 152, 112, 152, 179, 64, 126, 170, 118, 46, 70, 95, 175, 69,
    143, 80, 85, 82, 72, 155, 103, 56, 58, 10, 171, 218, 189, 17, 13, 152, 114, 26, 17, 163, 44,
    195, 21, 10, 173, 121, 24, 80, 195, 26, 62, 44, 64, 85, 144, 71, 10, 38, 171, 213, 144, 34, 26,
    170, 46, 55, 19, 136, 160, 33, 206, 71, 63, 20, 8, 114, 114, 208, 12, 9, 226, 81, 40, 11, 96,
    182, 84, 29, 16, 36, 134, 183, 89, 137, 98, 101, 106, 165, 148, 72, 187, 100, 130, 157, 111,
    32, 75, 80, 66, 102, 167, 99, 74, 62, 40, 234, 128, 41, 53, 9, 178, 241, 141, 26, 8, 107, 74,
    43, 26, 146, 73, 166, 49, 23, 157, 65, 38, 105, 160, 51, 52, 31, 115, 128, 104, 79, 12, 27,
    217, 255, 87, 17, 7, 87, 68, 71, 44, 114, 51, 15, 186, 23, 47, 41, 14, 110, 182, 183, 21, 17,
    194, 66, 45, 25, 102, 197, 189, 23, 18, 22, 88, 88, 147, 150, 42, 46, 45, 196, 205, 43, 97,
    183, 117, 85, 38, 35, 179, 61, 39, 53, 200, 87, 26, 21, 43, 232, 171, 56, 34, 51, 104, 114,
    102, 29, 93, 77, 39, 28, 85, 171, 58, 165, 90, 98, 64, 34, 22, 116, 206, 23, 34, 43, 166, 73,
    107, 54, 32, 26, 51, 1, 81, 43, 31, 68, 25, 106, 22, 64, 171, 36, 225, 114, 34, 19, 21, 102,
    132, 188, 16, 76, 124, 62, 18, 78, 95, 85, 57, 50, 48, 51, 193, 101, 35, 159, 215, 111, 89, 46,
    111, 60, 148, 31, 172, 219, 228, 21, 18, 111, 112, 113, 77, 85, 179, 255, 38, 120, 114, 40, 42,
    1, 196, 245, 209, 10, 25, 109, 88, 43, 29, 140, 166, 213, 37, 43, 154, 61, 63, 30, 155, 67, 45,
    68, 1, 209, 100, 80, 8, 43, 154, 1, 51, 26, 71, 142, 78, 78, 16, 255, 128, 34, 197, 171, 41,
    40, 5, 102, 211, 183, 4, 1, 221, 51, 50, 17, 168, 209, 192, 23, 25, 82, 138, 31, 36, 171, 27,
    166, 38, 44, 229, 67, 87, 58, 169, 82, 115, 26, 59, 179, 63, 59, 90, 180, 59, 166, 93, 73, 154,
    40, 40, 21, 116, 143, 209, 34, 39, 175, 47, 15, 16, 183, 34, 223, 49, 45, 183, 46, 17, 33, 183,
    6, 98, 15, 32, 183, 57, 46, 22, 24, 128, 1, 54, 17, 37, 65, 32, 73, 115, 28, 128, 23, 128, 205,
    40, 3, 9, 115, 51, 192, 18, 6, 223, 87, 37, 9, 115, 59, 77, 64, 21, 47, 104, 55, 44, 218, 9,
    54, 53, 130, 226, 64, 90, 70, 205, 40, 41, 23, 26, 57, 54, 57, 112, 184, 5, 41, 38, 166, 213,
    30, 34, 26, 133, 152, 116, 10, 32, 134, 39, 19, 53, 221, 26, 114, 32, 73, 255, 31, 9, 65, 234,
    2, 15, 1, 118, 73, 75, 32, 12, 51, 192, 255, 160, 43, 51, 88, 31, 35, 67, 102, 85, 55, 186, 85,
    56, 21, 23, 111, 59, 205, 45, 37, 192, 55, 38, 70, 124, 73, 102, 1, 34, 98, 125, 98, 42, 88,
    104, 85, 117, 175, 82, 95, 84, 53, 89, 128, 100, 113, 101, 45, 75, 79, 123, 47, 51, 128, 81,
    171, 1, 57, 17, 5, 71, 102, 57, 53, 41, 49, 38, 33, 13, 121, 57, 73, 26, 1, 85, 41, 10, 67,
    138, 77, 110, 90, 47, 114, 115, 21, 2, 10, 102, 255, 166, 23, 6, 101, 29, 16, 10, 85, 128, 101,
    196, 26, 57, 18, 10, 102, 102, 213, 34, 20, 43, 117, 20, 15, 36, 163, 128, 68, 1, 26, 102, 61,
    71, 37, 34, 53, 31, 243, 192, 69, 60, 71, 38, 73, 119, 28, 222, 37, 68, 45, 128, 34, 1, 47, 11,
    245, 171, 62, 17, 19, 70, 146, 85, 55, 62, 70, 37, 43, 37, 154, 100, 163, 85, 160, 1, 63, 9,
    92, 136, 28, 64, 32, 201, 85, 75, 15, 9, 9, 64, 255, 184, 119, 16, 86, 6, 28, 5, 64, 255, 25,
    248, 1, 56, 8, 17, 132, 137, 255, 55, 116, 128, 58, 15, 20, 82, 135, 57, 26, 121, 40, 164, 50,
    31, 137, 154, 133, 25, 35, 218, 51, 103, 44, 131, 131, 123, 31, 6, 158, 86, 40, 64, 135, 148,
    224, 45, 183, 128, 22, 26, 17, 131, 240, 154, 14, 1, 209, 45, 16, 21, 91, 64, 222, 7, 1, 197,
    56, 21, 39, 155, 60, 138, 23, 102, 213, 83, 12, 13, 54, 192, 255, 68, 47, 28, 85, 26, 85, 85,
    128, 128, 32, 146, 171, 18, 11, 7, 63, 144, 171, 4, 4, 246, 35, 27, 10, 146, 174, 171, 12, 26,
    128, 190, 80, 35, 99, 180, 80, 126, 54, 45, 85, 126, 47, 87, 176, 51, 41, 20, 32, 101, 75, 128,
    139, 118, 146, 116, 128, 85, 56, 41, 15, 176, 236, 85, 37, 9, 62, 71, 30, 17, 119, 118, 255,
    17, 18, 138, 101, 38, 60, 138, 55, 70, 43, 26, 142, 146, 36, 19, 30, 171, 255, 97, 27, 20, 138,
    45, 61, 62, 219, 1, 81, 188, 64, 32, 41, 20, 117, 151, 142, 20, 21, 163, 112, 19, 12, 61, 195,
    128, 48, 4, 24,
];

/// kBands：系数位置 → band（末项为哨兵）。
const BANDS: [u8; 17] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7, 0];
const ZIGZAG: [u8; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
const CAT3: [u8; 3] = [173, 148, 140];
const CAT4: [u8; 4] = [176, 155, 140, 135];
const CAT5: [u8; 5] = [180, 157, 141, 134, 130];
const CAT6: [u8; 11] = [254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129];

/// x86 上 libwebp 用通用树（USE_GENERIC_TREE）解 4x4 模式：负数为叶子（−模式）。
const YMODES_INTRA4: [i8; 18] = [
    0, 1, -1, 2, -2, 3, 4, 6, -3, 5, -4, -5, -6, 7, -7, 8, -8, -9,
];

const DC_TABLE: [i32; 128] = [
    4, 5, 6, 7, 8, 9, 10, 10, 11, 12, 13, 14, 15, 16, 17, 17, 18, 19, 20, 20, 21, 21, 22, 22, 23,
    23, 24, 25, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 37, 38, 39, 40, 41, 42, 43, 44,
    45, 46, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67,
    68, 69, 70, 71, 72, 73, 74, 75, 76, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 91,
    93, 95, 96, 98, 100, 101, 102, 104, 106, 108, 110, 112, 114, 116, 118, 122, 124, 126, 128, 130,
    132, 134, 136, 138, 140, 143, 145, 148, 151, 154, 157,
];

const AC_TABLE: [i32; 128] = [
    4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28,
    29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52,
    53, 54, 55, 56, 57, 58, 60, 62, 64, 66, 68, 70, 72, 74, 76, 78, 80, 82, 84, 86, 88, 90, 92, 94,
    96, 98, 100, 102, 104, 106, 108, 110, 112, 114, 116, 119, 122, 125, 128, 131, 134, 137, 140,
    143, 146, 149, 152, 155, 158, 161, 164, 167, 170, 173, 177, 181, 185, 189, 193, 197, 201, 205,
    209, 213, 217, 221, 225, 229, 234, 239, 245, 249, 254, 259, 264, 269, 274, 279, 284,
];

// 预测模式（common_dec.h）。
const B_DC_PRED: u8 = 0;
const B_TM_PRED: u8 = 1;
const B_VE_PRED: u8 = 2;
const B_HE_PRED: u8 = 3;
const DC_PRED: u8 = B_DC_PRED;
const TM_PRED: u8 = B_TM_PRED;
const V_PRED: u8 = B_VE_PRED;
const H_PRED: u8 = B_HE_PRED;
const B_DC_PRED_NOTOP: u8 = 4;
const B_DC_PRED_NOLEFT: u8 = 5;
const B_DC_PRED_NOTOPLEFT: u8 = 6;

// 重建工作区（vp8i_dec.h）：BPS 步长，Y 16 行、U/V 各 8 行，上方与左侧留边。
const BPS: usize = 32;
const Y_OFF: usize = BPS + 8;
const U_OFF: usize = Y_OFF + BPS * 16 + BPS;
const V_OFF: usize = U_OFF + 16;
const YUV_SIZE: usize = BPS * 17 + BPS * 9;
const KSCAN: [usize; 16] = [
    0,
    4,
    8,
    12,
    4 * BPS,
    4 + 4 * BPS,
    8 + 4 * BPS,
    12 + 4 * BPS,
    8 * BPS,
    4 + 8 * BPS,
    8 + 8 * BPS,
    12 + 8 * BPS,
    12 * BPS,
    4 + 12 * BPS,
    8 + 12 * BPS,
    12 + 12 * BPS,
];

// ───────────────────────── VP8 头部 ─────────────────────────

struct SegmentHeader {
    use_segment: bool,
    update_map: bool,
    absolute_delta: bool,
    quantizer: [i32; 4],
    filter_strength: [i32; 4],
}

struct FilterHeader {
    simple: bool,
    level: i32,
    sharpness: i32,
    use_lf_delta: bool,
    ref_lf_delta: [i32; 4],
    mode_lf_delta: [i32; 4],
}

#[derive(Clone, Copy, Default)]
struct QuantMatrix {
    y1: [i32; 2],
    y2: [i32; 2],
    uv: [i32; 2],
}

#[derive(Clone, Copy, Default)]
struct FilterInfo {
    limit: i32,
    ilevel: i32,
    inner: bool,
    hev_thresh: i32,
}

#[derive(Clone, Copy, Default)]
struct NzCtx {
    nz: u8,
    nz_dc: u8,
}

struct MbData {
    coeffs: [i16; 384],
    is_i4x4: bool,
    imodes: [u8; 16],
    uvmode: u8,
    segment: usize,
    skip: bool,
    non_zero_y: u32,
    non_zero_uv: u32,
}

impl MbData {
    fn new() -> Self {
        MbData {
            coeffs: [0; 384],
            is_i4x4: false,
            imodes: [0; 16],
            uvmode: 0,
            segment: 0,
            skip: false,
            non_zero_y: 0,
            non_zero_uv: 0,
        }
    }
}

/// 解出的 YUV 平面（按宏块对齐，裁剪尺寸为 `width × height`）。
struct Vp8Planes {
    width: usize,
    height: usize,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
    y_stride: usize,
    uv_stride: usize,
}

fn parse_segment_header(br: &mut BoolReader<'_>, probs: &mut [u8; 3]) -> SegmentHeader {
    let mut hdr = SegmentHeader {
        use_segment: false,
        update_map: false,
        absolute_delta: true,
        quantizer: [0; 4],
        filter_strength: [0; 4],
    };
    hdr.use_segment = br.get_value(1) == 1;
    if hdr.use_segment {
        hdr.update_map = br.get_value(1) == 1;
        if br.get_value(1) == 1 {
            hdr.absolute_delta = br.get_value(1) == 1;
            for q in hdr.quantizer.iter_mut() {
                *q = if br.get_value(1) == 1 {
                    br.get_signed_value(7)
                } else {
                    0
                };
            }
            for f in hdr.filter_strength.iter_mut() {
                *f = if br.get_value(1) == 1 {
                    br.get_signed_value(6)
                } else {
                    0
                };
            }
        }
        if hdr.update_map {
            for p in probs.iter_mut() {
                *p = if br.get_value(1) == 1 {
                    br.get_value(8) as u8
                } else {
                    255
                };
            }
        }
    }
    hdr
}

fn parse_filter_header(br: &mut BoolReader<'_>) -> FilterHeader {
    let mut hdr = FilterHeader {
        simple: br.get_value(1) == 1,
        level: br.get_value(6) as i32,
        sharpness: br.get_value(3) as i32,
        use_lf_delta: br.get_value(1) == 1,
        ref_lf_delta: [0; 4],
        mode_lf_delta: [0; 4],
    };
    if hdr.use_lf_delta && br.get_value(1) == 1 {
        for d in hdr.ref_lf_delta.iter_mut() {
            if br.get_value(1) == 1 {
                *d = br.get_signed_value(6);
            }
        }
        for d in hdr.mode_lf_delta.iter_mut() {
            if br.get_value(1) == 1 {
                *d = br.get_signed_value(6);
            }
        }
    }
    hdr
}

/// VP8ParseQuant。
fn parse_quant(br: &mut BoolReader<'_>, seg: &SegmentHeader) -> [QuantMatrix; 4] {
    let base_q0 = br.get_value(7) as i32;
    let mut deltas = [0i32; 5];
    for d in deltas.iter_mut() {
        *d = if br.get_value(1) == 1 {
            br.get_signed_value(4)
        } else {
            0
        };
    }
    let [dqy1_dc, dqy2_dc, dqy2_ac, dquv_dc, dquv_ac] = deltas;
    let clip = |v: i32, m: i32| -> usize { v.clamp(0, m) as usize };
    let mut dqm = [QuantMatrix::default(); 4];
    for (i, m) in dqm.iter_mut().enumerate() {
        let q = if seg.use_segment {
            seg.quantizer[i] + if seg.absolute_delta { 0 } else { base_q0 }
        } else {
            base_q0
        };
        m.y1 = [DC_TABLE[clip(q + dqy1_dc, 127)], AC_TABLE[clip(q, 127)]];
        // x * 155 / 100 与 (x * 101581) >> 16 在 [0, 284] 上逐位相同。
        let y2_ac = ((AC_TABLE[clip(q + dqy2_ac, 127)] * 101581) >> 16).max(8);
        m.y2 = [DC_TABLE[clip(q + dqy2_dc, 127)] * 2, y2_ac];
        m.uv = [
            DC_TABLE[clip(q + dquv_dc, 117)],
            AC_TABLE[clip(q + dquv_ac, 127)],
        ];
    }
    dqm
}

/// VP8ParseProba：系数概率更新（跳过概率由调用方读取）。
fn parse_proba(br: &mut BoolReader<'_>) -> [u8; PROBA_LEN] {
    let mut proba = [0u8; PROBA_LEN];
    for (i, p) in proba.iter_mut().enumerate() {
        *p = if br.get_bit(COEFFS_UPDATE_PROBA[i]) == 1 {
            br.get_value(8) as u8
        } else {
            COEFFS_PROBA0[i]
        };
    }
    proba
}

/// PrecomputeFilterStrengths：每段 × {16x16, 4x4} 的滤波参数。
fn filter_strengths(seg: &SegmentHeader, hdr: &FilterHeader) -> [[FilterInfo; 2]; 4] {
    let mut out = [[FilterInfo::default(); 2]; 4];
    for (s, pair) in out.iter_mut().enumerate() {
        let base_level = if seg.use_segment {
            seg.filter_strength[s] + if seg.absolute_delta { 0 } else { hdr.level }
        } else {
            hdr.level
        };
        for (i4x4, info) in pair.iter_mut().enumerate() {
            let mut level = base_level;
            if hdr.use_lf_delta {
                level += hdr.ref_lf_delta[0];
                if i4x4 == 1 {
                    level += hdr.mode_lf_delta[0];
                }
            }
            let level = level.clamp(0, 63);
            if level > 0 {
                let mut ilevel = level;
                if hdr.sharpness > 0 {
                    if hdr.sharpness > 4 {
                        ilevel >>= 2;
                    } else {
                        ilevel >>= 1;
                    }
                    ilevel = ilevel.min(9 - hdr.sharpness);
                }
                let ilevel = ilevel.max(1);
                info.ilevel = ilevel;
                info.limit = 2 * level + ilevel;
                info.hev_thresh = if level >= 40 {
                    2
                } else if level >= 15 {
                    1
                } else {
                    0
                };
            } else {
                info.limit = 0;
            }
            info.inner = i4x4 == 1;
        }
    }
    out
}

// ───────────────────────── VP8 帧解码 ─────────────────────────

/// 解码 VP8 关键帧为 YUV 平面（VP8GetHeaders + ParseFrame + 逐行重建与环路滤波）。
fn decode_vp8(data: &[u8]) -> Result<Vp8Planes, String> {
    if data.len() < 4 {
        return Err("VP8 帧头不完整".into());
    }
    let bits = u32::from(data[0]) | (u32::from(data[1]) << 8) | (u32::from(data[2]) << 16);
    let key_frame = bits & 1 == 0;
    let profile = (bits >> 1) & 7;
    let show = (bits >> 4) & 1;
    let partition_length = (bits >> 5) as usize;
    if profile > 3 {
        return Err("VP8 profile 非法".into());
    }
    if show == 0 {
        return Err("VP8 帧不可显示".into());
    }
    if !key_frame {
        return Err("VP8 不是关键帧".into());
    }
    let buf = &data[3..];
    if buf.len() < 7 {
        return Err("VP8 图像头不完整".into());
    }
    if buf[..3] != [0x9d, 0x01, 0x2a] {
        return Err("VP8 签名错误".into());
    }
    let width = ((usize::from(buf[4]) << 8) | usize::from(buf[3])) & 0x3fff;
    let height = ((usize::from(buf[6]) << 8) | usize::from(buf[5])) & 0x3fff;
    if width == 0 || height == 0 {
        return Err("VP8 宽高为零".into());
    }
    let buf = &buf[7..];
    let mb_w = (width + 15) >> 4;
    let mb_h = (height + 15) >> 4;
    if partition_length > buf.len() {
        return Err("VP8 分区 0 长度越界".into());
    }
    let mut br = BoolReader::new(&buf[..partition_length]);
    let rest = &buf[partition_length..];
    br.get_value(1); // colorspace
    br.get_value(1); // clamp_type（解码端总是钳位）
    let mut segment_probs = [255u8; 3];
    let seg = parse_segment_header(&mut br, &mut segment_probs);
    if br.eof {
        return Err("VP8 分段头不完整".into());
    }
    let fhdr = parse_filter_header(&mut br);
    if br.eof {
        return Err("VP8 滤波头不完整".into());
    }
    let filter_type = if fhdr.level == 0 {
        0
    } else if fhdr.simple {
        1
    } else {
        2
    };

    // ParsePartitions：前 num_parts−1 个分区的长度各 3 字节，最后一个分区取剩余全部。
    let num_parts_minus_one = (1usize << br.get_value(2)) - 1;
    let last_part = num_parts_minus_one;
    if rest.len() < 3 * last_part {
        return Err("VP8 分区表不完整".into());
    }
    let mut parts: Vec<BoolReader<'_>> = Vec::with_capacity(last_part + 1);
    let mut part_start = 3 * last_part;
    let mut size_left = rest.len() - part_start;
    for p in 0..last_part {
        let psize = (le24(rest, 3 * p) as usize).min(size_left);
        parts.push(BoolReader::new(&rest[part_start..part_start + psize]));
        part_start += psize;
        size_left -= psize;
    }
    parts.push(BoolReader::new(&rest[part_start..]));
    if part_start >= rest.len() {
        return Err("VP8 最后一个分区为空".into());
    }

    let dqm = parse_quant(&mut br, &seg);
    br.get_value(1); // update_proba：忽略
    let proba = parse_proba(&mut br);
    let use_skip_proba = br.get_value(1) == 1;
    let skip_p = if use_skip_proba {
        br.get_value(8) as u8
    } else {
        0
    };
    let fstrengths = filter_strengths(&seg, &fhdr);

    let mut recon = Recon {
        mb_w,
        mb_h,
        yuv_b: vec![0u8; YUV_SIZE],
        top: vec![[0u8; 32]; mb_w],
        y: vec![0u8; mb_w * 16 * mb_h * 16],
        u: vec![0u8; mb_w * 8 * mb_h * 8],
        v: vec![0u8; mb_w * 8 * mb_h * 8],
        y_stride: mb_w * 16,
        uv_stride: mb_w * 8,
    };
    let mut intra_t = vec![B_DC_PRED; 4 * mb_w];
    let mut nz_top = vec![NzCtx::default(); mb_w];
    let mut mb_data: Vec<MbData> = (0..mb_w).map(|_| MbData::new()).collect();
    let mut finfo = vec![FilterInfo::default(); mb_w];
    for mb_y in 0..mb_h {
        // VP8ParseIntraModeRow：整行的模式先从分区 0 读出。
        let mut intra_l = [B_DC_PRED; 4];
        for (mb_x, block) in mb_data.iter_mut().enumerate() {
            parse_intra_mode(
                &mut br,
                &seg,
                &segment_probs,
                if use_skip_proba { Some(skip_p) } else { None },
                (&mut intra_t[4 * mb_x..4 * mb_x + 4], &mut intra_l),
                block,
            );
        }
        if br.eof {
            return Err("VP8 分区 0 提前结束".into());
        }
        let token_br = &mut parts[mb_y & num_parts_minus_one];
        let mut left = NzCtx::default();
        for ((block, top), fi) in mb_data
            .iter_mut()
            .zip(nz_top.iter_mut())
            .zip(finfo.iter_mut())
        {
            let skip = if use_skip_proba && block.skip {
                top.nz = 0;
                left.nz = 0;
                if !block.is_i4x4 {
                    top.nz_dc = 0;
                    left.nz_dc = 0;
                }
                block.non_zero_y = 0;
                block.non_zero_uv = 0;
                true
            } else {
                parse_residuals(token_br, &proba, &dqm[block.segment], block, top, &mut left)
            };
            if filter_type > 0 {
                *fi = fstrengths[block.segment][usize::from(block.is_i4x4)];
                fi.inner |= !skip;
            }
            if token_br.eof {
                return Err("VP8 系数分区提前结束".into());
            }
        }
        recon.row(mb_y, &mb_data);
        if filter_type > 0 {
            for (mb_x, fi) in finfo.iter().enumerate() {
                recon.filter_mb(mb_x, mb_y, fi, filter_type == 1);
            }
        }
    }
    Ok(Vp8Planes {
        width,
        height,
        y_stride: recon.y_stride,
        uv_stride: recon.uv_stride,
        y: recon.y,
        u: recon.u,
        v: recon.v,
    })
}

/// ParseIntraMode：分段号、跳过位、16x16 / 4x4 亮度模式与色度模式。
/// `ctx` 为本宏块上方 4 个子块模式与当前行左侧 4 个子块模式。
fn parse_intra_mode(
    br: &mut BoolReader<'_>,
    seg: &SegmentHeader,
    probs: &[u8; 3],
    skip_p: Option<u8>,
    ctx: (&mut [u8], &mut [u8; 4]),
    block: &mut MbData,
) {
    let (top, left) = ctx;
    block.segment = if seg.update_map {
        if br.get_bit(probs[0]) == 0 {
            br.get_bit(probs[1]) as usize
        } else {
            br.get_bit(probs[2]) as usize + 2
        }
    } else {
        0
    };
    block.skip = match skip_p {
        Some(p) => br.get_bit(p) == 1,
        None => false,
    };
    block.is_i4x4 = br.get_bit(145) == 0;
    if !block.is_i4x4 {
        let ymode = if br.get_bit(156) == 1 {
            if br.get_bit(128) == 1 {
                TM_PRED
            } else {
                H_PRED
            }
        } else if br.get_bit(163) == 1 {
            V_PRED
        } else {
            DC_PRED
        };
        block.imodes[0] = ymode;
        top.fill(ymode);
        left.fill(ymode);
    } else {
        for (y, l) in left.iter_mut().enumerate() {
            let mut ymode = *l;
            for t in top.iter_mut() {
                let base = (usize::from(*t) * 10 + usize::from(ymode)) * 9;
                let prob = &BMODES_PROBA[base..base + 9];
                let mut i = YMODES_INTRA4[br.get_bit(prob[0]) as usize];
                while i > 0 {
                    let node = i as usize;
                    i = YMODES_INTRA4[2 * node + br.get_bit(prob[node]) as usize];
                }
                ymode = (-i) as u8;
                *t = ymode;
            }
            block.imodes[4 * y..4 * y + 4].copy_from_slice(top);
            *l = ymode;
        }
    }
    block.uvmode = if br.get_bit(142) == 0 {
        DC_PRED
    } else if br.get_bit(114) == 0 {
        V_PRED
    } else if br.get_bit(183) == 1 {
        TM_PRED
    } else {
        H_PRED
    };
}

fn proba_base(t: usize, n: usize, ctx: usize) -> usize {
    ((t * NUM_BANDS + usize::from(BANDS[n])) * NUM_CTX + ctx) * NUM_PROBAS
}

/// GetLargeValue：DCT_CAT 系数幅值。
fn get_large_value(br: &mut BoolReader<'_>, p: &[u8]) -> i32 {
    if br.get_bit(p[3]) == 0 {
        if br.get_bit(p[4]) == 0 {
            2
        } else {
            3 + br.get_bit(p[5]) as i32
        }
    } else if br.get_bit(p[6]) == 0 {
        if br.get_bit(p[7]) == 0 {
            5 + br.get_bit(159) as i32
        } else {
            let hi = br.get_bit(165) as i32;
            let lo = br.get_bit(145) as i32;
            7 + 2 * hi + lo
        }
    } else {
        let bit1 = br.get_bit(p[8]) as usize;
        let bit0 = br.get_bit(p[9 + bit1]) as usize;
        let cat = 2 * bit1 + bit0;
        let table: &[u8] = match cat {
            0 => &CAT3,
            1 => &CAT4,
            2 => &CAT5,
            _ => &CAT6,
        };
        let mut v = 0i32;
        for &prob in table {
            v = 2 * v + br.get_bit(prob) as i32;
        }
        v + 3 + (8 << cat)
    }
}

/// GetCoeffs：从位置 `n` 起解一个 4x4 块的系数，返回最后一个非零系数之后的位置。
fn get_coeffs(
    br: &mut BoolReader<'_>,
    proba: &[u8; PROBA_LEN],
    t: usize,
    ctx: usize,
    dq: [i32; 2],
    mut n: usize,
    out: &mut [i16],
) -> usize {
    let mut p = proba_base(t, n, ctx);
    while n < 16 {
        if br.get_bit(proba[p]) == 0 {
            return n;
        }
        while br.get_bit(proba[p + 1]) == 0 {
            n += 1;
            if n == 16 {
                return 16;
            }
            p = proba_base(t, n, 0);
        }
        let (v, next) = if br.get_bit(proba[p + 2]) == 0 {
            (1, proba_base(t, n + 1, 1))
        } else {
            let v = get_large_value(br, &proba[p..p + NUM_PROBAS]);
            (v, proba_base(t, n + 1, 2))
        };
        p = next;
        let q = dq[usize::from(n > 0)];
        out[usize::from(ZIGZAG[n])] = br.get_signed(v).wrapping_mul(q) as i16;
        n += 1;
    }
    16
}

fn nz_code_bits(nz_coeffs: u32, nz: usize, dc_nz: bool) -> u32 {
    let code = if nz > 3 {
        3
    } else if nz > 1 {
        2
    } else {
        u32::from(dc_nz)
    };
    (nz_coeffs << 2) | code
}

/// ParseResiduals：返回宏块是否全零（用于 `f_inner`）。
fn parse_residuals(
    br: &mut BoolReader<'_>,
    proba: &[u8; PROBA_LEN],
    q: &QuantMatrix,
    block: &mut MbData,
    top: &mut NzCtx,
    left: &mut NzCtx,
) -> bool {
    let is_i4x4 = block.is_i4x4;
    let coeffs = &mut block.coeffs;
    coeffs.fill(0);
    let (first, ac_type) = if !is_i4x4 {
        let mut dc = [0i16; 16];
        let ctx = usize::from(top.nz_dc + left.nz_dc);
        let nz = get_coeffs(br, proba, 1, ctx, q.y2, 0, &mut dc);
        let flag = u8::from(nz > 0);
        top.nz_dc = flag;
        left.nz_dc = flag;
        if nz > 1 {
            transform_wht(&dc, coeffs);
        } else {
            let dc0 = ((i32::from(dc[0]) + 3) >> 3) as i16;
            for c in coeffs[..256].iter_mut().step_by(16) {
                *c = dc0;
            }
        }
        (1usize, 0usize)
    } else {
        (0, 3)
    };

    let mut tnz = u32::from(top.nz & 0x0f);
    let mut lnz = u32::from(left.nz & 0x0f);
    let mut non_zero_y = 0u32;
    let mut dst = 0usize;
    for _ in 0..4 {
        let mut l = lnz & 1;
        let mut nz_coeffs = 0u32;
        for _ in 0..4 {
            let ctx = (l + (tnz & 1)) as usize;
            let nz = get_coeffs(
                br,
                proba,
                ac_type,
                ctx,
                q.y1,
                first,
                &mut coeffs[dst..dst + 16],
            );
            l = u32::from(nz > first);
            tnz = (tnz >> 1) | (l << 7);
            nz_coeffs = nz_code_bits(nz_coeffs, nz, coeffs[dst] != 0);
            dst += 16;
        }
        tnz >>= 4;
        lnz = (lnz >> 1) | (l << 7);
        non_zero_y = (non_zero_y << 8) | nz_coeffs;
    }
    let mut out_t_nz = tnz;
    let mut out_l_nz = lnz >> 4;

    let mut non_zero_uv = 0u32;
    for ch in [0u32, 2] {
        let mut nz_coeffs = 0u32;
        tnz = u32::from(top.nz) >> (4 + ch);
        lnz = u32::from(left.nz) >> (4 + ch);
        for _ in 0..2 {
            let mut l = lnz & 1;
            for _ in 0..2 {
                let ctx = (l + (tnz & 1)) as usize;
                let nz = get_coeffs(br, proba, 2, ctx, q.uv, 0, &mut coeffs[dst..dst + 16]);
                l = u32::from(nz > 0);
                tnz = (tnz >> 1) | (l << 3);
                nz_coeffs = nz_code_bits(nz_coeffs, nz, coeffs[dst] != 0);
                dst += 16;
            }
            tnz >>= 2;
            lnz = (lnz >> 1) | (l << 5);
        }
        non_zero_uv |= nz_coeffs << (4 * ch);
        out_t_nz |= (tnz << 4) << ch;
        out_l_nz |= (lnz & 0xf0) << ch;
    }
    top.nz = out_t_nz as u8;
    left.nz = out_l_nz as u8;
    block.non_zero_y = non_zero_y;
    block.non_zero_uv = non_zero_uv;
    (non_zero_y | non_zero_uv) == 0
}

// ───────────────────────── 逆变换（dsp/dec.c）─────────────────────────

/// WEBP_TRANSFORM_AC3_MUL1：`((a * 20091) >> 16) + a`。
fn mul1(a: i32) -> i32 {
    ((i64::from(a) * 20091) >> 16) as i32 + a
}

/// WEBP_TRANSFORM_AC3_MUL2：`(a * 35468) >> 16`。
fn mul2(a: i32) -> i32 {
    ((i64::from(a) * 35468) >> 16) as i32
}

fn clip_8b(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// STORE：`dst = clip_8b(dst + (v >> 3))`。
fn store(b: &mut [u8], at: usize, v: i32) {
    b[at] = clip_8b(i32::from(b[at]) + (v >> 3));
}

/// TransformWHT：二阶 DC 的逆 Walsh-Hadamard，结果写到 16 个子块的 DC 位置。
fn transform_wht(input: &[i16; 16], out: &mut [i16]) {
    let mut tmp = [0i32; 16];
    for i in 0..4 {
        let a0 = i32::from(input[i]) + i32::from(input[12 + i]);
        let a1 = i32::from(input[4 + i]) + i32::from(input[8 + i]);
        let a2 = i32::from(input[4 + i]) - i32::from(input[8 + i]);
        let a3 = i32::from(input[i]) - i32::from(input[12 + i]);
        tmp[i] = a0 + a1;
        tmp[8 + i] = a0 - a1;
        tmp[4 + i] = a3 + a2;
        tmp[12 + i] = a3 - a2;
    }
    for i in 0..4 {
        let dc = tmp[i * 4] + 3;
        let a0 = dc + tmp[3 + i * 4];
        let a1 = tmp[1 + i * 4] + tmp[2 + i * 4];
        let a2 = tmp[1 + i * 4] - tmp[2 + i * 4];
        let a3 = dc - tmp[3 + i * 4];
        let o = 64 * i;
        out[o] = ((a0 + a1) >> 3) as i16;
        out[o + 16] = ((a3 + a2) >> 3) as i16;
        out[o + 32] = ((a0 - a1) >> 3) as i16;
        out[o + 48] = ((a3 - a2) >> 3) as i16;
    }
}

/// TransformOne：4x4 逆 DCT（先列后行，行内 `+4` 舍入、`>> 3` 后叠加到预测值）。
fn transform_one(input: &[i16], b: &mut [u8], d: usize) {
    let mut c = [0i32; 16];
    for i in 0..4 {
        let i0 = i32::from(input[i]);
        let i4 = i32::from(input[4 + i]);
        let i8 = i32::from(input[8 + i]);
        let i12 = i32::from(input[12 + i]);
        let a = i0 + i8;
        let bb = i0 - i8;
        let cc = mul2(i4) - mul1(i12);
        let dd = mul1(i4) + mul2(i12);
        c[4 * i] = a + dd;
        c[4 * i + 1] = bb + cc;
        c[4 * i + 2] = bb - cc;
        c[4 * i + 3] = a - dd;
    }
    for i in 0..4 {
        let dc = c[i] + 4;
        let a = dc + c[8 + i];
        let bb = dc - c[8 + i];
        let cc = mul2(c[4 + i]) - mul1(c[12 + i]);
        let dd = mul1(c[4 + i]) + mul2(c[12 + i]);
        let row = d + i * BPS;
        store(b, row, a + dd);
        store(b, row + 1, bb + cc);
        store(b, row + 2, bb - cc);
        store(b, row + 3, a - dd);
    }
}

/// TransformAC3：只有 in[0]、in[1]、in[4] 非零时的简化变换。
fn transform_ac3(input: &[i16], b: &mut [u8], d: usize) {
    let a = i32::from(input[0]) + 4;
    let c4 = mul2(i32::from(input[4]));
    let d4 = mul1(i32::from(input[4]));
    let c1 = mul2(i32::from(input[1]));
    let d1 = mul1(i32::from(input[1]));
    for (y, dc) in [a + d4, a + c4, a - c4, a - d4].into_iter().enumerate() {
        let row = d + y * BPS;
        store(b, row, dc + d1);
        store(b, row + 1, dc + c1);
        store(b, row + 2, dc - c1);
        store(b, row + 3, dc - d1);
    }
}

/// TransformDC：只有直流。
fn transform_dc(input: &[i16], b: &mut [u8], d: usize) {
    let dc = i32::from(input[0]) + 4;
    for y in 0..4 {
        for x in 0..4 {
            store(b, d + y * BPS + x, dc);
        }
    }
}

/// DoTransform：按每块 2 位的非零码选择变换。
fn do_transform(bits: u32, input: &[i16], b: &mut [u8], d: usize) {
    match bits >> 30 {
        3 => transform_one(input, b, d),
        2 => transform_ac3(input, b, d),
        1 => transform_dc(input, b, d),
        _ => {}
    }
}

/// DoUVTransform：色度 4 个子块，有交流系数时整体做 TransformUV，否则逐块 TransformDC。
fn do_uv_transform(bits: u32, input: &[i16], b: &mut [u8], d: usize) {
    if bits & 0xff == 0 {
        return;
    }
    let offsets = [d, d + 4, d + 4 * BPS, d + 4 * BPS + 4];
    if bits & 0xaa != 0 {
        for (k, &o) in offsets.iter().enumerate() {
            transform_one(&input[16 * k..16 * k + 16], b, o);
        }
    } else {
        for (k, &o) in offsets.iter().enumerate() {
            if input[16 * k] != 0 {
                transform_dc(&input[16 * k..16 * k + 16], b, o);
            }
        }
    }
}

// ───────────────────────── 帧内预测（dsp/dec.c）─────────────────────────

/// 读取工作区 `d` 处偏移 (x, y) 的像素（x、y 可为 −1）。
fn px(b: &[u8], d: usize, x: isize, y: isize) -> i32 {
    i32::from(b[(d as isize + x + y * BPS as isize) as usize])
}

fn avg3(a: i32, b: i32, c: i32) -> u8 {
    ((a + 2 * b + c + 2) >> 2) as u8
}

fn avg2(a: i32, b: i32) -> u8 {
    ((a + b + 1) >> 1) as u8
}

/// 写 4x4 块，`m[y][x]`。
fn put4(b: &mut [u8], d: usize, m: [[u8; 4]; 4]) {
    for (y, row) in m.iter().enumerate() {
        b[d + y * BPS..d + y * BPS + 4].copy_from_slice(row);
    }
}

fn fill_block(b: &mut [u8], d: usize, size: usize, v: u8) {
    for y in 0..size {
        b[d + y * BPS..d + y * BPS + size].fill(v);
    }
}

fn true_motion(b: &mut [u8], d: usize, size: usize) {
    let tl = px(b, d, -1, -1);
    for y in 0..size {
        let left = px(b, d, -1, y as isize);
        for x in 0..size {
            let t = i32::from(b[d - BPS + x]);
            b[d + y * BPS + x] = clip_8b(t + left - tl);
        }
    }
}

fn vertical_pred(b: &mut [u8], d: usize, size: usize) {
    for y in 0..size {
        b.copy_within(d - BPS..d - BPS + size, d + y * BPS);
    }
}

fn horizontal_pred(b: &mut [u8], d: usize, size: usize) {
    for y in 0..size {
        let v = b[d + y * BPS - 1];
        b[d + y * BPS..d + y * BPS + size].fill(v);
    }
}

/// VP8PredLuma4：10 种 4x4 模式。
fn pred_luma4(b: &mut [u8], d: usize, mode: u8) {
    // 先取出上方 9 个（左上角 + 8 个）与左侧 5 个（左上角 + 4 个）邻居，之后再写块。
    let top: [i32; 9] = std::array::from_fn(|k| px(b, d, k as isize - 1, -1));
    let left: [i32; 5] = std::array::from_fn(|k| px(b, d, -1, k as isize - 1));
    let t = |i: isize| top[(i + 1) as usize];
    let l = |j: isize| left[(j + 1) as usize];
    match mode {
        0 => {
            // DC4
            let mut dc = 4;
            for i in 0..4 {
                dc += t(i) + l(i);
            }
            fill_block(b, d, 4, (dc >> 3) as u8);
        }
        1 => true_motion(b, d, 4),
        2 => {
            // VE4：上方带平滑（含右上第 5 个像素）。
            let vals = [
                avg3(t(-1), t(0), t(1)),
                avg3(t(0), t(1), t(2)),
                avg3(t(1), t(2), t(3)),
                avg3(t(2), t(3), t(4)),
            ];
            put4(b, d, [vals; 4]);
        }
        3 => {
            // HE4
            let (a, bb, c, dd, e) = (l(-1), l(0), l(1), l(2), l(3));
            let rows = [
                avg3(a, bb, c),
                avg3(bb, c, dd),
                avg3(c, dd, e),
                avg3(dd, e, e),
            ];
            put4(b, d, rows.map(|v| [v; 4]));
        }
        4 => {
            // RD4：按 x − y 取值。
            let (i, j, k, ll, x) = (l(0), l(1), l(2), l(3), l(-1));
            let (a, bb, c, dd) = (t(0), t(1), t(2), t(3));
            let diag = [
                avg3(j, k, ll),
                avg3(i, j, k),
                avg3(x, i, j),
                avg3(a, x, i),
                avg3(bb, a, x),
                avg3(c, bb, a),
                avg3(dd, c, bb),
            ];
            let mut m = [[0u8; 4]; 4];
            for (y, row) in m.iter_mut().enumerate() {
                for (xx, v) in row.iter_mut().enumerate() {
                    *v = diag[xx + 3 - y];
                }
            }
            put4(b, d, m);
        }
        5 => {
            // VR4
            let (i, j, k, x) = (l(0), l(1), l(2), l(-1));
            let (a, bb, c, dd) = (t(0), t(1), t(2), t(3));
            let mut m = [[0u8; 4]; 4];
            m[0][0] = avg2(x, a);
            m[2][1] = m[0][0];
            m[0][1] = avg2(a, bb);
            m[2][2] = m[0][1];
            m[0][2] = avg2(bb, c);
            m[2][3] = m[0][2];
            m[0][3] = avg2(c, dd);
            m[3][0] = avg3(k, j, i);
            m[2][0] = avg3(j, i, x);
            m[1][0] = avg3(i, x, a);
            m[3][1] = m[1][0];
            m[1][1] = avg3(x, a, bb);
            m[3][2] = m[1][1];
            m[1][2] = avg3(a, bb, c);
            m[3][3] = m[1][2];
            m[1][3] = avg3(bb, c, dd);
            put4(b, d, m);
        }
        6 => {
            // LD4：按 x + y 取值。
            let v: [i32; 8] = std::array::from_fn(|k| t(k as isize));
            let diag = [
                avg3(v[0], v[1], v[2]),
                avg3(v[1], v[2], v[3]),
                avg3(v[2], v[3], v[4]),
                avg3(v[3], v[4], v[5]),
                avg3(v[4], v[5], v[6]),
                avg3(v[5], v[6], v[7]),
                avg3(v[6], v[7], v[7]),
            ];
            let mut m = [[0u8; 4]; 4];
            for (y, row) in m.iter_mut().enumerate() {
                for (xx, val) in row.iter_mut().enumerate() {
                    *val = diag[xx + y];
                }
            }
            put4(b, d, m);
        }
        7 => {
            // VL4
            let v: [i32; 8] = std::array::from_fn(|k| t(k as isize));
            let (a, bb, c, dd, e, f, g, h) = (v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7]);
            let mut m = [[0u8; 4]; 4];
            m[0][0] = avg2(a, bb);
            m[0][1] = avg2(bb, c);
            m[2][0] = m[0][1];
            m[0][2] = avg2(c, dd);
            m[2][1] = m[0][2];
            m[0][3] = avg2(dd, e);
            m[2][2] = m[0][3];
            m[1][0] = avg3(a, bb, c);
            m[1][1] = avg3(bb, c, dd);
            m[3][0] = m[1][1];
            m[1][2] = avg3(c, dd, e);
            m[3][1] = m[1][2];
            m[1][3] = avg3(dd, e, f);
            m[3][2] = m[1][3];
            m[2][3] = avg3(e, f, g);
            m[3][3] = avg3(f, g, h);
            put4(b, d, m);
        }
        8 => {
            // HD4
            let (i, j, k, ll, x) = (l(0), l(1), l(2), l(3), l(-1));
            let (a, bb, c) = (t(0), t(1), t(2));
            let mut m = [[0u8; 4]; 4];
            m[0][0] = avg2(i, x);
            m[1][2] = m[0][0];
            m[1][0] = avg2(j, i);
            m[2][2] = m[1][0];
            m[2][0] = avg2(k, j);
            m[3][2] = m[2][0];
            m[3][0] = avg2(ll, k);
            m[0][3] = avg3(a, bb, c);
            m[0][2] = avg3(x, a, bb);
            m[0][1] = avg3(i, x, a);
            m[1][3] = m[0][1];
            m[1][1] = avg3(j, i, x);
            m[2][3] = m[1][1];
            m[2][1] = avg3(k, j, i);
            m[3][3] = m[2][1];
            m[3][1] = avg3(ll, k, j);
            put4(b, d, m);
        }
        _ => {
            // HU4
            let (i, j, k, ll) = (l(0), l(1), l(2), l(3));
            let lv = ll as u8;
            let mut m = [[lv; 4]; 4];
            m[0][0] = avg2(i, j);
            m[0][2] = avg2(j, k);
            m[1][0] = m[0][2];
            m[1][2] = avg2(k, ll);
            m[2][0] = m[1][2];
            m[0][1] = avg3(i, j, k);
            m[0][3] = avg3(j, k, ll);
            m[1][1] = m[0][3];
            m[1][3] = avg3(k, ll, ll);
            m[2][1] = m[1][3];
            put4(b, d, m);
        }
    }
}

/// VP8PredLuma16 / VP8PredChroma8：DC（含无上 / 无左 / 皆无三种边界变体）、TM、VE、HE。
fn pred_block(b: &mut [u8], d: usize, size: usize, mode: u8) {
    let shift = if size == 16 { 4 } else { 3 };
    match mode {
        TM_PRED => true_motion(b, d, size),
        V_PRED => vertical_pred(b, d, size),
        H_PRED => horizontal_pred(b, d, size),
        B_DC_PRED_NOTOP => {
            let mut dc = 1 << (shift - 1);
            for j in 0..size {
                dc += px(b, d, -1, j as isize);
            }
            fill_block(b, d, size, (dc >> shift) as u8);
        }
        B_DC_PRED_NOLEFT => {
            let mut dc = 1 << (shift - 1);
            for i in 0..size {
                dc += px(b, d, i as isize, -1);
            }
            fill_block(b, d, size, (dc >> shift) as u8);
        }
        B_DC_PRED_NOTOPLEFT => fill_block(b, d, size, 0x80),
        _ => {
            let mut dc = 1 << shift;
            for j in 0..size {
                dc += px(b, d, -1, j as isize) + px(b, d, j as isize, -1);
            }
            fill_block(b, d, size, (dc >> (shift + 1)) as u8);
        }
    }
}

/// CheckMode：图像上 / 左边界处的 DC 预测换成对应变体。
fn check_mode(mb_x: usize, mb_y: usize, mode: u8) -> u8 {
    if mode == B_DC_PRED {
        if mb_x == 0 {
            if mb_y == 0 {
                B_DC_PRED_NOTOPLEFT
            } else {
                B_DC_PRED_NOLEFT
            }
        } else if mb_y == 0 {
            B_DC_PRED_NOTOP
        } else {
            B_DC_PRED
        }
    } else {
        mode
    }
}

// ───────────────────────── 重建与环路滤波（frame_dec.c）─────────────────────────

struct Recon {
    mb_w: usize,
    mb_h: usize,
    /// ReconstructRow 的工作区（`yuv_b`），跨宏块保留左侧与右上边界。
    yuv_b: Vec<u8>,
    /// VP8TopSamples：每列宏块上一行未滤波的底行（Y 16 + U 8 + V 8）。
    top: Vec<[u8; 32]>,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
    y_stride: usize,
    uv_stride: usize,
}

impl Recon {
    /// ReconstructRow：预测 + 逆变换，结果写入整幅平面（未滤波）。
    fn row(&mut self, mb_y: usize, mb_data: &[MbData]) {
        let b = &mut self.yuv_b;
        for j in 0..16 {
            b[Y_OFF + j * BPS - 1] = 129;
        }
        for j in 0..8 {
            b[U_OFF + j * BPS - 1] = 129;
            b[V_OFF + j * BPS - 1] = 129;
        }
        if mb_y > 0 {
            b[Y_OFF - BPS - 1] = 129;
            b[U_OFF - BPS - 1] = 129;
            b[V_OFF - BPS - 1] = 129;
        } else {
            b[Y_OFF - BPS - 1..Y_OFF - BPS - 1 + 16 + 4 + 1].fill(127);
            b[U_OFF - BPS - 1..U_OFF - BPS - 1 + 8 + 1].fill(127);
            b[V_OFF - BPS - 1..V_OFF - BPS - 1 + 8 + 1].fill(127);
        }
        for (mb_x, block) in mb_data.iter().enumerate().take(self.mb_w) {
            if mb_x > 0 {
                // 把前一宏块最右 4 列（含上方一行）挪到左边界。
                for j in 0..17 {
                    let row = Y_OFF - BPS + j * BPS;
                    b.copy_within(row + 12..row + 16, row - 4);
                }
                for j in 0..9 {
                    let ur = U_OFF - BPS + j * BPS;
                    b.copy_within(ur + 4..ur + 8, ur - 4);
                    let vr = V_OFF - BPS + j * BPS;
                    b.copy_within(vr + 4..vr + 8, vr - 4);
                }
            }
            let top = self.top[mb_x];
            let mut bits = block.non_zero_y;
            if mb_y > 0 {
                b[Y_OFF - BPS..Y_OFF - BPS + 16].copy_from_slice(&top[..16]);
                b[U_OFF - BPS..U_OFF - BPS + 8].copy_from_slice(&top[16..24]);
                b[V_OFF - BPS..V_OFF - BPS + 8].copy_from_slice(&top[24..32]);
            }
            if block.is_i4x4 {
                let tr = Y_OFF - BPS + 16;
                if mb_y > 0 {
                    if mb_x + 1 >= self.mb_w {
                        b[tr..tr + 4].fill(top[15]);
                    } else {
                        let next = self.top[mb_x + 1];
                        b[tr..tr + 4].copy_from_slice(&next[..4]);
                    }
                }
                // 右上 4 像素复制到第 3、7、11 行右侧，供右列子块使用。
                for k in 1..4 {
                    b.copy_within(tr..tr + 4, tr + 4 * k * BPS);
                }
                for (n, (&scan, &mode)) in KSCAN.iter().zip(block.imodes.iter()).enumerate() {
                    let dst = Y_OFF + scan;
                    pred_luma4(b, dst, mode);
                    do_transform(bits, &block.coeffs[16 * n..16 * n + 16], b, dst);
                    bits <<= 2;
                }
            } else {
                let mode = check_mode(mb_x, mb_y, block.imodes[0]);
                pred_block(b, Y_OFF, 16, mode);
                if bits != 0 {
                    for (n, &scan) in KSCAN.iter().enumerate() {
                        do_transform(bits, &block.coeffs[16 * n..16 * n + 16], b, Y_OFF + scan);
                        bits <<= 2;
                    }
                }
            }
            let mode = check_mode(mb_x, mb_y, block.uvmode);
            pred_block(b, U_OFF, 8, mode);
            pred_block(b, V_OFF, 8, mode);
            do_uv_transform(block.non_zero_uv, &block.coeffs[256..320], b, U_OFF);
            do_uv_transform(block.non_zero_uv >> 8, &block.coeffs[320..384], b, V_OFF);
            if mb_y + 1 < self.mb_h {
                let t = &mut self.top[mb_x];
                t[..16].copy_from_slice(&b[Y_OFF + 15 * BPS..Y_OFF + 15 * BPS + 16]);
                t[16..24].copy_from_slice(&b[U_OFF + 7 * BPS..U_OFF + 7 * BPS + 8]);
                t[24..32].copy_from_slice(&b[V_OFF + 7 * BPS..V_OFF + 7 * BPS + 8]);
            }
            for j in 0..16 {
                let o = (mb_y * 16 + j) * self.y_stride + mb_x * 16;
                self.y[o..o + 16].copy_from_slice(&b[Y_OFF + j * BPS..Y_OFF + j * BPS + 16]);
            }
            for j in 0..8 {
                let o = (mb_y * 8 + j) * self.uv_stride + mb_x * 8;
                self.u[o..o + 8].copy_from_slice(&b[U_OFF + j * BPS..U_OFF + j * BPS + 8]);
                self.v[o..o + 8].copy_from_slice(&b[V_OFF + j * BPS..V_OFF + j * BPS + 8]);
            }
        }
    }

    /// DoFilter：先左边界、再内部竖边、再上边界、再内部横边。
    fn filter_mb(&mut self, mb_x: usize, mb_y: usize, info: &FilterInfo, simple: bool) {
        let limit = info.limit;
        if limit == 0 {
            return;
        }
        let ys = self.y_stride;
        let y_off = mb_y * 16 * ys + mb_x * 16;
        if simple {
            if mb_x > 0 {
                simple_filter(&mut self.y, y_off, 1, ys, limit + 4);
            }
            if info.inner {
                for k in 1..4 {
                    simple_filter(&mut self.y, y_off + 4 * k, 1, ys, limit);
                }
            }
            if mb_y > 0 {
                simple_filter(&mut self.y, y_off, ys, 1, limit + 4);
            }
            if info.inner {
                for k in 1..4 {
                    simple_filter(&mut self.y, y_off + 4 * k * ys, ys, 1, limit);
                }
            }
            return;
        }
        let uvs = self.uv_stride;
        let uv_off = mb_y * 8 * uvs + mb_x * 8;
        let edge = FilterParams::new(limit + 4, info);
        let inner = FilterParams::new(limit, info);
        if mb_x > 0 {
            filter_loop(&mut self.y, (y_off, 1, ys, 16), edge, true);
            filter_loop(&mut self.u, (uv_off, 1, uvs, 8), edge, true);
            filter_loop(&mut self.v, (uv_off, 1, uvs, 8), edge, true);
        }
        if info.inner {
            for k in 1..4 {
                filter_loop(&mut self.y, (y_off + 4 * k, 1, ys, 16), inner, false);
            }
            filter_loop(&mut self.u, (uv_off + 4, 1, uvs, 8), inner, false);
            filter_loop(&mut self.v, (uv_off + 4, 1, uvs, 8), inner, false);
        }
        if mb_y > 0 {
            filter_loop(&mut self.y, (y_off, ys, 1, 16), edge, true);
            filter_loop(&mut self.u, (uv_off, uvs, 1, 8), edge, true);
            filter_loop(&mut self.v, (uv_off, uvs, 1, 8), edge, true);
        }
        if info.inner {
            for k in 1..4 {
                filter_loop(&mut self.y, (y_off + 4 * k * ys, ys, 1, 16), inner, false);
            }
            filter_loop(&mut self.u, (uv_off + 4 * uvs, uvs, 1, 8), inner, false);
            filter_loop(&mut self.v, (uv_off + 4 * uvs, uvs, 1, 8), inner, false);
        }
    }
}

/// VP8ksclip1：钳到 [−128, 127]。
fn sclip1(v: i32) -> i32 {
    v.clamp(-128, 127)
}

/// VP8ksclip2：钳到 [−16, 15]。
fn sclip2(v: i32) -> i32 {
    v.clamp(-16, 15)
}

/// 取边界两侧像素：`at(k)` 为 `p + k * step`（k 可为负）。
fn tap(buf: &[u8], p: usize, step: usize, k: isize) -> i32 {
    i32::from(buf[(p as isize + k * step as isize) as usize])
}

fn set_tap(buf: &mut [u8], p: usize, step: usize, k: isize, v: i32) {
    buf[(p as isize + k * step as isize) as usize] = clip_8b(v);
}

/// DoFilter2：只改 p0、q0。
fn do_filter2(buf: &mut [u8], p: usize, step: usize) {
    let (p1, p0, q0, q1) = (
        tap(buf, p, step, -2),
        tap(buf, p, step, -1),
        tap(buf, p, step, 0),
        tap(buf, p, step, 1),
    );
    let a = 3 * (q0 - p0) + sclip1(p1 - q1);
    let a1 = sclip2((a + 4) >> 3);
    let a2 = sclip2((a + 3) >> 3);
    set_tap(buf, p, step, -1, p0 + a2);
    set_tap(buf, p, step, 0, q0 - a1);
}

/// DoFilter4：内部边，改 p1..q1。
fn do_filter4(buf: &mut [u8], p: usize, step: usize) {
    let (p1, p0, q0, q1) = (
        tap(buf, p, step, -2),
        tap(buf, p, step, -1),
        tap(buf, p, step, 0),
        tap(buf, p, step, 1),
    );
    let a = 3 * (q0 - p0);
    let a1 = sclip2((a + 4) >> 3);
    let a2 = sclip2((a + 3) >> 3);
    let a3 = (a1 + 1) >> 1;
    set_tap(buf, p, step, -2, p1 + a3);
    set_tap(buf, p, step, -1, p0 + a2);
    set_tap(buf, p, step, 0, q0 - a1);
    set_tap(buf, p, step, 1, q1 - a3);
}

/// DoFilter6：宏块边，改 p2..q2。
fn do_filter6(buf: &mut [u8], p: usize, step: usize) {
    let p2 = tap(buf, p, step, -3);
    let p1 = tap(buf, p, step, -2);
    let p0 = tap(buf, p, step, -1);
    let q0 = tap(buf, p, step, 0);
    let q1 = tap(buf, p, step, 1);
    let q2 = tap(buf, p, step, 2);
    let a = sclip1(3 * (q0 - p0) + sclip1(p1 - q1));
    let a1 = (27 * a + 63) >> 7;
    let a2 = (18 * a + 63) >> 7;
    let a3 = (9 * a + 63) >> 7;
    set_tap(buf, p, step, -3, p2 + a3);
    set_tap(buf, p, step, -2, p1 + a2);
    set_tap(buf, p, step, -1, p0 + a1);
    set_tap(buf, p, step, 0, q0 - a1);
    set_tap(buf, p, step, 1, q1 - a2);
    set_tap(buf, p, step, 2, q2 - a3);
}

fn hev(buf: &[u8], p: usize, step: usize, thresh: i32) -> bool {
    let (p1, p0, q0, q1) = (
        tap(buf, p, step, -2),
        tap(buf, p, step, -1),
        tap(buf, p, step, 0),
        tap(buf, p, step, 1),
    );
    (p1 - p0).abs() > thresh || (q1 - q0).abs() > thresh
}

fn needs_filter(buf: &[u8], p: usize, step: usize, t: i32) -> bool {
    let (p1, p0, q0, q1) = (
        tap(buf, p, step, -2),
        tap(buf, p, step, -1),
        tap(buf, p, step, 0),
        tap(buf, p, step, 1),
    );
    4 * (p0 - q0).abs() + (p1 - q1).abs() <= t
}

fn needs_filter2(buf: &[u8], p: usize, step: usize, t: i32, it: i32) -> bool {
    let v: [i32; 8] = std::array::from_fn(|k| tap(buf, p, step, k as isize - 4));
    let [p3, p2, p1, p0, q0, q1, q2, q3] = v;
    if 4 * (p0 - q0).abs() + (p1 - q1).abs() > t {
        return false;
    }
    (p3 - p2).abs() <= it
        && (p2 - p1).abs() <= it
        && (p1 - p0).abs() <= it
        && (q3 - q2).abs() <= it
        && (q2 - q1).abs() <= it
        && (q1 - q0).abs() <= it
}

/// SimpleVFilter16 / SimpleHFilter16：`step` 跨边界，`advance` 沿边推进 16 次。
fn simple_filter(buf: &mut [u8], p: usize, step: usize, advance: usize, thresh: i32) {
    let thresh2 = 2 * thresh + 1;
    for i in 0..16 {
        let q = p + i * advance;
        if needs_filter(buf, q, step, thresh2) {
            do_filter2(buf, q, step);
        }
    }
}

#[derive(Clone, Copy)]
struct FilterParams {
    thresh2: i32,
    ithresh: i32,
    hev_thresh: i32,
}

impl FilterParams {
    fn new(thresh: i32, info: &FilterInfo) -> Self {
        FilterParams {
            thresh2: 2 * thresh + 1,
            ithresh: info.ilevel,
            hev_thresh: info.hev_thresh,
        }
    }
}

/// FilterLoop26（`mb_edge`）/ FilterLoop24：`geom = (起点, 跨边步长, 沿边步长, 长度)`。
fn filter_loop(
    buf: &mut [u8],
    geom: (usize, usize, usize, usize),
    fp: FilterParams,
    mb_edge: bool,
) {
    let (mut p, hstride, vstride, size) = geom;
    for _ in 0..size {
        if needs_filter2(buf, p, hstride, fp.thresh2, fp.ithresh) {
            if hev(buf, p, hstride, fp.hev_thresh) {
                do_filter2(buf, p, hstride);
            } else if mb_edge {
                do_filter6(buf, p, hstride);
            } else {
                do_filter4(buf, p, hstride);
            }
        }
        p += vstride;
    }
}

// ───────────────────────── YUV → RGB（upsampling.c / yuv.h）─────────────────────────

/// MultHi：`_mm_mulhi_epu16` 的模拟。
fn mult_hi(v: i32, coeff: i32) -> i32 {
    (v * coeff) >> 8
}

/// VP8Clip8：14 位定点（YUV_FIX2 = 6）结果钳到 8 位。
fn yuv_clip8(v: i32) -> u8 {
    if v & !0x3fff == 0 {
        (v >> 6) as u8
    } else if v < 0 {
        0
    } else {
        255
    }
}

fn yuv_to_rgb(y: i32, u: i32, v: i32) -> [u8; 3] {
    let yy = mult_hi(y, 19077);
    [
        yuv_clip8(yy + mult_hi(v, 26149) - 14234),
        yuv_clip8(yy - mult_hi(u, 6419) - mult_hi(v, 13320) + 8708),
        yuv_clip8(yy + mult_hi(u, 33050) - 17685),
    ]
}

/// fancy upsampling 的一个输出样本：近样本权 9、水平远 3、垂直远 3、对角 1，`(… + 8) >> 4`。
/// libwebp 的 UPSAMPLE_FUNC 用 `(diag + near) >> 1` 两步舍入，与这里逐位相同：
/// ⌊(⌊(a+3b+3c+d+8)/8⌋ + a)/2⌋ = ⌊(9a+3b+3c+d+8)/16⌋。
fn fancy_sample(a: u8, b: u8, c: u8, d: u8) -> i32 {
    (9 * i32::from(a) + 3 * i32::from(b) + 3 * i32::from(c) + i32::from(d) + 8) >> 4
}

/// 色度第 `i` 个输出位置的近、远样本下标（边界复制）。
fn near_far(i: usize, n: usize) -> (usize, usize) {
    let near = i >> 1;
    let far = if i & 1 == 1 {
        (near + 1).min(n - 1)
    } else {
        near.saturating_sub(1)
    };
    (near, far)
}

/// EmitFancyRGB + EmitAlphaRGB：整幅 fancy upsampling 转 RGB，alpha 平面原样写入。
fn yuv_to_rgba(p: &Vp8Planes, alpha: Option<&[u8]>) -> Vec<u8> {
    let (w, h) = (p.width, p.height);
    let uv_w = (w + 1) >> 1;
    let uv_h = (h + 1) >> 1;
    let mut out = vec![0u8; w * h * 4];
    for (j, row) in out.chunks_exact_mut(w * 4).enumerate() {
        let (ny, fy) = near_far(j, uv_h);
        let (un, uf) = (&p.u[ny * p.uv_stride..], &p.u[fy * p.uv_stride..]);
        let (vn, vf) = (&p.v[ny * p.uv_stride..], &p.v[fy * p.uv_stride..]);
        let yrow = &p.y[j * p.y_stride..j * p.y_stride + w];
        for (i, (dst, &yv)) in row.chunks_exact_mut(4).zip(yrow).enumerate() {
            let (nx, fx) = near_far(i, uv_w);
            let u = fancy_sample(un[nx], un[fx], uf[nx], uf[fx]);
            let v = fancy_sample(vn[nx], vn[fx], vf[nx], vf[fx]);
            let rgb = yuv_to_rgb(i32::from(yv), u, v);
            dst[..3].copy_from_slice(&rgb);
            dst[3] = alpha.map_or(255, |a| a[j * w + i]);
        }
    }
    out
}

// ───────────────────────── ALPH（alpha_dec.c / filters.c）─────────────────────────

/// 解 ALPH 块：头字节的压缩方式（0 未压缩 / 1 VP8L 绿色通道）、滤波方式，预处理位只校验不使用
/// （Chrome 不开 alpha 抖动）。
fn decode_alpha(alph: &[u8], w: usize, h: usize) -> Result<Vec<u8>, String> {
    if alph.len() <= 1 {
        return Err("ALPH 块过短".into());
    }
    let method = alph[0] & 3;
    let filter = (alph[0] >> 2) & 3;
    let pre_processing = (alph[0] >> 4) & 3;
    let reserved = alph[0] >> 6;
    if method > 1 || pre_processing > 1 || reserved != 0 {
        return Err("ALPH 头非法".into());
    }
    let data = &alph[1..];
    let mut plane = if method == 0 {
        if data.len() < w * h {
            return Err("ALPH 数据不足".into());
        }
        data[..w * h].to_vec()
    } else {
        decode_alpha_lossless(data, w, h)?
    };
    unfilter_plane(&mut plane, w, h, filter);
    Ok(plane)
}

/// WebPUnfilters：逐行反滤波，`prev` 为上一行已还原的结果（首行为 None）。
fn unfilter_plane(plane: &mut [u8], w: usize, h: usize, filter: u8) {
    if filter == 0 {
        return;
    }
    for y in 0..h {
        let (done, rest) = plane.split_at_mut(y * w);
        let prev = if y == 0 {
            None
        } else {
            Some(&done[(y - 1) * w..])
        };
        let row = &mut rest[..w];
        match filter {
            1 => unfilter_horizontal(prev, row),
            2 => unfilter_vertical(prev, row),
            _ => unfilter_gradient(prev, row),
        }
    }
}

fn unfilter_horizontal(prev: Option<&[u8]>, row: &mut [u8]) {
    let mut pred = prev.map_or(0, |p| p[0]);
    for v in row.iter_mut() {
        *v = pred.wrapping_add(*v);
        pred = *v;
    }
}

fn unfilter_vertical(prev: Option<&[u8]>, row: &mut [u8]) {
    match prev {
        None => unfilter_horizontal(None, row),
        Some(p) => {
            for (v, &t) in row.iter_mut().zip(p) {
                *v = t.wrapping_add(*v);
            }
        }
    }
}

fn unfilter_gradient(prev: Option<&[u8]>, row: &mut [u8]) {
    let Some(p) = prev else {
        unfilter_horizontal(None, row);
        return;
    };
    let mut top_left = i32::from(p[0]);
    let mut left = top_left;
    for (v, &t) in row.iter_mut().zip(p) {
        let top = i32::from(t);
        let pred = (left + top - top_left).clamp(0, 255);
        left = (i32::from(*v) + pred) & 0xff;
        top_left = top;
        *v = left as u8;
    }
}

/// VP8LDecodeAlphaHeader + VP8LDecodeAlphaImageStream：无头部的 VP8L 图像流，取绿色通道。
/// 只有一个调色板变换、无颜色缓存且红 / 蓝 / alpha 码都是单符号时 libwebp 走 8 位路径
/// （DecodeAlphaData），位流恰好读到末尾时也算成功；其余走 32 位路径。
fn decode_alpha_lossless(data: &[u8], w: usize, h: usize) -> Result<Vec<u8>, String> {
    let mut br = LBitReader::new(data);
    let stream = read_stream_header(&mut br, w, h, true)?;
    let is_8b = stream.transforms.len() == 1
        && matches!(stream.transforms[0], Transform::ColorIndexing { .. })
        && stream.meta.cache_bits == 0
        && stream.meta.groups.iter().flatten().all(|g| {
            g.trees[RED][0].bits == 0 && g.trees[BLUE][0].bits == 0 && g.trees[ALPHA][0].bits == 0
        });
    let pixels = decode_pixels(&mut br, &stream, is_8b)?;
    let pixels = apply_transforms(pixels, &stream.transforms, h);
    Ok(pixels.iter().map(|&p| (p >> 8) as u8).collect())
}

// ───────────────────────── VP8L 位读取与前缀码（bit_reader_utils / huffman_utils）─────────────────────────

/// VP8LBitReader：低位在前；读过末尾得 0 并记 eos。libwebp 的判据是 `pos == len && bit_pos > 64`
/// （64 位窗口已装入最后一个字节且消费超出窗口）：数据不少于 8 字节时等于「已消费位数 > 8·len」，
/// 少于 8 字节时窗口高位补 0，要消费超过 64 位才算 eos。
struct LBitReader<'a> {
    buf: &'a [u8],
    bit_pos: usize,
    eos: bool,
}

impl<'a> LBitReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        LBitReader {
            buf,
            bit_pos: 0,
            eos: false,
        }
    }

    /// VP8LPrefetchBits：从当前位置起的 32 位（末尾之外补 0）。
    fn prefetch(&self) -> u32 {
        let byte = self.bit_pos >> 3;
        let mut v = 0u64;
        for k in 0..5 {
            if let Some(&b) = self.buf.get(byte + k) {
                v |= u64::from(b) << (8 * k);
            }
        }
        (v >> (self.bit_pos & 7)) as u32
    }

    fn skip(&mut self, n: u32) {
        self.bit_pos += n as usize;
    }

    /// VP8LReadBits（n ≤ 24）。
    fn read_bits(&mut self, n: u32) -> u32 {
        if self.eos {
            return 0;
        }
        let v = self.prefetch() & ((1u32 << n) - 1);
        self.bit_pos += n as usize;
        if self.bit_pos > self.limit_bits() {
            self.eos = true;
        }
        v
    }

    fn limit_bits(&self) -> usize {
        self.buf.len().max(8) * 8
    }

    /// `(br->len - br->pos) * 8 + VP8L_LBITS`：libwebp 的 `pos` 是已装入 64 位预取窗口的
    /// 下一个字节（ShiftBytes 让窗口内已消费位数保持在 8 以下，`pos = min(len, 已读位 / 8 + 8)`），
    /// 所以这是从当前字节起剩余位数的上界。
    fn remaining_bits_bound(&self) -> u64 {
        let pos = (self.bit_pos / 8 + 8).min(self.buf.len());
        (self.buf.len() - pos) as u64 * 8 + 64
    }

    /// VP8LIsEndOfStream。
    fn is_eos(&self) -> bool {
        self.eos || self.bit_pos > self.limit_bits()
    }
}

#[derive(Clone, Copy, Default)]
struct HCode {
    bits: u8,
    value: u16,
}

const HUFFMAN_TABLE_BITS: u32 = 8;
const LENGTHS_TABLE_BITS: u32 = 7;
const MAX_ALLOWED_CODE_LENGTH: usize = 15;

/// GetNextKey：按位反转的规范码递增。
fn next_key(key: u32, len: usize) -> u32 {
    let mut step = 1u32 << (len - 1);
    while key & step != 0 {
        step >>= 1;
    }
    if step != 0 {
        (key & (step - 1)) + step
    } else {
        key
    }
}

/// ReplicateValue：`table[base + k * step] = code`，k 覆盖 `[0, end / step)`。
fn replicate(table: &mut [HCode], base: usize, step: usize, end: usize, code: HCode) {
    let mut cur = end;
    loop {
        cur -= step;
        table[base + cur] = code;
        if cur == 0 {
            break;
        }
    }
}

/// NextTableBitSize。
fn next_table_bit_size(count: &[i32; 16], len: usize, root_bits: usize) -> usize {
    let mut len = len;
    let mut left = 1i32 << (len - root_bits);
    while len < MAX_ALLOWED_CODE_LENGTH {
        left -= count[len];
        if left <= 0 {
            break;
        }
        len += 1;
        left <<= 1;
    }
    len - root_bits
}

/// BuildHuffmanTable：两级查找表；码长不构成完整前缀码（单符号除外）时返回 None。
fn build_huffman_table(root_bits: u32, code_lengths: &[u8]) -> Option<Vec<HCode>> {
    let root_bits = root_bits as usize;
    let mut count = [0i32; 16];
    for &l in code_lengths {
        if usize::from(l) > MAX_ALLOWED_CODE_LENGTH {
            return None;
        }
        count[usize::from(l)] += 1;
    }
    if count[0] as usize == code_lengths.len() {
        return None;
    }
    let mut offset = [0i32; 16];
    for len in 1..MAX_ALLOWED_CODE_LENGTH {
        if count[len] > (1 << len) {
            return None;
        }
        offset[len + 1] = offset[len] + count[len];
    }
    let mut sorted = vec![0u16; code_lengths.len()];
    for (symbol, &l) in code_lengths.iter().enumerate() {
        if l > 0 {
            let o = &mut offset[usize::from(l)];
            sorted[*o as usize] = symbol as u16;
            *o += 1;
        }
    }
    let mut total_size = 1usize << root_bits;
    let mut table = vec![HCode::default(); total_size];
    if offset[MAX_ALLOWED_CODE_LENGTH] == 1 {
        // 只有一个符号：0 位码。
        let code = HCode {
            bits: 0,
            value: sorted[0],
        };
        table.fill(code);
        return Some(table);
    }
    let mask = (total_size - 1) as u32;
    let mut low = u32::MAX;
    let mut key = 0u32;
    let mut num_nodes = 1i32;
    let mut num_open = 1i32;
    let mut table_off = 0usize;
    let mut table_size = total_size;
    let mut symbol = 0usize;
    let mut step = 2usize;
    let mut len = 1usize;
    while len <= root_bits {
        num_open <<= 1;
        num_nodes += num_open;
        num_open -= count[len];
        if num_open < 0 {
            return None;
        }
        while count[len] > 0 {
            let code = HCode {
                bits: len as u8,
                value: sorted[symbol],
            };
            symbol += 1;
            replicate(&mut table, key as usize, step, table_size, code);
            key = next_key(key, len);
            count[len] -= 1;
        }
        step <<= 1;
        len += 1;
    }
    // 二级表：len 从 root_bits + 1 继续到 15。
    step = 2;
    while len <= MAX_ALLOWED_CODE_LENGTH {
        num_open <<= 1;
        num_nodes += num_open;
        num_open -= count[len];
        if num_open < 0 {
            return None;
        }
        while count[len] > 0 {
            if key & mask != low {
                table_off += table_size;
                let table_bits = next_table_bit_size(&count, len, root_bits);
                table_size = 1 << table_bits;
                total_size += table_size;
                table.resize(total_size, HCode::default());
                low = key & mask;
                table[low as usize] = HCode {
                    bits: (table_bits + root_bits) as u8,
                    value: (table_off - low as usize) as u16,
                };
            }
            let code = HCode {
                bits: (len - root_bits) as u8,
                value: sorted[symbol],
            };
            symbol += 1;
            replicate(
                &mut table,
                table_off + ((key as usize) >> root_bits),
                step,
                table_size,
                code,
            );
            key = next_key(key, len);
            count[len] -= 1;
        }
        step <<= 1;
        len += 1;
    }
    if num_nodes != 2 * offset[MAX_ALLOWED_CODE_LENGTH] - 1 {
        return None;
    }
    Some(table)
}

/// ReadSymbol：根表 8 位，超长码跳到二级表。
fn read_symbol(table: &[HCode], br: &mut LBitReader<'_>) -> u32 {
    let val = br.prefetch();
    let mut idx = (val & ((1 << HUFFMAN_TABLE_BITS) - 1)) as usize;
    let nbits = i32::from(table[idx].bits) - HUFFMAN_TABLE_BITS as i32;
    if nbits > 0 {
        br.skip(HUFFMAN_TABLE_BITS);
        let val = br.prefetch();
        idx += usize::from(table[idx].value) + (val & ((1u32 << nbits) - 1)) as usize;
    }
    br.skip(u32::from(table[idx].bits));
    u32::from(table[idx].value)
}

const CODE_LENGTH_CODE_ORDER: [u8; 19] = [
    17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
];

/// ReadHuffmanCodeLengths：用码长码解出各符号码长（16 重复前一非零码长，17 / 18 重复 0）。
fn read_code_lengths(
    br: &mut LBitReader<'_>,
    cl: &[u8; 19],
    code_lengths: &mut [u8],
) -> Result<(), String> {
    let table = build_huffman_table(LENGTHS_TABLE_BITS, cl).ok_or("VP8L 码长码非法")?;
    let num_symbols = code_lengths.len();
    let mut max_symbol = if br.read_bits(1) == 1 {
        let length_nbits = 2 + 2 * br.read_bits(3);
        let max_symbol = 2 + br.read_bits(length_nbits) as usize;
        if max_symbol > num_symbols {
            return Err("VP8L 码长数目越界".into());
        }
        max_symbol
    } else {
        num_symbols
    };
    let mut symbol = 0usize;
    let mut prev_code_len = 8u8;
    while symbol < num_symbols {
        if max_symbol == 0 {
            break;
        }
        max_symbol -= 1;
        let entry = table[(br.prefetch() & ((1 << LENGTHS_TABLE_BITS) - 1)) as usize];
        br.skip(u32::from(entry.bits));
        let code_len = entry.value;
        if code_len < 16 {
            code_lengths[symbol] = code_len as u8;
            symbol += 1;
            if code_len != 0 {
                prev_code_len = code_len as u8;
            }
        } else {
            let slot = usize::from(code_len - 16);
            let extra_bits = [2u32, 3, 7][slot];
            let repeat_offset = [3usize, 3, 11][slot];
            let repeat = br.read_bits(extra_bits) as usize + repeat_offset;
            if symbol + repeat > num_symbols {
                return Err("VP8L 码长重复越界".into());
            }
            let length = if code_len == 16 { prev_code_len } else { 0 };
            code_lengths[symbol..symbol + repeat].fill(length);
            symbol += repeat;
        }
    }
    Ok(())
}

/// ReadHuffmanCode：简单码（1–2 个符号）或码长码描述的规范前缀码。
fn read_huffman_code(br: &mut LBitReader<'_>, alphabet_size: usize) -> Result<Vec<HCode>, String> {
    let mut code_lengths = vec![0u8; alphabet_size];
    if br.read_bits(1) == 1 {
        let num_symbols = br.read_bits(1) + 1;
        let first_symbol_len_code = br.read_bits(1);
        let s0 = br.read_bits(if first_symbol_len_code == 0 { 1 } else { 8 }) as usize;
        if let Some(l) = code_lengths.get_mut(s0) {
            *l = 1;
        }
        if num_symbols == 2 {
            let s1 = br.read_bits(8) as usize;
            if let Some(l) = code_lengths.get_mut(s1) {
                *l = 1;
            }
        }
    } else {
        let mut cl = [0u8; 19];
        let num_codes = br.read_bits(4) as usize + 4;
        for &i in CODE_LENGTH_CODE_ORDER.iter().take(num_codes) {
            cl[usize::from(i)] = br.read_bits(3) as u8;
        }
        read_code_lengths(br, &cl, &mut code_lengths)?;
    }
    if br.is_eos() {
        return Err("VP8L 前缀码被截断".into());
    }
    build_huffman_table(HUFFMAN_TABLE_BITS, &code_lengths).ok_or_else(|| "VP8L 前缀码非法".into())
}

// ───────────────────────── VP8L 解码（vp8l_dec.c / lossless.c）─────────────────────────

const GREEN: usize = 0;
const RED: usize = 1;
const BLUE: usize = 2;
const ALPHA: usize = 3;
const DIST: usize = 4;
const NUM_LITERAL_CODES: usize = 256;
const NUM_LENGTH_CODES: usize = 24;
const NUM_DISTANCE_CODES: usize = 40;
const MAX_CACHE_BITS: u32 = 11;
const ARGB_BLACK: u32 = 0xff00_0000;
const CODE_TO_PLANE: [u8; 120] = [
    0x18, 0x07, 0x17, 0x19, 0x28, 0x06, 0x27, 0x29, 0x16, 0x1a, 0x26, 0x2a, 0x38, 0x05, 0x37, 0x39,
    0x15, 0x1b, 0x36, 0x3a, 0x25, 0x2b, 0x48, 0x04, 0x47, 0x49, 0x14, 0x1c, 0x35, 0x3b, 0x46, 0x4a,
    0x24, 0x2c, 0x58, 0x45, 0x4b, 0x34, 0x3c, 0x03, 0x57, 0x59, 0x13, 0x1d, 0x56, 0x5a, 0x23, 0x2d,
    0x44, 0x4c, 0x55, 0x5b, 0x33, 0x3d, 0x68, 0x02, 0x67, 0x69, 0x12, 0x1e, 0x66, 0x6a, 0x22, 0x2e,
    0x54, 0x5c, 0x43, 0x4d, 0x65, 0x6b, 0x32, 0x3e, 0x78, 0x01, 0x77, 0x79, 0x53, 0x5d, 0x11, 0x1f,
    0x64, 0x6c, 0x42, 0x4e, 0x76, 0x7a, 0x21, 0x2f, 0x75, 0x7b, 0x31, 0x3f, 0x63, 0x6d, 0x52, 0x5e,
    0x00, 0x74, 0x7c, 0x41, 0x4f, 0x10, 0x20, 0x62, 0x6e, 0x30, 0x73, 0x7d, 0x51, 0x5f, 0x40, 0x72,
    0x7e, 0x61, 0x6f, 0x50, 0x71, 0x7f, 0x60, 0x70,
];

/// 一组 5 个前缀码：绿（含长度与颜色缓存）、红、蓝、alpha、距离。
struct HTreeGroup {
    trees: [Vec<HCode>; 5],
}

struct Meta {
    /// 下标为元前缀码图像里的组号；未被引用且做了重映射的组为 None（libwebp 只校验不保存）。
    groups: Vec<Option<HTreeGroup>>,
    huffman_image: Vec<u32>,
    huffman_bits: u32,
    huffman_xsize: usize,
    cache_bits: u32,
}

impl Meta {
    fn group(&self, x: usize, y: usize) -> Result<&HTreeGroup, String> {
        let index = if self.huffman_bits == 0 {
            0
        } else {
            self.huffman_image
                [(y >> self.huffman_bits) * self.huffman_xsize + (x >> self.huffman_bits)]
                as usize
        };
        self.groups
            .get(index)
            .and_then(Option::as_ref)
            .ok_or_else(|| "VP8L 前缀码组缺失".into())
    }
}

enum Transform {
    Predictor {
        bits: u32,
        xsize: usize,
        data: Vec<u32>,
    },
    CrossColor {
        bits: u32,
        xsize: usize,
        data: Vec<u32>,
    },
    SubtractGreen,
    ColorIndexing {
        bits: u32,
        xsize: usize,
        map: Vec<u32>,
    },
}

struct LosslessStream {
    /// 编码宽度（调色板打包后可能小于图像宽度）。
    width: usize,
    height: usize,
    transforms: Vec<Transform>,
    meta: Meta,
}

/// VP8LSubSampleSize。
fn subsample(size: usize, bits: u32) -> usize {
    (size + (1 << bits) - 1) >> bits
}

/// DecodeImageStream 的头部：变换（仅顶层）、颜色缓存位数与前缀码。
fn read_stream_header(
    br: &mut LBitReader<'_>,
    xsize: usize,
    ysize: usize,
    is_level0: bool,
) -> Result<LosslessStream, String> {
    let mut transforms = Vec::new();
    let mut seen = 0u32;
    let mut width = xsize;
    if is_level0 {
        while br.read_bits(1) == 1 {
            let t = read_transform(br, &mut width, ysize, &mut seen)?;
            transforms.push(t);
        }
    }
    let mut cache_bits = 0;
    if br.read_bits(1) == 1 {
        cache_bits = br.read_bits(4);
        if !(1..=MAX_CACHE_BITS).contains(&cache_bits) {
            return Err("VP8L 颜色缓存位数非法".into());
        }
    }
    let meta = read_huffman_codes(br, width, ysize, cache_bits, is_level0)?;
    Ok(LosslessStream {
        width,
        height: ysize,
        transforms,
        meta,
    })
}

/// 子图像（变换数据、元前缀码图像、调色板）：无变换、无元前缀码，读完后不得越过末尾。
fn decode_sub_image(
    br: &mut LBitReader<'_>,
    xsize: usize,
    ysize: usize,
) -> Result<Vec<u32>, String> {
    let stream = read_stream_header(br, xsize, ysize, false)?;
    let data = decode_pixels(br, &stream, false)?;
    if br.is_eos() {
        return Err("VP8L 子图像被截断".into());
    }
    Ok(data)
}

/// ReadTransform：每种变换最多一次；调色板变换改变后续编码宽度。
fn read_transform(
    br: &mut LBitReader<'_>,
    xsize: &mut usize,
    ysize: usize,
    seen: &mut u32,
) -> Result<Transform, String> {
    let ty = br.read_bits(2);
    if *seen & (1 << ty) != 0 {
        return Err("VP8L 变换重复".into());
    }
    *seen |= 1 << ty;
    let width = *xsize;
    match ty {
        0 | 1 => {
            let bits = 2 + br.read_bits(3);
            let data = decode_sub_image(br, subsample(width, bits), subsample(ysize, bits))?;
            Ok(if ty == 0 {
                Transform::Predictor {
                    bits,
                    xsize: width,
                    data,
                }
            } else {
                Transform::CrossColor {
                    bits,
                    xsize: width,
                    data,
                }
            })
        }
        2 => Ok(Transform::SubtractGreen),
        _ => {
            let num_colors = br.read_bits(8) as usize + 1;
            let bits = if num_colors > 16 {
                0
            } else if num_colors > 4 {
                1
            } else if num_colors > 2 {
                2
            } else {
                3
            };
            *xsize = subsample(width, bits);
            let palette = decode_sub_image(br, num_colors, 1)?;
            // ExpandColorMap：逐分量差分累加，尾部补 0（透明黑）。
            let mut map = vec![0u32; 1 << (8 >> bits)];
            map[0] = palette[0];
            for i in 1..num_colors {
                map[i] = add_pixels(palette[i], map[i - 1]);
            }
            Ok(Transform::ColorIndexing {
                bits,
                xsize: width,
                map,
            })
        }
    }
}

/// ReadHuffmanCodes：可选元前缀码图像，然后逐组读 5 个前缀码。
fn read_huffman_codes(
    br: &mut LBitReader<'_>,
    xsize: usize,
    ysize: usize,
    cache_bits: u32,
    allow_recursion: bool,
) -> Result<Meta, String> {
    let mut huffman_image = Vec::new();
    let mut huffman_bits = 0;
    let mut huffman_xsize = 0;
    let mut num_groups = 1usize;
    if allow_recursion && br.read_bits(1) == 1 {
        let precision = 2 + br.read_bits(3);
        huffman_xsize = subsample(xsize, precision);
        let huffman_ysize = subsample(ysize, precision);
        let image = decode_sub_image(br, huffman_xsize, huffman_ysize)?;
        huffman_image = image.iter().map(|&p| (p >> 8) & 0xffff).collect();
        num_groups = huffman_image
            .iter()
            .map(|&g| g as usize + 1)
            .max()
            .unwrap_or(1);
        huffman_bits = precision;
    }
    if br.is_eos() {
        return Err("VP8L 元前缀码被截断".into());
    }
    // ReadHuffmanCodesHelper：每组 5 个前缀码、每个至少 4 位，剩余位数（上界）不足
    // num_htree_groups_max × 20 即判为损坏，先于任何按组数的分配与读取。
    if br.remaining_bits_bound() < num_groups as u64 * 20 {
        return Err("VP8L 前缀码组数超出剩余数据".into());
    }
    // 组号过多（> 200 或多于元图像像素）时 libwebp 重映射，只保存被引用的组。
    let remap = num_groups > 200 || (huffman_bits > 0 && num_groups > huffman_image.len());
    let mut used = vec![huffman_bits == 0; num_groups];
    for &g in &huffman_image {
        used[g as usize] = true;
    }
    let cache_size = if cache_bits > 0 {
        1usize << cache_bits
    } else {
        0
    };
    let sizes = [
        NUM_LITERAL_CODES + NUM_LENGTH_CODES + cache_size,
        NUM_LITERAL_CODES,
        NUM_LITERAL_CODES,
        NUM_LITERAL_CODES,
        NUM_DISTANCE_CODES,
    ];
    let mut groups = Vec::with_capacity(num_groups);
    for &is_used in &used {
        let mut trees: [Vec<HCode>; 5] = Default::default();
        for (tree, &size) in trees.iter_mut().zip(sizes.iter()) {
            *tree = read_huffman_code(br, size)?;
        }
        groups.push(if is_used || !remap {
            Some(HTreeGroup { trees })
        } else {
            None
        });
    }
    Ok(Meta {
        groups,
        huffman_image,
        huffman_bits,
        huffman_xsize,
        cache_bits,
    })
}

/// GetCopyDistance / GetCopyLength。
fn copy_distance(symbol: u32, br: &mut LBitReader<'_>) -> usize {
    if symbol < 4 {
        return symbol as usize + 1;
    }
    let extra_bits = (symbol - 2) >> 1;
    let offset = (2 + (symbol & 1)) << extra_bits;
    (offset + br.read_bits(extra_bits)) as usize + 1
}

/// PlaneCodeToDistance：前 120 个距离码是二维邻域。
fn plane_code_to_distance(xsize: usize, plane_code: usize) -> usize {
    if plane_code > CODE_TO_PLANE.len() {
        return plane_code - CODE_TO_PLANE.len();
    }
    let dist_code = CODE_TO_PLANE[plane_code - 1];
    let yoffset = (dist_code >> 4) as isize;
    let xoffset = 8 - (dist_code & 0xf) as isize;
    let dist = yoffset * xsize as isize + xoffset;
    if dist >= 1 {
        dist as usize
    } else {
        1
    }
}

/// DecodeImageData（32 位路径）/ DecodeAlphaData（`lenient_eos`：8 位 alpha 路径，位流恰好读完也算成功）。
fn decode_pixels(
    br: &mut LBitReader<'_>,
    s: &LosslessStream,
    lenient_eos: bool,
) -> Result<Vec<u32>, String> {
    let (w, h) = (s.width, s.height);
    let total = w * h;
    let mut data = vec![0u32; total];
    let cache_bits = s.meta.cache_bits;
    let cache_size = if cache_bits > 0 {
        1usize << cache_bits
    } else {
        0
    };
    let mut cache = vec![0u32; cache_size];
    let hash_shift = 32 - cache_bits;
    let mut last_cached = 0usize;
    let len_code_limit = NUM_LITERAL_CODES + NUM_LENGTH_CODES;
    let truncated = || -> Result<Vec<u32>, String> { Err("VP8L 像素数据被截断".into()) };
    let (mut pos, mut col, mut row) = (0usize, 0usize, 0usize);
    while pos < total {
        if lenient_eos && br.is_eos() {
            break;
        }
        let g = s.meta.group(col, row)?;
        let code = read_symbol(&g.trees[GREEN], br) as usize;
        if code < NUM_LITERAL_CODES {
            let red = read_symbol(&g.trees[RED], br);
            let blue = read_symbol(&g.trees[BLUE], br);
            let alpha = read_symbol(&g.trees[ALPHA], br);
            if !lenient_eos && br.is_eos() {
                return truncated();
            }
            data[pos] = (alpha << 24) | (red << 16) | ((code as u32) << 8) | blue;
            pos += 1;
            col += 1;
            if col >= w {
                col = 0;
                row += 1;
            }
        } else if code < len_code_limit {
            let length = copy_distance((code - NUM_LITERAL_CODES) as u32, br);
            let dist_symbol = read_symbol(&g.trees[DIST], br);
            let dist_code = copy_distance(dist_symbol, br);
            let dist = plane_code_to_distance(w, dist_code);
            if !lenient_eos && br.is_eos() {
                return truncated();
            }
            if pos < dist || total - pos < length {
                return Err("VP8L 回溯引用越界".into());
            }
            let mut k = 0;
            while k < length {
                data[pos + k] = data[pos + k - dist];
                k += 1;
            }
            pos += length;
            col += length;
            while col >= w {
                col -= w;
                row += 1;
            }
        } else if code < len_code_limit + cache_size {
            if !lenient_eos && br.is_eos() {
                return truncated();
            }
            while last_cached < pos {
                let argb = data[last_cached];
                cache[(argb.wrapping_mul(0x1e35_a7bd) >> hash_shift) as usize] = argb;
                last_cached += 1;
            }
            data[pos] = cache[code - len_code_limit];
            pos += 1;
            col += 1;
            if col >= w {
                col = 0;
                row += 1;
            }
        } else {
            return Err("VP8L 符号非法".into());
        }
    }
    if br.is_eos() && (!lenient_eos || pos < total) {
        return truncated();
    }
    Ok(data)
}

/// VP8LAddPixels：逐分量模 256 相加。
fn add_pixels(a: u32, b: u32) -> u32 {
    let alpha_and_green = (a & 0xff00_ff00).wrapping_add(b & 0xff00_ff00);
    let red_and_blue = (a & 0x00ff_00ff) + (b & 0x00ff_00ff);
    (alpha_and_green & 0xff00_ff00) | (red_and_blue & 0x00ff_00ff)
}

/// Average2：逐分量向下取整平均。
fn average2(a: u32, b: u32) -> u32 {
    (((a ^ b) & 0xfefe_fefe) >> 1) + (a & b)
}

fn channel(c: u32, shift: u32) -> i32 {
    ((c >> shift) & 0xff) as i32
}

/// Select：比较曼哈顿距离，选上像素或左像素。
fn select(a: u32, b: u32, c: u32) -> u32 {
    let mut pa_minus_pb = 0;
    for shift in [24, 16, 8, 0] {
        let (ac, bc, cc) = (channel(a, shift), channel(b, shift), channel(c, shift));
        pa_minus_pb += (bc - cc).abs() - (ac - cc).abs();
    }
    if pa_minus_pb <= 0 {
        a
    } else {
        b
    }
}

fn pack_channels(f: impl Fn(u32) -> i32) -> u32 {
    let mut out = 0u32;
    for shift in [24, 16, 8, 0] {
        out |= (f(shift).clamp(0, 255) as u32) << shift;
    }
    out
}

/// ClampedAddSubtractFull：`clip(c0 + c1 − c2)`。
fn clamped_add_subtract_full(c0: u32, c1: u32, c2: u32) -> u32 {
    pack_channels(|s| channel(c0, s) + channel(c1, s) - channel(c2, s))
}

/// ClampedAddSubtractHalf：`clip(a + (a − c2) / 2)`，a 为 c0、c1 的平均，除法向零截断。
fn clamped_add_subtract_half(c0: u32, c1: u32, c2: u32) -> u32 {
    let ave = average2(c0, c1);
    pack_channels(|s| {
        let a = channel(ave, s);
        a + (a - channel(c2, s)) / 2
    })
}

/// VP8LPredictors：14 种预测（14、15 同模式 0）。
fn predict(mode: u32, left: u32, top: u32, top_left: u32, top_right: u32) -> u32 {
    match mode {
        1 => left,
        2 => top,
        3 => top_right,
        4 => top_left,
        5 => average2(average2(left, top_right), top),
        6 => average2(left, top_left),
        7 => average2(left, top),
        8 => average2(top_left, top),
        9 => average2(top, top_right),
        10 => average2(average2(left, top_left), average2(top, top_right)),
        11 => select(top, left, top_left),
        12 => clamped_add_subtract_full(left, top, top_left),
        13 => clamped_add_subtract_half(left, top, top_left),
        _ => ARGB_BLACK,
    }
}

/// PredictorInverseTransform：首行首像素加黑、其余加左；其余行首像素加上，其余按块模式。
/// 行末像素的「右上」正好是本行首像素（libwebp 连续内存布局下的行为）。
fn inverse_predictor(px: &mut [u32], w: usize, h: usize, bits: u32, modes: &[u32]) {
    if w == 0 || h == 0 {
        return;
    }
    px[0] = add_pixels(px[0], ARGB_BLACK);
    for x in 1..w {
        px[x] = add_pixels(px[x], px[x - 1]);
    }
    let tiles_per_row = subsample(w, bits);
    for y in 1..h {
        let row = y * w;
        px[row] = add_pixels(px[row], px[row - w]);
        let mode_row = (y >> bits) * tiles_per_row;
        for x in 1..w {
            let i = row + x;
            let mode = (modes[mode_row + (x >> bits)] >> 8) & 0xf;
            let pred = predict(mode, px[i - 1], px[i - w], px[i - w - 1], px[i - w + 1]);
            px[i] = add_pixels(px[i], pred);
        }
    }
}

/// ColorTransformDelta。
fn color_delta(pred: i8, color: i8) -> i32 {
    (i32::from(pred) * i32::from(color)) >> 5
}

/// ColorSpaceInverseTransform：红加 g2r·G，蓝加 g2b·G 与 r2b·（新）R。
fn inverse_cross_color(px: &mut [u32], w: usize, bits: u32, codes: &[u32]) {
    let tiles_per_row = subsample(w, bits);
    for (y, row) in px.chunks_exact_mut(w).enumerate() {
        let code_row = (y >> bits) * tiles_per_row;
        for (x, p) in row.iter_mut().enumerate() {
            let code = codes[code_row + (x >> bits)];
            let green_to_red = code as u8 as i8;
            let green_to_blue = (code >> 8) as u8 as i8;
            let red_to_blue = (code >> 16) as u8 as i8;
            let argb = *p;
            let green = (argb >> 8) as u8 as i8;
            let new_red = (channel(argb, 16) + color_delta(green_to_red, green)) & 0xff;
            let new_blue = (channel(argb, 0)
                + color_delta(green_to_blue, green)
                + color_delta(red_to_blue, new_red as u8 as i8))
                & 0xff;
            *p = (argb & 0xff00_ff00) | ((new_red as u32) << 16) | new_blue as u32;
        }
    }
}

/// VP8LAddGreenToBlueAndRed。
fn add_green(px: &mut [u32]) {
    for p in px.iter_mut() {
        let argb = *p;
        let green = (argb >> 8) & 0xff;
        let red_blue = ((argb & 0x00ff_00ff) + ((green << 16) | green)) & 0x00ff_00ff;
        *p = (argb & 0xff00_ff00) | red_blue;
    }
}

/// ColorIndexInverseTransform：从绿色通道取下标（bits > 0 时一像素打包 2 / 4 / 8 个下标，低位在前）。
fn inverse_color_indexing(
    src: &[u32],
    width: usize,
    height: usize,
    bits: u32,
    map: &[u32],
) -> Vec<u32> {
    let in_width = subsample(width, bits);
    let mut out = Vec::with_capacity(width * height);
    let bits_per_pixel = 8u32 >> bits;
    let mask = (1u32 << bits_per_pixel) - 1;
    let per_pixel = 1u32 << bits;
    for row in src.chunks_exact(in_width).take(height) {
        let pixels = row.iter().flat_map(|&packed_px| {
            let mut packed = (packed_px >> 8) & 0xff;
            (0..per_pixel).map(move |_| {
                let index = packed & mask;
                packed >>= bits_per_pixel;
                map[index as usize]
            })
        });
        out.extend(pixels.take(width));
    }
    out
}

/// ApplyInverseTransforms：按读取的逆序还原。
fn apply_transforms(mut px: Vec<u32>, transforms: &[Transform], height: usize) -> Vec<u32> {
    for t in transforms.iter().rev() {
        px = match t {
            Transform::Predictor { bits, xsize, data } => {
                inverse_predictor(&mut px, *xsize, height, *bits, data);
                px
            }
            Transform::CrossColor { bits, xsize, data } => {
                inverse_cross_color(&mut px, *xsize, *bits, data);
                px
            }
            Transform::SubtractGreen => {
                add_green(&mut px);
                px
            }
            Transform::ColorIndexing { bits, xsize, map } => {
                inverse_color_indexing(&px, *xsize, height, *bits, map)
            }
        };
    }
    px
}

/// VP8LDecodeHeader + VP8LDecodeImage：返回宽、高与 ARGB 像素。
fn decode_vp8l(data: &[u8]) -> Result<(usize, usize, Vec<u32>), String> {
    let mut br = LBitReader::new(data);
    if br.read_bits(8) != 0x2f {
        return Err("VP8L 签名错误".into());
    }
    let w = br.read_bits(14) as usize + 1;
    let h = br.read_bits(14) as usize + 1;
    br.read_bits(1); // alpha_is_used：只影响容器层的 ALPHA_FLAG
    if br.read_bits(3) != 0 || br.is_eos() {
        return Err("VP8L 头非法".into());
    }
    let stream = read_stream_header(&mut br, w, h, true)?;
    let pixels = decode_pixels(&mut br, &stream, false)?;
    Ok((w, h, apply_transforms(pixels, &stream.transforms, h)))
}

#[cfg(test)]
mod tests {
    use super::*;

    // 以下字节流均由程序生成（libwebp cwebp/img2webp 对合成图案编码，或手写位流），期望值取自
    // libwebp 1.6.0 解码结果再按 `ApplyAlphaMultiply` 预乘，对预乘后的 RGBA 字节算 FNV-1a 64。
    const VP8L_2X2: [u8; 36] = [
        0x52, 0x49, 0x46, 0x46, 0x1c, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x4c, 0x0f, 0x00, 0x00, 0x00, 0x2f, 0x01, 0x40, 0x00, 0x10, 0x98, 0xff, 0xf9, 0x9f, 0xff,
        0x03, 0xfe, 0x87, 0x26, 0x1d, 0x00,
    ];
    const LOSSY_OPAQUE: [u8; 498] = [
        0x52, 0x49, 0x46, 0x46, 0xea, 0x01, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x20, 0xde, 0x01, 0x00, 0x00, 0x10, 0x0b, 0x00, 0x9d, 0x01, 0x2a, 0x25, 0x00, 0x1d, 0x00,
        0x3e, 0xb1, 0x48, 0x9d, 0x49, 0xa7, 0x24, 0x22, 0xa1, 0x35, 0x58, 0x08, 0x00, 0xe0, 0x16,
        0x09, 0x6c, 0x00, 0x9d, 0x32, 0x84, 0x7b, 0x5c, 0x81, 0x2b, 0x3d, 0x31, 0x02, 0x05, 0xd5,
        0x54, 0xe0, 0x36, 0xd2, 0xf9, 0x80, 0xfd, 0x60, 0xf5, 0x8a, 0xf4, 0x61, 0xbc, 0x41, 0xe8,
        0x01, 0xfa, 0x93, 0xe9, 0x5b, 0xfb, 0x47, 0xf0, 0x9b, 0xfe, 0x18, 0x08, 0x39, 0x50, 0x2e,
        0x76, 0x12, 0xb7, 0x4b, 0x79, 0x4f, 0xec, 0x92, 0x4a, 0xd4, 0x51, 0xee, 0x19, 0x3e, 0x2c,
        0xa9, 0xca, 0x14, 0xcf, 0xb8, 0x6f, 0x1c, 0xfc, 0x6a, 0xfb, 0x02, 0x98, 0x00, 0xfe, 0xa2,
        0x5c, 0x3b, 0x6d, 0x5d, 0x92, 0x50, 0x5e, 0x25, 0xcb, 0x6a, 0x77, 0xea, 0xc0, 0x8f, 0x90,
        0x10, 0x5c, 0xc5, 0xe6, 0x6e, 0xa9, 0xbb, 0x16, 0x15, 0xa9, 0x32, 0x62, 0x0e, 0xa8, 0x17,
        0xba, 0x56, 0x84, 0xd5, 0xe4, 0x15, 0x7d, 0x27, 0x73, 0x37, 0xa0, 0x8a, 0x00, 0x19, 0x1f,
        0x73, 0xe2, 0x83, 0xff, 0xcf, 0x01, 0x63, 0xaa, 0xa0, 0xb2, 0xe7, 0xa1, 0x2a, 0xbf, 0x75,
        0x4e, 0x9a, 0x0d, 0xc3, 0x09, 0x18, 0xf4, 0x12, 0xf5, 0x19, 0x5d, 0x5a, 0xec, 0x37, 0xc5,
        0xcc, 0xdd, 0x5e, 0x77, 0xdd, 0x88, 0xb9, 0x18, 0x82, 0x56, 0xf1, 0x9d, 0xa3, 0x84, 0x7f,
        0xec, 0xe2, 0x10, 0x63, 0x27, 0x97, 0x84, 0x72, 0x8e, 0x8e, 0xc6, 0x7e, 0x88, 0xbf, 0xa3,
        0x08, 0x8c, 0x52, 0x4e, 0xcb, 0xab, 0x5e, 0x62, 0xb6, 0x84, 0x3c, 0xa7, 0xc3, 0xa4, 0x73,
        0x23, 0x8d, 0xf9, 0x95, 0x67, 0xac, 0xd8, 0xf9, 0x60, 0xbd, 0xc2, 0x10, 0xb5, 0x29, 0xb3,
        0x01, 0x5c, 0x30, 0x41, 0x64, 0x34, 0x8c, 0xff, 0xf9, 0xfc, 0xe2, 0xd5, 0xb9, 0xe7, 0x9f,
        0x96, 0x9f, 0xf4, 0xef, 0xe6, 0x5f, 0xfa, 0x9f, 0x4a, 0x87, 0x79, 0xed, 0x38, 0xbe, 0xde,
        0xda, 0xdd, 0x56, 0x51, 0x1f, 0xbc, 0xfe, 0xa9, 0x9e, 0x3b, 0xfc, 0xb2, 0xef, 0xfb, 0xda,
        0x5d, 0x20, 0xc4, 0xa0, 0x4f, 0xcd, 0x3d, 0xbc, 0x43, 0xb4, 0xbd, 0x53, 0x3c, 0x60, 0x0c,
        0x81, 0xb2, 0x73, 0xf8, 0x23, 0x74, 0x54, 0x5a, 0x3f, 0xed, 0x28, 0x67, 0xba, 0x1b, 0x5e,
        0x63, 0xc3, 0x55, 0xa5, 0x2f, 0xfe, 0x3e, 0xab, 0x5a, 0x59, 0xfd, 0x99, 0xbf, 0x96, 0x6b,
        0x86, 0xb6, 0x13, 0xd4, 0xb6, 0x3e, 0x4a, 0xf1, 0xf3, 0x02, 0xf6, 0x75, 0xb7, 0x7b, 0x9b,
        0x86, 0xee, 0xf8, 0xab, 0x70, 0x36, 0x0a, 0x1b, 0x0c, 0x4d, 0xe5, 0xfa, 0xf4, 0x67, 0x6f,
        0x8a, 0xbf, 0xe2, 0xaf, 0xdf, 0x80, 0xd1, 0xca, 0x3f, 0x24, 0x2d, 0x18, 0xd4, 0x9d, 0x6b,
        0xee, 0x5b, 0x8f, 0x19, 0xa2, 0x2e, 0x8d, 0xba, 0xc3, 0x0a, 0xbf, 0xba, 0x00, 0xb5, 0x3a,
        0x18, 0xd3, 0x9c, 0x3d, 0x4c, 0x34, 0x6c, 0x80, 0x6e, 0xd7, 0xf1, 0xf6, 0x60, 0xe8, 0x4b,
        0x68, 0xdc, 0x35, 0x75, 0xd2, 0xfa, 0xb1, 0x01, 0xad, 0x6a, 0xfe, 0xf3, 0x58, 0x4f, 0xab,
        0x09, 0x5f, 0xcb, 0xfd, 0xda, 0x66, 0x75, 0x9c, 0x6a, 0xf4, 0xc0, 0xa3, 0x42, 0x86, 0xfa,
        0xcd, 0x8f, 0x10, 0x15, 0xfb, 0x72, 0x3b, 0x11, 0x63, 0x7f, 0x85, 0x67, 0x1e, 0x3f, 0xcc,
        0xc9, 0x32, 0x31, 0x3e, 0x87, 0x26, 0x6e, 0x79, 0x5b, 0x58, 0x53, 0x81, 0x1f, 0x7a, 0x69,
        0x7c, 0xd0, 0xff, 0x3f, 0x5e, 0x5c, 0xc2, 0x05, 0x4c, 0x87, 0x6d, 0x61, 0x16, 0x6b, 0xd9,
        0x00, 0x00, 0x00,
    ];
    const LOSSY_SMALL_Q: [u8; 170] = [
        0x52, 0x49, 0x46, 0x46, 0xa2, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x20, 0x96, 0x00, 0x00, 0x00, 0xf0, 0x06, 0x00, 0x9d, 0x01, 0x2a, 0x13, 0x00, 0x11, 0x00,
        0x3f, 0x99, 0xb2, 0xd3, 0x62, 0x39, 0x2c, 0x2a, 0x26, 0x30, 0x18, 0x08, 0x03, 0x20, 0x33,
        0x09, 0x6c, 0x00, 0x9d, 0x32, 0x84, 0x7a, 0x78, 0xd1, 0xf5, 0xaa, 0x00, 0x19, 0x20, 0x00,
        0x33, 0xfd, 0x95, 0x73, 0x30, 0xfd, 0xee, 0x2a, 0x58, 0x59, 0x23, 0xab, 0x9f, 0x3a, 0x22,
        0xac, 0x17, 0x0f, 0x16, 0x0a, 0xe1, 0xab, 0x17, 0x00, 0x00, 0xee, 0x77, 0x7b, 0x63, 0xfb,
        0x84, 0xa8, 0x89, 0x10, 0x44, 0xd4, 0x69, 0x30, 0xd3, 0xec, 0x67, 0xeb, 0x5e, 0x98, 0x35,
        0x9b, 0x9f, 0xc4, 0xe7, 0x28, 0xf6, 0x0e, 0x28, 0x79, 0x0d, 0xb3, 0xa0, 0x4e, 0x34, 0x49,
        0xda, 0x0a, 0x99, 0x67, 0x49, 0xe9, 0x82, 0x5a, 0x30, 0xe5, 0xb0, 0x2e, 0xc5, 0xb4, 0x29,
        0x20, 0x57, 0xd9, 0x74, 0x79, 0x3b, 0x81, 0xb2, 0x38, 0xf2, 0x75, 0x24, 0x88, 0x64, 0xd0,
        0xd3, 0xd3, 0x74, 0x3e, 0x1a, 0x21, 0xe0, 0x36, 0x88, 0x7e, 0x98, 0xcf, 0x5c, 0x8e, 0x5b,
        0xf1, 0xff, 0x70, 0x00, 0x00,
    ];
    const LOSSY_ALPHA: [u8; 548] = [
        0x52, 0x49, 0x46, 0x46, 0x1c, 0x02, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x58, 0x0a, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x14, 0x00, 0x00,
        0x41, 0x4c, 0x50, 0x48, 0x72, 0x00, 0x00, 0x00, 0x01, 0xb9, 0x32, 0x44, 0xf4, 0x3f, 0xc0,
        0xa8, 0xb6, 0x6d, 0x25, 0xb7, 0x03, 0x11, 0x48, 0xc0, 0x98, 0x04, 0x94, 0xd4, 0x12, 0xc4,
        0xa0, 0x84, 0xce, 0xff, 0xff, 0xd8, 0x37, 0x1c, 0xee, 0x5a, 0x04, 0x88, 0x98, 0x80, 0x09,
        0xf0, 0x27, 0x54, 0x0b, 0x00, 0x34, 0xa0, 0xff, 0x80, 0xc1, 0xd3, 0x68, 0x9a, 0xc0, 0xf2,
        0x26, 0xf0, 0xa6, 0x74, 0x8a, 0x3c, 0xd1, 0xe0, 0x4d, 0x0a, 0xce, 0xb5, 0xd0, 0x9d, 0x33,
        0x7a, 0x75, 0xab, 0xdd, 0x69, 0xc0, 0xb2, 0x14, 0x9a, 0x06, 0x2c, 0x43, 0xfa, 0x20, 0x51,
        0x39, 0x05, 0x06, 0x57, 0x1a, 0x7c, 0x00, 0xb1, 0xc9, 0x64, 0x32, 0x69, 0xc0, 0xa5, 0x26,
        0x7c, 0xf2, 0xd8, 0x9b, 0x00, 0x4b, 0x03, 0x96, 0x33, 0xa2, 0x69, 0xc0, 0xb2, 0x14, 0x9a,
        0x06, 0xf7, 0x56, 0x50, 0x38, 0x20, 0x84, 0x01, 0x00, 0x00, 0x90, 0x09, 0x00, 0x9d, 0x01,
        0x2a, 0x21, 0x00, 0x15, 0x00, 0x3e, 0xd1, 0x60, 0xa3, 0x4d, 0xa8, 0x25, 0xa3, 0x22, 0x2a,
        0xb8, 0x0c, 0x01, 0x00, 0x1a, 0x09, 0x6c, 0x00, 0x9d, 0x32, 0x84, 0x73, 0xb7, 0xa2, 0x79,
        0x82, 0x53, 0xda, 0x62, 0x05, 0x3f, 0xdc, 0x0e, 0x77, 0x4e, 0x74, 0x0e, 0xb6, 0x3f, 0xd4,
        0x0f, 0x63, 0x3f, 0x2a, 0xaf, 0xd8, 0xef, 0x85, 0xaf, 0xf5, 0x15, 0xed, 0xe1, 0x82, 0x02,
        0xb9, 0x4d, 0x39, 0x86, 0x44, 0xc5, 0xd2, 0xea, 0x06, 0x9e, 0xf2, 0xf8, 0x14, 0x8d, 0xed,
        0xab, 0x63, 0xd5, 0x6e, 0x00, 0x00, 0xfe, 0x23, 0x32, 0xee, 0xc7, 0x08, 0x8d, 0x59, 0x40,
        0x54, 0x24, 0x09, 0xcb, 0x4d, 0xd4, 0x9a, 0xfc, 0xf4, 0x25, 0x86, 0x33, 0x82, 0x0c, 0x46,
        0x14, 0xbb, 0x89, 0x8b, 0x33, 0xc6, 0x9f, 0x43, 0xfa, 0x41, 0xfb, 0xb3, 0xa6, 0xc5, 0x91,
        0x18, 0x1a, 0x52, 0x27, 0x47, 0x26, 0x15, 0x31, 0x0f, 0x04, 0x1d, 0xd4, 0x55, 0xbd, 0x81,
        0x53, 0xc3, 0x1f, 0xd4, 0x7b, 0x93, 0x1f, 0xfe, 0x4c, 0xa3, 0x9a, 0xa4, 0x37, 0x54, 0xb1,
        0xe2, 0xb9, 0x63, 0xab, 0xd7, 0xab, 0x46, 0x0d, 0x51, 0xfc, 0xab, 0xa9, 0x30, 0x19, 0xa7,
        0xaf, 0x0b, 0xbe, 0xca, 0x79, 0x58, 0xcc, 0x4e, 0x7d, 0xdd, 0x15, 0xdc, 0x3c, 0x43, 0xe4,
        0xd2, 0xb8, 0x5d, 0x15, 0x1c, 0xe8, 0xce, 0x73, 0xa1, 0x7c, 0x5f, 0x1f, 0x58, 0xf1, 0x72,
        0xc2, 0x5f, 0xd6, 0x51, 0xfd, 0xf6, 0x26, 0x68, 0xf3, 0x4c, 0x59, 0xcd, 0xcc, 0xcd, 0x43,
        0x3a, 0x37, 0xf5, 0x25, 0x31, 0x77, 0xf3, 0x09, 0x71, 0xb9, 0x6c, 0x43, 0x9f, 0x73, 0x27,
        0xa1, 0xfd, 0x20, 0x87, 0x2d, 0xd9, 0xfa, 0xc0, 0x75, 0xa0, 0xc6, 0x6b, 0xf0, 0x60, 0xd7,
        0x02, 0x91, 0x8d, 0x24, 0x0a, 0x5a, 0x0e, 0x5a, 0xc2, 0x2d, 0xf5, 0xb2, 0xc0, 0xb3, 0x4f,
        0xfd, 0xb5, 0xb1, 0xd3, 0x86, 0x9f, 0xc5, 0x39, 0xca, 0xf5, 0xc8, 0xf4, 0x14, 0xc8, 0xb4,
        0x1a, 0xce, 0xa8, 0x3f, 0xc5, 0xa0, 0xff, 0x21, 0x46, 0x73, 0x7c, 0x3b, 0x28, 0x7b, 0x0f,
        0x7f, 0xff, 0x0f, 0x4f, 0xef, 0x8c, 0x14, 0x0f, 0x0c, 0x35, 0xbc, 0xa0, 0xe4, 0x32, 0xe9,
        0xcb, 0x65, 0x49, 0x37, 0x48, 0xf6, 0x0c, 0x43, 0xca, 0xc6, 0x81, 0x96, 0x3d, 0xe5, 0x1e,
        0x45, 0x55, 0x55, 0xdf, 0x4e, 0xb1, 0x37, 0x66, 0xf1, 0x11, 0x42, 0xca, 0x9d, 0x9c, 0xe3,
        0x21, 0xd1, 0xff, 0xfb, 0x18, 0x17, 0xe4, 0xef, 0x52, 0xf8, 0x7f, 0x83, 0xbb, 0xfc, 0xff,
        0xe0, 0xda, 0xb2, 0xd7, 0x9c, 0x1a, 0x6c, 0x7e, 0xf6, 0x32, 0x28, 0x6e, 0xe4, 0xbf, 0x3b,
        0x84, 0x1a, 0x19, 0x63, 0x51, 0x13, 0xe2, 0x56, 0xfe, 0x81, 0xfe, 0x85, 0xe2, 0xe4, 0xff,
        0x44, 0xda, 0xa5, 0x58, 0x20, 0x88, 0x00, 0x00,
    ];
    const ALPH_HORIZONTAL: [u8; 392] = [
        0x52, 0x49, 0x46, 0x46, 0x80, 0x01, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x58, 0x0a, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x0b, 0x00, 0x00,
        0x41, 0x4c, 0x50, 0x48, 0xc1, 0x00, 0x00, 0x00, 0x04, 0xff, 0x26, 0x25, 0x25, 0x25, 0x6b,
        0xdf, 0x25, 0x25, 0x25, 0xb2, 0x98, 0x25, 0x25, 0x25, 0xf9, 0x18, 0x25, 0x25, 0x25, 0x79,
        0xd1, 0x25, 0x25, 0x25, 0xc0, 0x8a, 0x25, 0x25, 0x25, 0x07, 0x43, 0x17, 0x25, 0x25, 0x87,
        0xc3, 0x25, 0x25, 0x25, 0xce, 0x7c, 0x25, 0x25, 0x25, 0x15, 0x35, 0x25, 0x17, 0x25, 0x95,
        0xb5, 0x25, 0x25, 0x25, 0xdc, 0x6e, 0x25, 0x25, 0x25, 0x23, 0x27, 0x25, 0x25, 0x17, 0xa3,
        0xa7, 0x25, 0x25, 0x25, 0xea, 0x60, 0x25, 0x25, 0x25, 0x31, 0x19, 0x25, 0x25, 0x25, 0xa3,
        0x99, 0x25, 0x25, 0x25, 0xf8, 0x52, 0x25, 0x25, 0x25, 0x3f, 0x0b, 0x25, 0x25, 0x25, 0x86,
        0x8b, 0x25, 0x25, 0x25, 0x06, 0x44, 0x25, 0x25, 0x25, 0x4d, 0xfd, 0x25, 0x25, 0x25, 0x94,
        0xb6, 0x17, 0x25, 0x25, 0x14, 0x36, 0x25, 0x25, 0x25, 0x5b, 0xef, 0x25, 0x25, 0x25, 0xa2,
        0xa8, 0x25, 0x17, 0x25, 0x22, 0x28, 0x25, 0x25, 0x25, 0x69, 0xe1, 0x25, 0x25, 0x25, 0xb0,
        0x9a, 0x25, 0x25, 0x17, 0x30, 0x1a, 0x25, 0x25, 0x25, 0x77, 0xd3, 0x25, 0x25, 0x25, 0xbe,
        0x8c, 0x25, 0x25, 0x25, 0x30, 0x0c, 0x25, 0x25, 0x25, 0x85, 0xc5, 0x25, 0x25, 0x25, 0xcc,
        0x7e, 0x25, 0x25, 0x25, 0x13, 0xfe, 0x25, 0x25, 0x25, 0x93, 0xb7, 0x25, 0x25, 0x25, 0xda,
        0x70, 0x25, 0x25, 0x25, 0x21, 0x29, 0x00, 0x56, 0x50, 0x38, 0x20, 0x98, 0x00, 0x00, 0x00,
        0x10, 0x03, 0x00, 0x9d, 0x01, 0x2a, 0x10, 0x00, 0x0c, 0x00, 0x02, 0x40, 0x38, 0x25, 0xb0,
        0x02, 0x74, 0xb7, 0x00, 0x4b, 0x00, 0x74, 0x9e, 0x79, 0x30, 0x03, 0x50, 0xb4, 0xc6, 0x7d,
        0xae, 0x2d, 0x40, 0x00, 0xfe, 0xbe, 0x86, 0x84, 0x6e, 0xfb, 0xcf, 0x12, 0x73, 0xda, 0x37,
        0x83, 0x5a, 0x83, 0x90, 0x36, 0x0c, 0x23, 0x26, 0x4f, 0x92, 0xd1, 0xf8, 0xc9, 0xcb, 0x70,
        0x4f, 0x80, 0x2a, 0x77, 0xe6, 0xd3, 0x8a, 0x72, 0xc1, 0x0e, 0x73, 0x91, 0x12, 0xae, 0xb5,
        0x18, 0xd9, 0x7c, 0x97, 0xe2, 0xdd, 0x61, 0x15, 0xc4, 0x9f, 0x30, 0xe6, 0x2c, 0x39, 0x73,
        0xd7, 0x0f, 0xbd, 0x9b, 0xf7, 0x74, 0x71, 0xff, 0xeb, 0x9f, 0xfa, 0xe5, 0xfe, 0xfc, 0xff,
        0xe7, 0xff, 0x4c, 0x87, 0xc0, 0xc0, 0x26, 0xc4, 0x69, 0xa9, 0xf8, 0x94, 0x7f, 0xf1, 0x90,
        0x12, 0x9b, 0xb0, 0xff, 0xbe, 0x7f, 0xd7, 0xb4, 0x6a, 0x7b, 0x8b, 0xce, 0xc3, 0xfc, 0x79,
        0xa7, 0x94, 0xfb, 0x1f, 0xff, 0xe8, 0x80, 0x11, 0x95, 0xef, 0x62, 0x97, 0x9f, 0x33, 0xec,
        0xa0, 0x00,
    ];
    const ALPH_VERTICAL: [u8; 392] = [
        0x52, 0x49, 0x46, 0x46, 0x80, 0x01, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x58, 0x0a, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x0b, 0x00, 0x00,
        0x41, 0x4c, 0x50, 0x48, 0xc1, 0x00, 0x00, 0x00, 0x08, 0xff, 0x26, 0x25, 0x25, 0x25, 0x6b,
        0xdf, 0x25, 0x25, 0x25, 0xb2, 0x98, 0x25, 0x25, 0x25, 0xf9, 0x18, 0x17, 0x17, 0x17, 0x6b,
        0xd1, 0x17, 0x17, 0x17, 0xb2, 0x8a, 0x17, 0x17, 0x17, 0xf9, 0x43, 0x17, 0x17, 0x17, 0x79,
        0xc3, 0x17, 0x17, 0x17, 0xc0, 0x7c, 0x17, 0x17, 0x17, 0x07, 0x35, 0x17, 0x17, 0x17, 0x87,
        0xb5, 0x17, 0x17, 0x17, 0xce, 0x6e, 0x17, 0x17, 0x17, 0x15, 0x27, 0x17, 0x17, 0x17, 0x95,
        0xa7, 0x17, 0x17, 0x17, 0xdc, 0x60, 0x17, 0x17, 0x17, 0x23, 0x19, 0x17, 0x17, 0x17, 0xa3,
        0x99, 0x17, 0x17, 0x17, 0xea, 0x52, 0x17, 0x17, 0x17, 0x31, 0x0b, 0x17, 0x17, 0x17, 0x78,
        0x8b, 0x17, 0x17, 0x17, 0xf8, 0x44, 0x17, 0x17, 0x17, 0x3f, 0xfd, 0x17, 0x17, 0x17, 0x86,
        0xb6, 0x17, 0x17, 0x17, 0x06, 0x36, 0x17, 0x17, 0x17, 0x4d, 0xef, 0x17, 0x17, 0x17, 0x94,
        0xa8, 0x17, 0x17, 0x17, 0x14, 0x28, 0x17, 0x17, 0x17, 0x5b, 0xe1, 0x17, 0x17, 0x17, 0xa2,
        0x9a, 0x17, 0x17, 0x17, 0x22, 0x1a, 0x17, 0x17, 0x17, 0x69, 0xd3, 0x17, 0x17, 0x17, 0xb0,
        0x8c, 0x17, 0x17, 0x17, 0x30, 0x0c, 0x17, 0x17, 0x17, 0x77, 0xc5, 0x17, 0x17, 0x17, 0xbe,
        0x7e, 0x17, 0x17, 0x17, 0x05, 0xfe, 0x17, 0x17, 0x17, 0x85, 0xb7, 0x17, 0x17, 0x17, 0xcc,
        0x70, 0x17, 0x17, 0x17, 0x13, 0x29, 0x00, 0x56, 0x50, 0x38, 0x20, 0x98, 0x00, 0x00, 0x00,
        0x10, 0x03, 0x00, 0x9d, 0x01, 0x2a, 0x10, 0x00, 0x0c, 0x00, 0x02, 0x40, 0x38, 0x25, 0xb0,
        0x02, 0x74, 0xb7, 0x00, 0x4b, 0x00, 0x74, 0x9e, 0x79, 0x30, 0x03, 0x50, 0xb4, 0xc6, 0x7d,
        0xae, 0x2d, 0x40, 0x00, 0xfe, 0xbe, 0x86, 0x84, 0x6e, 0xfb, 0xcf, 0x12, 0x73, 0xda, 0x37,
        0x83, 0x5a, 0x83, 0x90, 0x36, 0x0c, 0x23, 0x26, 0x4f, 0x92, 0xd1, 0xf8, 0xc9, 0xcb, 0x70,
        0x4f, 0x80, 0x2a, 0x77, 0xe6, 0xd3, 0x8a, 0x72, 0xc1, 0x0e, 0x73, 0x91, 0x12, 0xae, 0xb5,
        0x18, 0xd9, 0x7c, 0x97, 0xe2, 0xdd, 0x61, 0x15, 0xc4, 0x9f, 0x30, 0xe6, 0x2c, 0x39, 0x73,
        0xd7, 0x0f, 0xbd, 0x9b, 0xf7, 0x74, 0x71, 0xff, 0xeb, 0x9f, 0xfa, 0xe5, 0xfe, 0xfc, 0xff,
        0xe7, 0xff, 0x4c, 0x87, 0xc0, 0xc0, 0x26, 0xc4, 0x69, 0xa9, 0xf8, 0x94, 0x7f, 0xf1, 0x90,
        0x12, 0x9b, 0xb0, 0xff, 0xbe, 0x7f, 0xd7, 0xb4, 0x6a, 0x7b, 0x8b, 0xce, 0xc3, 0xfc, 0x79,
        0xa7, 0x94, 0xfb, 0x1f, 0xff, 0xe8, 0x80, 0x11, 0x95, 0xef, 0x62, 0x97, 0x9f, 0x33, 0xec,
        0xa0, 0x00,
    ];
    const ALPH_GRADIENT: [u8; 392] = [
        0x52, 0x49, 0x46, 0x46, 0x80, 0x01, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x58, 0x0a, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x0b, 0x00, 0x00,
        0x41, 0x4c, 0x50, 0x48, 0xc1, 0x00, 0x00, 0x00, 0x0c, 0xff, 0x26, 0x25, 0x25, 0x25, 0x6b,
        0xdf, 0x25, 0x25, 0x25, 0xb2, 0x98, 0x25, 0x25, 0x25, 0xf9, 0x18, 0x3c, 0x00, 0x00, 0x54,
        0xd1, 0x46, 0x00, 0x00, 0x9b, 0x8a, 0x8d, 0x00, 0x00, 0xe2, 0x43, 0x17, 0x00, 0x00, 0x62,
        0xc3, 0x54, 0x0d, 0x31, 0xa9, 0x7c, 0x9b, 0x00, 0x00, 0x00, 0x35, 0x59, 0x17, 0x00, 0x70,
        0xb5, 0x62, 0x00, 0x00, 0xb7, 0x6e, 0x92, 0x00, 0x00, 0x00, 0x27, 0x4b, 0x00, 0x17, 0x7e,
        0xa7, 0x70, 0x00, 0x16, 0xff, 0x60, 0x84, 0x00, 0x00, 0x0c, 0x19, 0x3d, 0x00, 0x00, 0xa3,
        0x99, 0x7e, 0x00, 0x08, 0xff, 0x52, 0x76, 0x00, 0x00, 0x1a, 0x0b, 0x2f, 0x00, 0x00, 0x61,
        0x8b, 0x8c, 0x00, 0x00, 0xe1, 0x44, 0x68, 0x00, 0x00, 0x28, 0xfd, 0x1a, 0x00, 0x00, 0x6f,
        0xb6, 0x17, 0x00, 0x00, 0x00, 0x36, 0x5a, 0x00, 0x00, 0x36, 0xef, 0x28, 0x38, 0x00, 0x7d,
        0xa8, 0x6f, 0x17, 0x00, 0x00, 0x28, 0x4c, 0x00, 0x00, 0x44, 0xe1, 0x36, 0x2a, 0x00, 0x8b,
        0x9a, 0x7d, 0x00, 0x17, 0x0b, 0x1a, 0x3e, 0x00, 0x00, 0x52, 0xd3, 0x44, 0x00, 0x00, 0x99,
        0x8c, 0x8b, 0x00, 0x00, 0x30, 0x0c, 0x30, 0x00, 0x00, 0x60, 0xc5, 0x52, 0x0f, 0x33, 0xa7,
        0x7e, 0x99, 0x00, 0x00, 0x00, 0xfe, 0x19, 0x00, 0x00, 0x6e, 0xb7, 0x60, 0x01, 0x25, 0xb5,
        0x70, 0x94, 0x00, 0x00, 0x00, 0x29, 0x00, 0x56, 0x50, 0x38, 0x20, 0x98, 0x00, 0x00, 0x00,
        0x10, 0x03, 0x00, 0x9d, 0x01, 0x2a, 0x10, 0x00, 0x0c, 0x00, 0x02, 0x40, 0x38, 0x25, 0xb0,
        0x02, 0x74, 0xb7, 0x00, 0x4b, 0x00, 0x74, 0x9e, 0x79, 0x30, 0x03, 0x50, 0xb4, 0xc6, 0x7d,
        0xae, 0x2d, 0x40, 0x00, 0xfe, 0xbe, 0x86, 0x84, 0x6e, 0xfb, 0xcf, 0x12, 0x73, 0xda, 0x37,
        0x83, 0x5a, 0x83, 0x90, 0x36, 0x0c, 0x23, 0x26, 0x4f, 0x92, 0xd1, 0xf8, 0xc9, 0xcb, 0x70,
        0x4f, 0x80, 0x2a, 0x77, 0xe6, 0xd3, 0x8a, 0x72, 0xc1, 0x0e, 0x73, 0x91, 0x12, 0xae, 0xb5,
        0x18, 0xd9, 0x7c, 0x97, 0xe2, 0xdd, 0x61, 0x15, 0xc4, 0x9f, 0x30, 0xe6, 0x2c, 0x39, 0x73,
        0xd7, 0x0f, 0xbd, 0x9b, 0xf7, 0x74, 0x71, 0xff, 0xeb, 0x9f, 0xfa, 0xe5, 0xfe, 0xfc, 0xff,
        0xe7, 0xff, 0x4c, 0x87, 0xc0, 0xc0, 0x26, 0xc4, 0x69, 0xa9, 0xf8, 0x94, 0x7f, 0xf1, 0x90,
        0x12, 0x9b, 0xb0, 0xff, 0xbe, 0x7f, 0xd7, 0xb4, 0x6a, 0x7b, 0x8b, 0xce, 0xc3, 0xfc, 0x79,
        0xa7, 0x94, 0xfb, 0x1f, 0xff, 0xe8, 0x80, 0x11, 0x95, 0xef, 0x62, 0x97, 0x9f, 0x33, 0xec,
        0xa0, 0x00,
    ];
    const LOSSLESS_RGBA: [u8; 1418] = [
        0x52, 0x49, 0x46, 0x46, 0x82, 0x05, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x4c, 0x76, 0x05, 0x00, 0x00, 0x2f, 0x27, 0x40, 0x07, 0x10, 0x01, 0x32, 0x69, 0x1b, 0xe8,
        0xbb, 0xfa, 0xd7, 0x5c, 0xa6, 0x20, 0xa2, 0xff, 0x0a, 0x93, 0x36, 0x60, 0x92, 0x8e, 0x5f,
        0xbc, 0xb8, 0xf2, 0x58, 0x75, 0x40, 0x26, 0x6d, 0x13, 0xff, 0x8a, 0xf7, 0xaf, 0x22, 0x06,
        0x9f, 0x6d, 0x24, 0x49, 0x4e, 0xfa, 0xd1, 0x96, 0x26, 0x00, 0xf2, 0x0f, 0x8a, 0x7a, 0x1b,
        0xad, 0x7c, 0xfa, 0x3f, 0x01, 0xa0, 0x02, 0xd8, 0x00, 0xb0, 0xce, 0x0f, 0x26, 0x80, 0x05,
        0x00, 0xf8, 0x40, 0x8b, 0xa7, 0x01, 0x37, 0x88, 0x20, 0x0b, 0x5a, 0x30, 0xa2, 0xb9, 0xd0,
        0xcc, 0x7c, 0x2c, 0x00, 0x11, 0xa2, 0xa6, 0xa3, 0x20, 0xb2, 0x00, 0xe0, 0x03, 0xe8, 0x00,
        0x88, 0xa8, 0xf6, 0xff, 0xec, 0xda, 0x56, 0xe6, 0xbd, 0x07, 0x6b, 0xdd, 0x45, 0x4e, 0x2a,
        0xe3, 0xae, 0x24, 0x7a, 0x34, 0x0a, 0x2c, 0x12, 0x4a, 0xc8, 0x59, 0x45, 0x9d, 0x73, 0x2a,
        0x82, 0x12, 0xb2, 0x7e, 0x9a, 0x9c, 0xb3, 0x5c, 0x6f, 0x2d, 0x79, 0xf7, 0xec, 0x43, 0x0b,
        0xff, 0x26, 0x46, 0x93, 0x0b, 0xc9, 0xc8, 0xf9, 0x60, 0x87, 0xd0, 0xc1, 0x22, 0x54, 0xc0,
        0xb6, 0x84, 0x06, 0x1e, 0xfe, 0x7e, 0xa6, 0x82, 0x25, 0x51, 0xb1, 0x84, 0xb4, 0x0a, 0x00,
        0x9d, 0xad, 0x5c, 0xdb, 0xd6, 0x8e, 0xbd, 0xda, 0xcf, 0xfb, 0xe5, 0x8f, 0x6d, 0xdb, 0xb6,
        0x8d, 0xde, 0xbc, 0x01, 0xbb, 0x4b, 0x67, 0x3b, 0x97, 0x91, 0xd2, 0x46, 0x95, 0xd6, 0xb6,
        0x93, 0x63, 0x9f, 0x6f, 0xf8, 0x85, 0x3c, 0xed, 0xff, 0xe1, 0xe6, 0x33, 0xb3, 0xd3, 0x6d,
        0x7e, 0xd5, 0x4e, 0x6d, 0xbb, 0x3d, 0xd9, 0x38, 0xe5, 0x5a, 0xdb, 0xb6, 0xcd, 0x53, 0xf2,
        0x07, 0xd4, 0xb6, 0xce, 0xc6, 0x95, 0x47, 0xdb, 0xde, 0x99, 0x18, 0xa7, 0xed, 0x24, 0x69,
        0xeb, 0x20, 0x92, 0x24, 0x45, 0x4a, 0x01, 0xe7, 0xdf, 0xdc, 0x93, 0x88, 0x83, 0x8e, 0x8f,
        0x5e, 0x60, 0xe0, 0xb6, 0x6d, 0x23, 0x35, 0x76, 0x6f, 0x4f, 0xe7, 0x13, 0xc4, 0x0f, 0x90,
        0x5c, 0x15, 0x92, 0x32, 0x42, 0x72, 0x5c, 0x48, 0x72, 0x0a, 0xc9, 0xc8, 0x3a, 0x5c, 0x13,
        0x3e, 0x21, 0xf1, 0x09, 0x09, 0xb7, 0x48, 0xbc, 0x46, 0xc2, 0x0d, 0xf2, 0x47, 0xfc, 0x8c,
        0x84, 0xbf, 0x48, 0x04, 0x12, 0xac, 0x91, 0xe8, 0x8e, 0x5c, 0xe6, 0x7d, 0x16, 0x92, 0xca,
        0x43, 0x72, 0x43, 0x48, 0xaa, 0x0d, 0xc9, 0x79, 0x21, 0x89, 0x9f, 0x1b, 0xc7, 0xe2, 0x13,
        0x19, 0x12, 0x45, 0x24, 0x7c, 0x45, 0xe2, 0x0b, 0x42, 0xc0, 0x04, 0x80, 0xf5, 0x3a, 0xfc,
        0x03, 0x21, 0x07, 0x5b, 0x07, 0x84, 0xe4, 0x88, 0x90, 0x94, 0x94, 0xaf, 0xd7, 0x60, 0x56,
        0xc2, 0xaf, 0x41, 0xd0, 0x18, 0x04, 0xce, 0x0e, 0xce, 0x43, 0x1c, 0x44, 0x40, 0x04, 0x4e,
        0x0c, 0x5c, 0x55, 0xd7, 0xa0, 0x8f, 0x40, 0x01, 0x08, 0x1a, 0x63, 0x07, 0xfd, 0x23, 0x1d,
        0x9a, 0x00, 0x00, 0x0e, 0xef, 0xc4, 0x7c, 0xe0, 0x2f, 0x6e, 0x5f, 0x23, 0x8a, 0x99, 0x25,
        0x98, 0x75, 0x8c, 0xf1, 0xfa, 0xc8, 0x30, 0xd2, 0x04, 0x70, 0x77, 0x12, 0xc0, 0xd5, 0x13,
        0xa3, 0x19, 0x06, 0x96, 0x4c, 0x30, 0x87, 0x08, 0x55, 0x4d, 0x00, 0x02, 0xcd, 0xf0, 0xfe,
        0x58, 0x96, 0xb1, 0x64, 0x30, 0x38, 0x3a, 0x4d, 0x89, 0x08, 0x60, 0x8c, 0x25, 0x83, 0x22,
        0x8d, 0xe9, 0xc0, 0x01, 0x8c, 0xc7, 0x80, 0xcb, 0x35, 0x81, 0x62, 0x1d, 0x09, 0x4c, 0x09,
        0x15, 0xc6, 0xb2, 0x2c, 0xd9, 0xc0, 0x10, 0xc8, 0xa5, 0xbb, 0x7a, 0xaa, 0x23, 0x14, 0x47,
        0x28, 0x76, 0x50, 0x8d, 0xe1, 0x8a, 0x7f, 0x5a, 0x8a, 0x24, 0x98, 0x21, 0xf4, 0xc1, 0x20,
        0x68, 0x8c, 0x17, 0x67, 0x33, 0x71, 0xd4, 0x49, 0x00, 0x4f, 0x02, 0x74, 0xd8, 0xbd, 0x8b,
        0x1e, 0x0d, 0x81, 0xf3, 0xa2, 0xf7, 0x9e, 0x60, 0x7f, 0x2b, 0x32, 0x4e, 0xf8, 0x6f, 0x63,
        0xdb, 0x57, 0x7f, 0x22, 0x20, 0xe3, 0x1f, 0x00, 0x70, 0xcf, 0xb4, 0x81, 0xfa, 0x12, 0xad,
        0x5c, 0x27, 0x39, 0xe3, 0x40, 0x20, 0xc6, 0x0d, 0x0b, 0x11, 0x03, 0x62, 0x88, 0xbf, 0xe0,
        0xb3, 0x21, 0x3a, 0x9f, 0xb8, 0x49, 0xf4, 0xc7, 0xe7, 0xd3, 0x87, 0xbb, 0xfb, 0x58, 0xf4,
        0xc6, 0x59, 0xad, 0x4e, 0x14, 0xa8, 0x55, 0x91, 0xf1, 0xf4, 0xcf, 0x37, 0x21, 0x60, 0x5b,
        0x8c, 0x58, 0x12, 0xa3, 0xfd, 0x91, 0x81, 0x54, 0xa4, 0xb5, 0x26, 0x22, 0x20, 0x63, 0x0e,
        0x00, 0x24, 0x10, 0xd6, 0x33, 0x38, 0x10, 0x11, 0xe1, 0xba, 0x60, 0xf2, 0x78, 0x1f, 0x9b,
        0x34, 0x19, 0xeb, 0xd6, 0x33, 0x51, 0xdc, 0xb1, 0x29, 0x4d, 0x56, 0x92, 0x40, 0xeb, 0x96,
        0xa1, 0x01, 0x48, 0x6b, 0x9c, 0x44, 0xa2, 0x4e, 0xda, 0x00, 0xbe, 0xc9, 0xe6, 0x26, 0x98,
        0x9b, 0x65, 0x63, 0x0d, 0x88, 0xcc, 0x0e, 0x0a, 0x9b, 0x58, 0xdb, 0xd2, 0x45, 0x8f, 0x59,
        0xef, 0x3d, 0x03, 0xdc, 0xf1, 0x82, 0x24, 0x18, 0x31, 0xcb, 0xc6, 0x1c, 0x88, 0x08, 0x69,
        0xc0, 0x20, 0x19, 0x4d, 0x8c, 0x35, 0xcd, 0xf6, 0xa2, 0x02, 0x64, 0xe0, 0xb5, 0x4d, 0x75,
        0x24, 0x17, 0xab, 0xde, 0x33, 0x8a, 0xd7, 0x80, 0xea, 0x33, 0xec, 0xd4, 0xdc, 0x39, 0x24,
        0x6f, 0xcb, 0xe5, 0x94, 0xa8, 0x40, 0x30, 0x86, 0x53, 0x86, 0xef, 0x04, 0xdf, 0x6d, 0x31,
        0x6c, 0xde, 0x03, 0x99, 0x19, 0x30, 0x9f, 0x6f, 0xdd, 0x0b, 0x99, 0xb5, 0x68, 0xe0, 0xbe,
        0x3d, 0xff, 0x50, 0xf8, 0x94, 0x2a, 0xfe, 0x8d, 0x13, 0x74, 0x27, 0xd1, 0x5c, 0x23, 0x38,
        0x3e, 0x7b, 0x86, 0xab, 0xc0, 0x41, 0x46, 0xa4, 0x6c, 0x73, 0x82, 0xc8, 0x00, 0x41, 0x85,
        0x30, 0xc0, 0xb2, 0x6e, 0x89, 0x18, 0xa8, 0x3a, 0x5c, 0x20, 0x8d, 0x91, 0x64, 0xb6, 0xc8,
        0xb0, 0xe7, 0xaa, 0xaa, 0x50, 0x60, 0x93, 0xad, 0x27, 0x2b, 0x91, 0x01, 0x74, 0xcb, 0x64,
        0xc6, 0x55, 0x15, 0x04, 0xfc, 0x30, 0x1b, 0xdb, 0x8b, 0xeb, 0xc7, 0x89, 0x01, 0x1d, 0x17,
        0x41, 0x27, 0xa3, 0xda, 0x84, 0x2b, 0xb3, 0xa9, 0x36, 0x30, 0xeb, 0x99, 0x18, 0xaa, 0xee,
        0x04, 0xbc, 0x30, 0x27, 0x41, 0x51, 0x20, 0x93, 0x3d, 0x16, 0x35, 0x77, 0x08, 0x09, 0xa4,
        0x32, 0x59, 0xb2, 0x66, 0x01, 0x66, 0xf6, 0x0d, 0x7b, 0x94, 0x39, 0x8f, 0x56, 0x2e, 0xf4,
        0x3d, 0x58, 0x26, 0x1b, 0x3c, 0x6a, 0x0e, 0x5c, 0x18, 0xe0, 0xd9, 0x2a, 0x07, 0x29, 0x7f,
        0x18, 0x55, 0x57, 0x2b, 0x38, 0x51, 0xad, 0x36, 0x1c, 0x2f, 0x08, 0x84, 0x77, 0xa1, 0xf8,
        0xd4, 0x20, 0xbc, 0x0a, 0xc5, 0xaf, 0xa9, 0xc2, 0xdf, 0x68, 0xc7, 0xd2, 0x36, 0x75, 0x5d,
        0xc1, 0x9e, 0xfb, 0xd8, 0x47, 0xd4, 0x56, 0xf4, 0xfb, 0x78, 0xdf, 0x20, 0x3c, 0x0a, 0xdd,
        0xe1, 0x5c, 0xe8, 0xff, 0x69, 0xbe, 0x16, 0x39, 0xea, 0x55, 0x95, 0x72, 0xd1, 0xa0, 0x5c,
        0x56, 0x49, 0x20, 0x5d, 0xc6, 0x32, 0x96, 0x0c, 0x1b, 0x70, 0xb8, 0x4e, 0xf3, 0x0a, 0x48,
        0x41, 0x57, 0x24, 0x57, 0x13, 0x68, 0x06, 0x24, 0x18, 0x75, 0x59, 0x96, 0x65, 0xec, 0x04,
        0x78, 0xe8, 0x57, 0x10, 0x1e, 0xb0, 0xaa, 0x27, 0x1e, 0x11, 0xb8, 0x32, 0xff, 0x16, 0x18,
        0x09, 0x74, 0xc7, 0xb2, 0x8c, 0x0d, 0xdc, 0x79, 0x81, 0x04, 0x1c, 0x04, 0x5c, 0x0c, 0x52,
        0xd1, 0x49, 0x60, 0xd7, 0xf2, 0x04, 0x06, 0xa1, 0x0f, 0xc6, 0x1b, 0x93, 0x61, 0x27, 0xc0,
        0x3e, 0xe8, 0x0a, 0xdb, 0xb7, 0xd1, 0x71, 0x3e, 0x3f, 0xfb, 0x75, 0x8b, 0x00, 0xca, 0xa7,
        0xbf, 0x30, 0xc6, 0x49, 0x3f, 0xa4, 0x0d, 0xd6, 0x9f, 0xa2, 0x11, 0x2d, 0x88, 0xde, 0xe2,
        0x0f, 0xbe, 0xf0, 0x96, 0x6d, 0x3d, 0x6a, 0x0d, 0x1c, 0xff, 0xfb, 0xc9, 0x73, 0xb5, 0xca,
        0x77, 0x6f, 0xf5, 0x85, 0xaf, 0x5c, 0xe7, 0xa9, 0xe7, 0xb5, 0xca, 0x49, 0x03, 0xc6, 0xf3,
        0xdd, 0xd2, 0xee, 0x7b, 0xe2, 0x88, 0x74, 0x20, 0x00, 0x1c, 0x4f, 0xdb, 0xf7, 0xab, 0xec,
        0x59, 0x91, 0x35, 0xea, 0x4f, 0x57, 0xe5, 0x25, 0x5a, 0xbd, 0xc9, 0x70, 0xce, 0x7a, 0x9d,
        0x10, 0xbb, 0x26, 0xc6, 0xae, 0x89, 0x11, 0xf3, 0x88, 0x91, 0xb6, 0x26, 0x0d, 0xe2, 0x50,
        0xfc, 0x9f, 0xa0, 0xd1, 0xbb, 0xf1, 0x99, 0xfe, 0x99, 0x0e, 0xd2, 0x48, 0x85, 0x59, 0xb2,
        0x56, 0xe8, 0xdd, 0x3a, 0x4b, 0xf8, 0x06, 0x4d, 0x66, 0xcd, 0x96, 0xf0, 0xab, 0x5b, 0x27,
        0xb4, 0x62, 0x90, 0x4e, 0xfa, 0x1a, 0x6f, 0xc0, 0x64, 0xad, 0x66, 0x04, 0xc2, 0x3a, 0xde,
        0x81, 0x80, 0xd9, 0x84, 0xaa, 0x7f, 0x67, 0xd6, 0x99, 0x48, 0x74, 0x2f, 0x71, 0xd2, 0xc9,
        0x1c, 0xfe, 0x45, 0xb7, 0x6e, 0x1b, 0x06, 0xd2, 0x80, 0x88, 0x74, 0x92, 0xc0, 0xdd, 0x7d,
        0x32, 0xa6, 0xac, 0xbb, 0x6d, 0x32, 0x7e, 0xc9, 0xec, 0xdd, 0x34, 0x31, 0xb5, 0xde, 0xbb,
        0x11, 0x8c, 0x64, 0x5c, 0x11, 0x08, 0x11, 0xaf, 0xad, 0x35, 0xc8, 0x6d, 0xad, 0x25, 0xaa,
        0xd7, 0x98, 0x62, 0xb7, 0xaa, 0x5a, 0xec, 0x2b, 0x78, 0x56, 0xff, 0xc3, 0x09, 0x8e, 0x4f,
        0xa2, 0xe7, 0xb3, 0x10, 0xf8, 0x8c, 0x71, 0x76, 0x04, 0xaf, 0xf2, 0xa3, 0x1c, 0x37, 0x90,
        0xa5, 0xf8, 0x8c, 0x29, 0xfe, 0x03, 0xaa, 0xff, 0xb0, 0xe2, 0xb9, 0xa4, 0x3a, 0xed, 0xd9,
        0x3e, 0xff, 0x24, 0x30, 0x46, 0x74, 0x56, 0x08, 0x3e, 0xcf, 0x62, 0xd8, 0xb3, 0x10, 0x3d,
        0xe3, 0xf9, 0x95, 0x67, 0x68, 0x20, 0x90, 0x4a, 0x93, 0x86, 0x64, 0xcc, 0x32, 0xb3, 0xde,
        0xb3, 0x40, 0x73, 0xa6, 0x03, 0x9a, 0xb0, 0x9e, 0xe1, 0x1e, 0x4f, 0x93, 0x96, 0xc0, 0x02,
        0x0c, 0xfd, 0x1b, 0x76, 0x29, 0x40, 0xda, 0xc7, 0x32, 0x59, 0x32, 0x16, 0x81, 0xf5, 0x6e,
        0x9f, 0x2b, 0xe3, 0x35, 0x69, 0x4d, 0x12, 0x44, 0x78, 0xc2, 0x55, 0x15, 0x0e, 0x11, 0xf9,
        0x98, 0x7d, 0x82, 0x5f, 0x58, 0x9f, 0xbe, 0xc8, 0x74, 0x40, 0x17, 0x37, 0x9f, 0xf9, 0x69,
        0x76, 0xff, 0x28, 0xad, 0x25, 0x12, 0x19, 0x06, 0xb3, 0xcc, 0xcd, 0xb0, 0xd4, 0x43, 0xd0,
        0x66, 0x10, 0x26, 0x59, 0xef, 0xfd, 0x67, 0xc6, 0xc7, 0xad, 0xb5, 0x86, 0x3f, 0x09, 0x42,
        0x30, 0xeb, 0x5f, 0xaa, 0xbb, 0xbb, 0x78, 0x6b,
    ];
    const PALETTE_2: [u8; 66] = [
        0x52, 0x49, 0x46, 0x46, 0x3a, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x4c, 0x2d, 0x00, 0x00, 0x00, 0x2f, 0x0c, 0x80, 0x01, 0x10, 0x0f, 0x30, 0x61, 0x53, 0x33,
        0x97, 0x07, 0xfb, 0x0c, 0x78, 0x28, 0x8a, 0x24, 0xa9, 0xb9, 0x44, 0x14, 0x40, 0xf1, 0x43,
        0x47, 0x16, 0xcc, 0x33, 0xf9, 0xc1, 0x09, 0x36, 0x22, 0xfa, 0x1f, 0xd3, 0xdf, 0xb0, 0x5c,
        0x36, 0x23, 0xfe, 0xf4, 0x18, 0x00,
    ];
    const PALETTE_4: [u8; 104] = [
        0x52, 0x49, 0x46, 0x46, 0x60, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x4c, 0x53, 0x00, 0x00, 0x00, 0x2f, 0x0a, 0x00, 0x02, 0x10, 0x1f, 0x20, 0x10, 0x20, 0x53,
        0x5e, 0x7c, 0x78, 0x21, 0x24, 0x20, 0x9c, 0x72, 0x55, 0x75, 0x55, 0x20, 0x40, 0xf8, 0x1f,
        0x50, 0x64, 0x40, 0x91, 0x40, 0x20, 0x09, 0x75, 0xb3, 0x55, 0x03, 0xc8, 0x53, 0xbf, 0x02,
        0xd3, 0x00, 0x00, 0x9a, 0x30, 0x13, 0x75, 0x55, 0xf2, 0x6a, 0xb3, 0xad, 0x1b, 0x50, 0xdf,
        0xf3, 0x08, 0x78, 0xca, 0x4e, 0xf6, 0x8d, 0x88, 0xfe, 0xc7, 0x5a, 0xc1, 0x6f, 0xce, 0x36,
        0x1a, 0xc7, 0xcc, 0x53, 0xaf, 0x4b, 0xfc, 0x0f, 0xfd, 0x1e, 0xfd, 0xaa, 0x02, 0x00,
    ];
    const PALETTE_16: [u8; 152] = [
        0x52, 0x49, 0x46, 0x46, 0x90, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x4c, 0x83, 0x00, 0x00, 0x00, 0x2f, 0x0e, 0x40, 0x01, 0x10, 0x7f, 0x60, 0x90, 0x6d, 0xa4,
        0xf7, 0x38, 0x7f, 0x99, 0xf7, 0xa8, 0xc3, 0x50, 0x8c, 0xb4, 0x8d, 0xf4, 0xb4, 0xf4, 0xd4,
        0xcd, 0xbf, 0x89, 0xa7, 0x06, 0xd9, 0x46, 0x7a, 0x81, 0xf3, 0x9a, 0x3f, 0xc4, 0x0b, 0x54,
        0x80, 0x20, 0xdb, 0xe6, 0xa8, 0x1f, 0x59, 0x55, 0xe3, 0xee, 0x0e, 0x18, 0xaa, 0xec, 0xb7,
        0xdf, 0x57, 0x41, 0x50, 0xb5, 0x9f, 0xdf, 0xaf, 0x0a, 0x30, 0x30, 0xad, 0xad, 0xbd, 0x49,
        0x7a, 0xe8, 0xe8, 0x0c, 0x81, 0x43, 0xf7, 0x0d, 0xa2, 0xa9, 0x8a, 0x49, 0x58, 0x82, 0x0d,
        0xb0, 0x51, 0x6c, 0x10, 0x85, 0xfd, 0x55, 0x36, 0x88, 0xc2, 0x46, 0x33, 0x44, 0x44, 0xff,
        0xb3, 0x53, 0x60, 0x9a, 0x60, 0x79, 0xe5, 0x47, 0x05, 0x53, 0xc4, 0xc2, 0xf1, 0x9e, 0xbe,
        0xbb, 0xcb, 0xa8, 0xa9, 0xaf, 0x6f, 0xb7, 0x39, 0x38, 0xa7, 0xb5, 0x79, 0xa2, 0xf1, 0x4f,
        0x01, 0x00,
    ];
    const ANIM_OFFSET: [u8; 140] = [
        0x52, 0x49, 0x46, 0x46, 0x84, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x58, 0x0a, 0x00, 0x00, 0x00, 0x12, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x04, 0x00, 0x00,
        0x41, 0x4e, 0x49, 0x4d, 0x06, 0x00, 0x00, 0x00, 0x00, 0xff, 0x00, 0xff, 0x00, 0x00, 0x41,
        0x4e, 0x4d, 0x46, 0x28, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00, 0x56, 0x50, 0x38, 0x4c, 0x0f, 0x00, 0x00,
        0x00, 0x2f, 0x01, 0x40, 0x00, 0x10, 0x98, 0xff, 0xf9, 0x9f, 0xff, 0x03, 0xfe, 0x87, 0x26,
        0x1d, 0x00, 0x41, 0x4e, 0x4d, 0x46, 0x28, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x64, 0x00, 0x00, 0x02, 0x56, 0x50, 0x38, 0x4c,
        0x0f, 0x00, 0x00, 0x00, 0x2f, 0x01, 0x40, 0x00, 0x10, 0x98, 0xff, 0xf9, 0x9f, 0xff, 0x03,
        0xfe, 0x87, 0x26, 0x1d, 0x00,
    ];

    fn fnv1a(data: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in data {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    fn px_at(pm: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * pm.width() + x) * 4) as usize;
        let d = pm.data();
        [d[i], d[i + 1], d[i + 2], d[i + 3]]
    }

    /// 解码并核对尺寸、整幅哈希与若干抽样像素（预乘 RGBA）。
    fn check_image(bytes: &[u8], w: u32, h: u32, hash: u64, samples: &[(u32, u32, [u8; 4])]) {
        assert_eq!(size(bytes), Ok((w, h)));
        let pm = decode(bytes).expect("解码失败");
        assert_eq!((pm.width(), pm.height()), (w, h));
        for &(x, y, want) in samples {
            assert_eq!(px_at(&pm, x, y), want, "像素 ({x}, {y})");
        }
        assert_eq!(fnv1a(pm.data()), hash);
    }

    #[test]
    fn lossless_simple_codes_2x2() {
        // 手写 VP8L：四个通道都用简单前缀码，alpha 为 {128, 255}；
        // (0,0,255,128) 预乘后蓝 = ⌊255·128/255⌋ = 128。
        check_image(
            &VP8L_2X2,
            2,
            2,
            0x21d0_a2d1_ed52_dddb,
            &[
                (0, 0, [255, 0, 0, 255]),
                (1, 0, [0, 255, 0, 255]),
                (0, 1, [0, 0, 128, 128]),
                (1, 1, [128, 128, 128, 128]),
            ],
        );
    }

    #[test]
    fn lossy_opaque() {
        check_image(
            &LOSSY_OPAQUE,
            37,
            29,
            0xf795_57c7_4814_b92b,
            &[
                (0, 0, [230, 0, 194, 255]),
                (1, 0, [241, 8, 196, 255]),
                (0, 1, [236, 0, 180, 255]),
                (1, 1, [237, 10, 175, 255]),
                (36, 28, [112, 255, 248, 255]),
                (18, 14, [123, 125, 138, 255]),
            ],
        );
    }

    #[test]
    fn lossy_small_quality() {
        check_image(
            &LOSSY_SMALL_Q,
            19,
            17,
            0x4cff_c482_e1a1_2bb0,
            &[
                (0, 0, [242, 32, 201, 255]),
                (18, 16, [57, 227, 202, 255]),
                (9, 8, [51, 152, 93, 255]),
            ],
        );
    }

    #[test]
    fn lossy_with_compressed_alpha() {
        check_image(
            &LOSSY_ALPHA,
            33,
            21,
            0xb739_9a6c_e059_2669,
            &[
                (0, 0, [231, 19, 132, 255]),
                (1, 0, [224, 13, 150, 246]),
                (32, 20, [2, 165, 66, 167]),
                (16, 10, [0, 0, 0, 0]),
            ],
        );
    }

    #[test]
    fn lossy_with_filtered_raw_alpha() {
        // 三个文件的 alpha 平面相同，只是分别用水平 / 垂直 / 梯度滤波存储，反滤波后结果必须一致。
        let samples = [
            (0, 0, [245, 6, 132, 255]),
            (1, 0, [34, 1, 19, 37]),
            (0, 1, [23, 2, 11, 23]),
            (15, 11, [36, 39, 38, 40]),
            (8, 6, [4, 94, 81, 178]),
        ];
        for bytes in [&ALPH_HORIZONTAL[..], &ALPH_VERTICAL[..], &ALPH_GRADIENT[..]] {
            check_image(bytes, 16, 12, 0xce14_2558_4d76_5b4d, &samples);
        }
    }

    #[test]
    fn lossless_transforms_and_cache() {
        check_image(
            &LOSSLESS_RGBA,
            40,
            30,
            0x9b2c_87a9_e0dd_87b6,
            &[
                (0, 0, [255, 0, 194, 255]),
                (1, 0, [240, 0, 41, 246]),
                (39, 29, [54, 59, 59, 59]),
                (20, 15, [0, 0, 0, 0]),
            ],
        );
    }

    #[test]
    fn lossless_palettes_with_pixel_packing() {
        // 2 / 4 / 16 色调色板分别把 8 / 4 / 2 个下标打包进一个像素。
        check_image(
            &PALETTE_2,
            13,
            7,
            0x95e1_afa9_9fe4_2995,
            &[(0, 0, [0, 0, 0, 96]), (1, 0, [53, 97, 151, 255])],
        );
        check_image(
            &PALETTE_4,
            11,
            9,
            0x3fd7_96ef_8a90_6378,
            &[(1, 0, [59, 13, 74, 96]), (1, 1, [106, 194, 46, 255])],
        );
        check_image(
            &PALETTE_16,
            15,
            6,
            0x8fbe_8bb9_5f4d_298e,
            &[
                (1, 0, [115, 167, 33, 255]),
                (7, 3, [230, 78, 66, 255]),
                (14, 5, [10, 65, 81, 96]),
            ],
        );
    }

    #[test]
    fn animation_first_frame_on_transparent_canvas() {
        // 画布 6×5，ANIM 背景色为不透明绿，但 Chrome 首帧不用背景色；ANMF 存 (1, 1) → 偏移 (2, 2)。
        check_image(
            &ANIM_OFFSET,
            6,
            5,
            0x712d_ae5b_5dac_7b7b,
            &[
                (0, 0, [0, 0, 0, 0]),
                (2, 2, [255, 0, 0, 255]),
                (3, 2, [0, 255, 0, 255]),
                (2, 3, [0, 0, 128, 128]),
                (3, 3, [128, 128, 128, 128]),
                (4, 4, [0, 0, 0, 0]),
            ],
        );
    }

    #[test]
    fn animation_flag_cleared_has_no_frame() {
        // VP8X 去掉动画标志后 ANMF 帧不计入，也没有静态图像块：demux 判为无效。
        let mut bytes = ANIM_OFFSET.to_vec();
        bytes[20] &= !ANIMATION_FLAG;
        assert!(size(&bytes).is_err());
        assert!(decode(&bytes).is_err());
    }

    #[test]
    fn static_vp8x_without_alpha_flag_drops_alph() {
        // 清掉 ALPHA 标志：ALPH 被丢弃，输出不透明且不预乘；(0,0) 原本 alpha 就是 255，颜色不变。
        let mut bytes = LOSSY_ALPHA.to_vec();
        bytes[20] = 0;
        let pm = decode(&bytes).expect("解码失败");
        assert!(pm.data().chunks_exact(4).all(|p| p[3] == 255));
        assert_eq!(px_at(&pm, 0, 0), [231, 19, 132, 255]);
    }

    #[test]
    fn container_errors_and_limits() {
        assert!(size(b"RIFF\x00\x00\x00\x00WEBPVP8 ").is_err());
        assert!(
            decode(&VP8L_2X2[..30]).is_err(),
            "RIFF 声明长度超过实际数据"
        );
        // VP8X 保留标志位置 1。
        let mut bytes = ANIM_OFFSET.to_vec();
        bytes[20] |= 0x01;
        assert!(size(&bytes).is_err());
        // 画布 4096 × 4097 超过 MAX_PIXELS（16 Mi 像素），帧仍在画布内。
        let mut bytes = ANIM_OFFSET.to_vec();
        bytes[24..27].copy_from_slice(&[0xff, 0x0f, 0x00]);
        bytes[27..30].copy_from_slice(&[0x00, 0x10, 0x00]);
        assert!(size(&bytes).is_err());
        // RIFF 内末尾残留不足一个块头的字节：demux 停在 PARSING，Chrome 按截断失败。
        let mut bytes = VP8L_2X2.to_vec();
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        let riff = le32(&bytes, 4) + 4;
        bytes[4..8].copy_from_slice(&riff.to_le_bytes());
        assert!(decode(&bytes).is_err());
        // 末尾跟一个完整的未知块则照常解码。
        let mut bytes = VP8L_2X2.to_vec();
        bytes.extend_from_slice(b"JUNK\x00\x00\x00\x00");
        let riff = le32(&bytes, 4) + 8;
        bytes[4..8].copy_from_slice(&riff.to_le_bytes());
        assert_eq!(
            px_at(&decode(&bytes).expect("解码失败"), 1, 0),
            [0, 255, 0, 255]
        );
    }

    #[test]
    fn inverse_dct_variants() {
        // 只有直流 80：列变换 C[0..4] = 80，行变换 dc = 84，(84 >> 3) = 10，预测 100 → 110。
        let mut coeffs = [0i16; 16];
        coeffs[0] = 80;
        let mut buf = [100u8; 4 * BPS];
        transform_one(&coeffs, &mut buf, 0);
        let mut dc_buf = [100u8; 4 * BPS];
        transform_dc(&coeffs, &mut dc_buf, 0);
        for y in 0..4 {
            assert_eq!(buf[y * BPS..y * BPS + 4], [110; 4]);
            assert_eq!(dc_buf[y * BPS..y * BPS + 4], [110; 4]);
        }
        // 只有 in[1] = 100：MUL2(100) = 3546800 >> 16 = 54，MUL1(100) = (2009100 >> 16) + 100 = 130；
        // 每行 dc = 4，四列为 (4+130, 4+54, 4−54, 4−130) >> 3 = (16, 7, −7, −16)，预测 128。
        let mut coeffs = [0i16; 16];
        coeffs[1] = 100;
        let mut full = [128u8; 4 * BPS];
        transform_one(&coeffs, &mut full, 0);
        let mut ac3 = [128u8; 4 * BPS];
        transform_ac3(&coeffs, &mut ac3, 0);
        for y in 0..4 {
            assert_eq!(full[y * BPS..y * BPS + 4], [144, 135, 121, 112]);
            assert_eq!(ac3[y * BPS..y * BPS + 4], [144, 135, 121, 112]);
        }
        assert_eq!((mul1(100), mul2(100)), (130, 54));
    }

    #[test]
    fn inverse_wht() {
        // dc[0] = 8：第一遍 tmp[0] = tmp[4] = tmp[8] = tmp[12] = 8；第二遍每行 dc = 8 + 3 = 11，
        // 四个输出都是 11 >> 3 = 1，即 16 个子块的直流全为 1。
        let mut input = [0i16; 16];
        input[0] = 8;
        let mut out = [0i16; 256];
        transform_wht(&input, &mut out);
        for (i, &v) in out.iter().enumerate() {
            assert_eq!(v, i16::from(i & 15 == 0));
        }
        // dc[1] = 16：每行 tmp[4i+1] = 16，dc = 3，输出 (3+16, 3+16, 3−16, 3−16) >> 3 = (2, 2, −2, −2)。
        let mut input = [0i16; 16];
        input[1] = 16;
        let mut out = [0i16; 256];
        transform_wht(&input, &mut out);
        for row in 0..4 {
            let got: Vec<i16> = (0..4).map(|k| out[64 * row + 16 * k]).collect();
            assert_eq!(got, [2, 2, -2, -2]);
        }
    }

    #[test]
    fn yuv_to_rgb_fixed_point() {
        // y = u = v = 128：MultHi(128, 19077) = 9538，R = 9538 + 13074 − 14234 = 8378，8378 >> 6 = 130；
        // G = 9538 − 3209 − 6660 + 8708 = 8377 → 130；B = 9538 + 16525 − 17685 = 8378 → 130。
        assert_eq!(yuv_to_rgb(128, 128, 128), [130, 130, 130]);
        // y = 16 为黑：MultHi(16, 19077) = 1192，R = 32 → 0，G = 31 → 0，B = 32 → 0。
        assert_eq!(yuv_to_rgb(16, 128, 128), [0, 0, 0]);
        // y = 235：MultHi = 17512，R = 16352 → 255，G = 16351 → 255，B = 16352 → 255。
        assert_eq!(yuv_to_rgb(235, 128, 128), [255, 255, 255]);
        // v = 255：R = 9538 + 26046 − 14234 = 21350 超出 14 位 → 255；G = 1770 >> 6 = 27。
        assert_eq!(yuv_to_rgb(128, 128, 255), [255, 27, 130]);
        // 全 0：R、B 为负 → 0；G = 0 − 0 − 0 + 8708 = 8708 >> 6 = 136。
        assert_eq!(yuv_to_rgb(0, 0, 0), [0, 136, 0]);
    }

    #[test]
    fn fancy_upsampling_weights() {
        // (9·100 + 3·200 + 3·0 + 40 + 8) >> 4 = 1548 >> 4 = 96。
        assert_eq!(fancy_sample(100, 200, 0, 40), 96);
        // libwebp 两步写法 ((a + 3b + 3c + d + 8) >> 3 + a) >> 1 与 9/3/3/1 加权逐位相同。
        for a in (0..=255u8).step_by(17) {
            for b in (0..=255u8).step_by(15) {
                for c in (0..=255u8).step_by(51) {
                    for d in 0..=255u8 {
                        let (ai, bi, ci, di) =
                            (i32::from(a), i32::from(b), i32::from(c), i32::from(d));
                        let two_step = (((ai + 3 * bi + 3 * ci + di + 8) >> 3) + ai) >> 1;
                        assert_eq!(fancy_sample(a, b, c, d), two_step);
                    }
                }
            }
        }
        // 色度近 / 远样本：偶数位置取左（上）邻，奇数取右（下）邻，边界复制。
        assert_eq!(near_far(0, 3), (0, 0));
        assert_eq!(near_far(1, 3), (0, 1));
        assert_eq!(near_far(2, 3), (1, 0));
        assert_eq!(near_far(5, 3), (2, 2));
    }

    #[test]
    fn loop_filters_on_step_edge() {
        // 台阶 p3..p0 = 10，q0..q3 = 30，边界在下标 4。
        let edge = [10u8, 10, 10, 10, 30, 30, 30, 30];
        // 4·|p0 − q0| + |p1 − q1| = 100，阈值 2·50 + 1 内需要滤波，六个相邻差都是 0。
        assert!(needs_filter(&edge, 4, 1, 101));
        assert!(!needs_filter(&edge, 4, 1, 99));
        assert!(needs_filter2(&edge, 4, 1, 101, 0));
        assert!(!hev(&edge, 4, 1, 0));
        // DoFilter2：a = 3·20 + sclip1(−20) = 40，a1 = (44 >> 3) = 5，a2 = (43 >> 3) = 5。
        let mut f2 = edge;
        do_filter2(&mut f2, 4, 1);
        assert_eq!(f2, [10, 10, 10, 15, 25, 30, 30, 30]);
        // DoFilter4：a = 60，a1 = 64 >> 3 = 8，a2 = 63 >> 3 = 7，a3 = (8 + 1) >> 1 = 4。
        let mut f4 = edge;
        do_filter4(&mut f4, 4, 1);
        assert_eq!(f4, [10, 10, 14, 17, 22, 26, 30, 30]);
        // DoFilter6：a = 40，a1 = 1143 >> 7 = 8，a2 = 783 >> 7 = 6，a3 = 423 >> 7 = 3。
        let mut f6 = edge;
        do_filter6(&mut f6, 4, 1);
        assert_eq!(f6, [10, 13, 16, 18, 22, 24, 27, 30]);
        // 跨步为 2 的同一台阶（模拟竖直方向）得到同样结果。
        let mut strided = [0u8; 16];
        for (k, &v) in edge.iter().enumerate() {
            strided[2 * k] = v;
        }
        do_filter6(&mut strided, 8, 2);
        let picked: Vec<u8> = strided.iter().step_by(2).copied().collect();
        assert_eq!(picked, f6);
    }

    #[test]
    fn alpha_unfilters() {
        // 水平：首行预测为 0，之后取左邻，按模 256 相加：10，10 + 5 = 15，15 + 250 = 265 → 9。
        let mut row = [10u8, 5, 250];
        unfilter_horizontal(None, &mut row);
        assert_eq!(row, [10, 15, 9]);
        // 非首行的水平滤波首像素以上一行首像素为预测：100 + 1 = 101，之后 101 + 2 = 103。
        let mut row = [1u8, 2];
        unfilter_horizontal(Some(&[100u8, 7][..]), &mut row);
        assert_eq!(row, [101, 103]);
        // 垂直：逐像素加上一行。
        let mut row = [1u8, 2, 3];
        unfilter_vertical(Some(&[100u8, 200, 50][..]), &mut row);
        assert_eq!(row, [101, 202, 53]);
        // 梯度：pred = clip(left + top − top_left)。prev = [10, 250, 0]，in = [5, 10, 3]：
        // i0：pred = clip(10 + 10 − 10) = 10 → 15；i1：pred = clip(15 + 250 − 10) = 255 → (10 + 255) & 255 = 9；
        // i2：pred = clip(9 + 0 − 250) = 0 → 3。
        let mut row = [5u8, 10, 3];
        unfilter_gradient(Some(&[10u8, 250, 0][..]), &mut row);
        assert_eq!(row, [15, 9, 3]);
        // 整幅：首行无上一行时三种滤波都退化为水平。
        let mut plane = [1u8; 6];
        unfilter_plane(&mut plane, 3, 2, 2);
        assert_eq!(plane, [1, 2, 3, 2, 3, 4]);
    }

    #[test]
    fn premultiply_matches_floor_division() {
        // a·32897 >> 23 对全部 (x, a) 都等于 ⌊x·a/255⌋；例如 128·128·32897 >> 23 = 64（16384/255 = 64.25）。
        let mut px = [255u8, 128, 0, 128, 200, 100, 50, 255, 9, 9, 9, 0];
        premultiply_rgba(&mut px);
        assert_eq!(px, [128, 64, 0, 128, 200, 100, 50, 255, 0, 0, 0, 0]);
        for a in 0..=255u32 {
            for x in 0..=255u32 {
                let mut p = [x as u8, 0, 0, a as u8];
                premultiply_rgba(&mut p);
                let want = if a == 255 { x } else { x * a / 255 };
                assert_eq!(u32::from(p[0]), want);
            }
        }
    }

    #[test]
    fn huffman_tables() {
        // 码长 [1, 2, 2]：符号 0 = "0"，1 = "10"，2 = "11"；位流低位在前，键为反转码：0 → 偶数项，
        // "10" → 低两位 01 → 下标 ≡ 1 (mod 4)，"11" → ≡ 3 (mod 4)。
        let t = build_huffman_table(HUFFMAN_TABLE_BITS, &[1, 2, 2]).expect("完整前缀码");
        assert_eq!((t[0].value, t[0].bits), (0, 1));
        assert_eq!((t[1].value, t[1].bits), (1, 2));
        assert_eq!((t[2].value, t[2].bits), (0, 1));
        assert_eq!((t[3].value, t[3].bits), (2, 2));
        // 单个符号：0 位码。
        let t = build_huffman_table(HUFFMAN_TABLE_BITS, &[0, 0, 3]).expect("单符号");
        assert!(t.iter().all(|c| c.bits == 0 && c.value == 2));
        // 超额（三个 1 位码）与不完整（三个 2 位码）都无效；全 0 无效。
        assert!(build_huffman_table(HUFFMAN_TABLE_BITS, &[1, 1, 1]).is_none());
        assert!(build_huffman_table(HUFFMAN_TABLE_BITS, &[2, 2, 2]).is_none());
        assert!(build_huffman_table(HUFFMAN_TABLE_BITS, &[0, 0]).is_none());
        // 超过根表 8 位的码走二级表：码长 1..=9 各一个，再补一个 9 位码凑成完整码。
        let lengths = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 9];
        let t = build_huffman_table(HUFFMAN_TABLE_BITS, &lengths).expect("两级表");
        // 符号 8、9 的码为 111111110 / 111111111，前 8 位全 1 → 根表项 255 指向二级表。
        let bytes = [0xff, 0x01];
        let mut br = LBitReader::new(&bytes);
        assert_eq!(read_symbol(&t, &mut br), 9);
        assert_eq!(br.bit_pos, 9);
        let bytes = [0xff, 0x00];
        let mut br = LBitReader::new(&bytes);
        assert_eq!(read_symbol(&t, &mut br), 8);
    }

    #[test]
    fn meta_huffman_groups_must_fit_remaining_bits() {
        // 元前缀码图像 1×1，像素的红 / 绿字节给出组号；子图像 5 个简单码（绿、红为 8 位符号）。
        let stream = |red: u32, green: u32, groups: usize| {
            let mut bits: Vec<(u32, u32)> = vec![(1, 1), (0, 3), (0, 1)];
            for sym in [green, red] {
                bits.extend([(1, 1), (0, 1), (1, 1), (sym, 8)]);
            }
            for _ in 0..3 {
                bits.extend([(1, 1), (0, 1), (0, 1), (0, 1)]);
            }
            // 每组 5 个单符号简单码（各 4 位）。
            for _ in 0..groups * 5 {
                bits.extend([(1, 1), (0, 1), (0, 1), (0, 1)]);
            }
            let mut out = vec![0u8; 16];
            let mut pos = 0usize;
            for (v, n) in bits {
                for k in 0..n {
                    if out.len() * 8 <= pos {
                        out.push(0);
                    }
                    out[pos / 8] |= (((v >> k) & 1) as u8) << (pos % 8);
                    pos += 1;
                }
            }
            out
        };
        // 组号 0xFFFF：需要 65536 × 20 位，16 字节的流在读任何组之前就被拒。
        let bytes = stream(0xFF, 0xFF, 0);
        let mut br = LBitReader::new(&bytes);
        assert_eq!(
            read_huffman_codes(&mut br, 4, 4, 0, true).err().as_deref(),
            Some("VP8L 前缀码组数超出剩余数据")
        );
        // 组号 1：两组，正常读完。
        let bytes = stream(0, 1, 2);
        let mut br = LBitReader::new(&bytes);
        let meta = read_huffman_codes(&mut br, 4, 4, 0, true).unwrap();
        assert_eq!(meta.groups.len(), 2);
    }

    #[test]
    fn lossless_bit_reader_and_distances() {
        // 低位在前：0b1010_1100 读 3 位 = 0b100 = 4，再读 5 位 = 0b10101 = 21。
        let bytes = [0b1010_1100u8, 0xff];
        let mut br = LBitReader::new(&bytes);
        assert_eq!(br.read_bits(3), 4);
        assert_eq!(br.read_bits(5), 21);
        assert_eq!(br.read_bits(8), 255);
        // 少于 8 字节的数据窗口高位补 0，消费超过 64 位才是 eos。
        assert_eq!(br.read_bits(24), 0);
        assert_eq!(br.read_bits(24), 0);
        assert!(!br.is_eos());
        br.read_bits(24);
        assert!(br.is_eos());
        // 距离码 1 → kCodeToPlane[0] = 0x18：yoffset 1、xoffset 0 → 一整行；码 2 → 0x07 → 左邻 1；
        // 大于 120 的码直接减 120。
        assert_eq!(plane_code_to_distance(10, 1), 10);
        assert_eq!(plane_code_to_distance(10, 2), 1);
        assert_eq!(plane_code_to_distance(10, 121), 1);
        // xsize 很小时 dist < 1 钳到 1：码 4 → 0x19 → 1·1 + (8 − 9) = 0 → 1。
        assert_eq!(plane_code_to_distance(1, 4), 1);
    }

    #[test]
    fn lossless_predictors() {
        // Average2 逐分量向下取整：R (0xff + 0x01) / 2 = 0x80，B (0x10 + 0x11) / 2 = 0x10。
        assert_eq!(average2(0x00ff_0010, 0x0001_0011), 0x0080_0010);
        // Select(a = 上, b = 左, c = 左上)：Σ(|b − c| − |a − c|) ≤ 0 取 a，否则取 b。
        // a = c 时和为 3·16 = 48 > 0 → 取 b；b = c 时和为 −3·32 ≤ 0 → 取 a。
        assert_eq!(select(0xff00_0000, 0xff10_1010, 0xff00_0000), 0xff10_1010);
        assert_eq!(select(0xff20_2020, 0xff00_0000, 0xff00_0000), 0xff20_2020);
        // half：avg = (10 + 20) / 2 = 15，15 + (15 − 22) / 2 = 15 + (−3) = 12（C 除法向零截断，不是 −4）。
        assert_eq!(clamped_add_subtract_half(10, 20, 22) & 0xff, 12);
        assert_eq!(clamped_add_subtract_full(250, 20, 10) & 0xff, 255);
        assert_eq!(add_pixels(0xff01_0203, 0x0101_01ff), 0x0002_0302);
    }
}
