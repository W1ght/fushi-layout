//! RFC 2397 `data:` URL 解析与百分号 / Base64 解码（对齐 WHATWG Fetch §6 与 RFC 4648）。

/// 解析后的 `data:` URL 内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataUrl {
    /// 小写 MIME 类型（未声明时按 RFC 2397 默认为 `text/plain`）。
    pub media_type: String,
    /// 可选 `charset` 参数（小写）。
    pub charset: Option<String>,
    /// 解码后的原始字节序列。
    pub bytes: Vec<u8>,
}

impl DataUrl {
    /// 按声明的字符集将字节解码为文本（默认 UTF-8，剥除开头 UTF-8 BOM）。
    pub fn decode_text(&self) -> String {
        if let Some(ref cs) = self.charset {
            if matches!(cs.as_str(), "iso-8859-1" | "latin1" | "latin-1") {
                return self.bytes.iter().map(|&b| char::from(b)).collect();
            }
        }
        let body = self
            .bytes
            .strip_prefix(&[0xEF, 0xBB, 0xBF])
            .unwrap_or(&self.bytes);
        String::from_utf8_lossy(body).into_owned()
    }
}

/// 判断 URL 字符串是否为 `data:` 协议（大小写不敏感）。
pub fn is_data_url(raw: &str) -> bool {
    let bytes = raw.trim().as_bytes();
    bytes.len() >= 5 && bytes[..5].eq_ignore_ascii_case(b"data:")
}

/// 判断 URL 是否为非本地协议（如 `http:`、`https:`、`//`、`blob:`、`dictmedia:` 等）。
///
/// Windows 盘符路径（如 `C:\...`、`D:/...`）只有一个字母前缀，不被误判为协议；
/// `file:` 与 `data:` 分别由各自路径处理，不归入此类。
pub fn is_remote_or_unsupported_scheme(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.starts_with("//") {
        return true;
    }
    let Some(colon) = trimmed.find(':') else {
        return false;
    };
    // RFC 3986 scheme 至少 2 字符（避开 Windows 盘符 `C:`），首字符为 ASCII 字母，
    // 其余为字母 / 数字 / `+` / `-` / `.`。
    if colon < 2 {
        return false;
    }
    let scheme = &trimmed[..colon];
    let bytes = scheme.as_bytes();
    if !bytes[0].is_ascii_alphabetic()
        || !bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return false;
    }
    !scheme.eq_ignore_ascii_case("file") && !scheme.eq_ignore_ascii_case("data")
}

/// 按 RFC 2397 与 WHATWG Fetch §6 解析 `data:` URL。
pub fn parse_data_url(raw: &str) -> Result<DataUrl, String> {
    // WHATWG URL §4.3：剥除 URL 内的 ASCII tab / LF / CR 与首尾空白。
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|&c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    if cleaned.len() < 5 || !cleaned.as_bytes()[..5].eq_ignore_ascii_case(b"data:") {
        return Err("不是合法的 data: URL".to_owned());
    }
    // 截断 fragment（首个 `#` 及之后内容不属于 data 载荷）。
    let without_frag = match cleaned.find('#') {
        Some(pos) => &cleaned[5..pos],
        None => &cleaned[5..],
    };
    let (meta, payload) = without_frag
        .split_once(',')
        .ok_or_else(|| "data: URL 缺少逗号分隔符".to_owned())?;

    let mut parts: Vec<&str> = meta.split(';').map(str::trim).collect();
    let mut is_base64 = false;
    if parts
        .last()
        .is_some_and(|last| last.eq_ignore_ascii_case("base64"))
    {
        is_base64 = true;
        parts.pop();
    }

    let mut media_type = "text/plain".to_owned();
    let mut charset: Option<String> = None;
    for (idx, part) in parts.into_iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if idx == 0 && !part.contains('=') {
            media_type = part.to_ascii_lowercase();
        } else if let Some((k, v)) = part.split_once('=') {
            if k.trim().eq_ignore_ascii_case("charset") {
                let unquoted = v.trim().trim_matches('"').trim_matches('\'').trim();
                if !unquoted.is_empty() {
                    charset = Some(unquoted.to_ascii_lowercase());
                }
            }
        }
    }

    // WHATWG Fetch §6：载荷先做百分号解码；若是 base64 则再做 forgiving-base64 解码。
    let percent_decoded = percent_decode_bytes(payload);
    let bytes = if is_base64 {
        decode_forgiving_base64(&percent_decoded)?
    } else {
        percent_decoded
    };

    Ok(DataUrl {
        media_type,
        charset,
        bytes,
    })
}

/// RFC 3986 百分号解码，返回原始字节序列（非法 `%` 序列原样保留）。
pub fn percent_decode_bytes(input: &str) -> Vec<u8> {
    let raw = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(raw.len());
    let mut i: usize = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            if let (Some(hi), Some(lo)) = (hex_val(raw[i + 1]), hex_val(raw[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(raw[i]);
        i += 1;
    }
    out
}

/// RFC 3986 百分号解码为 UTF-8 字符串（供 `file://` URL 与相对文件路径解码）。
pub fn percent_decode_str(input: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(input)).into_owned()
}

/// WHATWG Infra §4.5 forgiving-base64 解码（跳过 ASCII 空白，支持可选 `=` 填充）。
fn decode_forgiving_base64(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut cleaned: Vec<u8> = Vec::with_capacity(input.len());
    for &b in input {
        if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C) {
            continue;
        }
        cleaned.push(b);
    }
    if cleaned.len() % 4 == 0 {
        if cleaned.ends_with(b"==") {
            cleaned.truncate(cleaned.len() - 2);
        } else if cleaned.ends_with(b"=") {
            cleaned.pop();
        }
    }
    if cleaned.len() % 4 == 1 {
        return Err("base64 长度非法".to_owned());
    }

    let mut out: Vec<u8> = Vec::with_capacity((cleaned.len() * 3) / 4);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &b in &cleaned {
        let val = base64_val(b).ok_or_else(|| format!("base64 含非法字节 0x{b:02X}"))?;
        acc = (acc << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn base64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}
