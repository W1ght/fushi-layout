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
    /// 按 WHATWG Encoding Standard §6 的 decode 算法把字节解码为文本（CSS Syntax 3 §3.2 同样以它解码样式表）：
    /// 先嗅探 BOM（UTF-8 `EF BB BF`、UTF-16BE `FE FF`、UTF-16LE `FF FE`），命中则剥掉 BOM 并
    /// **覆盖**声明的 `charset`；否则按 `charset` 标签取编码（§4.2 get an encoding），取不到时用 UTF-8。
    ///
    /// 只实现 UTF-8、UTF-16LE / BE 与 windows-1252（`iso-8859-1`、`latin1`、`us-ascii` 等标签按 §4.2
    /// 都映射到 windows-1252）；其余合法的遗留编码标签（如 `shift_jis`）暂按 UTF-8 解码。
    pub fn decode_text(&self) -> String {
        let (encoding, body) = match sniff_bom(&self.bytes) {
            Some((enc, bom_len)) => (enc, &self.bytes[bom_len..]),
            None => (
                self.charset
                    .as_deref()
                    .and_then(TextEncoding::for_label)
                    .unwrap_or(TextEncoding::Utf8),
                &self.bytes[..],
            ),
        };
        encoding.decode_without_bom(body)
    }
}

/// [`DataUrl::decode_text`] 支持的文本编码（WHATWG Encoding Standard 的编码名）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Windows1252,
}

impl TextEncoding {
    /// WHATWG Encoding Standard §4.2 get an encoding：去掉首尾 ASCII 空白、ASCII 小写后查标签表。
    /// 只收录本模块实现的四种编码的全部标签；其他标签返回 `None`。
    pub fn for_label(label: &str) -> Option<Self> {
        let l = label
            .trim_matches(|c: char| matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' '))
            .to_ascii_lowercase();
        match l.as_str() {
            "unicode-1-1-utf-8" | "unicode11utf8" | "unicode20utf8" | "utf-8" | "utf8"
            | "x-unicode20utf8" => Some(Self::Utf8),
            "csunicode" | "iso-10646-ucs-2" | "ucs-2" | "unicode" | "unicodefeff" | "utf-16"
            | "utf-16le" => Some(Self::Utf16Le),
            "unicodefffe" | "utf-16be" => Some(Self::Utf16Be),
            "ansi_x3.4-1968" | "ascii" | "cp1252" | "cp819" | "csisolatin1" | "ibm819"
            | "iso-8859-1" | "iso-ir-100" | "iso8859-1" | "iso88591" | "iso_8859-1"
            | "iso_8859-1:1987" | "l1" | "latin1" | "us-ascii" | "windows-1252" | "x-cp1252" => {
                Some(Self::Windows1252)
            }
            _ => None,
        }
    }

    /// 解码不含 BOM 的字节流；非法序列替换为 U+FFFD（Encoding Standard 的 replacement 错误模式）。
    fn decode_without_bom(self, bytes: &[u8]) -> String {
        match self {
            // Rust 的有损解码按「最大子部分」替换，与 Encoding Standard §8.1.1 UTF-8 decoder 一致。
            Self::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
            Self::Utf16Le | Self::Utf16Be => {
                let units = bytes.chunks_exact(2).map(|p| match self {
                    Self::Utf16Be => u16::from_be_bytes([p[0], p[1]]),
                    _ => u16::from_le_bytes([p[0], p[1]]),
                });
                let mut out: String = char::decode_utf16(units)
                    .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
                    .collect();
                // §14.2.1 shared UTF-16 decoder：流末尾剩下单个字节时输出 U+FFFD。
                if bytes.len() % 2 == 1 {
                    out.push(char::REPLACEMENT_CHARACTER);
                }
                out
            }
            Self::Windows1252 => bytes.iter().map(|&b| windows_1252_char(b)).collect(),
        }
    }
}

/// Encoding Standard §6 BOM sniff：返回命中的编码与 BOM 字节数。
fn sniff_bom(bytes: &[u8]) -> Option<(TextEncoding, usize)> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        Some((TextEncoding::Utf8, 3))
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        Some((TextEncoding::Utf16Be, 2))
    } else if bytes.starts_with(&[0xFF, 0xFE]) {
        Some((TextEncoding::Utf16Le, 2))
    } else {
        None
    }
}

/// windows-1252 单字节解码（Encoding Standard 的 index-windows-1252）：只有 0x80–0x9F 与 Latin-1 不同。
fn windows_1252_char(b: u8) -> char {
    const HIGH: [u16; 32] = [
        0x20AC, 0x0081, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160,
        0x2039, 0x0152, 0x008D, 0x017D, 0x008F, 0x0090, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022,
        0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x009D, 0x017E, 0x0178,
    ];
    if (0x80..=0x9F).contains(&b) {
        char::from_u32(u32::from(HIGH[usize::from(b - 0x80)]))
            .unwrap_or(char::REPLACEMENT_CHARACTER)
    } else {
        char::from(b)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheme_detection_handles_case_windows_drives_and_non_ascii() {
        assert!(is_data_url("data:text/css,body{}"));
        assert!(is_data_url("  DaTa:text/plain;base64,QQ== "));
        assert!(!is_data_url("dat"));
        assert!(!is_data_url("日本語/a.css"));

        assert!(!is_remote_or_unsupported_scheme("styles/main.css"));
        assert!(!is_remote_or_unsupported_scheme("C:\\fonts\\a.ttf"));
        assert!(!is_remote_or_unsupported_scheme("d:/fonts/a.ttf"));
        assert!(!is_remote_or_unsupported_scheme("file:///D:/a.css"));
        assert!(!is_remote_or_unsupported_scheme("data:text/css,"));
        assert!(!is_remote_or_unsupported_scheme("字体/a:b.ttf"));
        assert!(is_remote_or_unsupported_scheme("//cdn.example.com/a.css"));
        assert!(is_remote_or_unsupported_scheme("HTTPS://example.com/a.css"));
        assert!(is_remote_or_unsupported_scheme(
            "blob:https://example.com/1"
        ));
        assert!(is_remote_or_unsupported_scheme("dictmedia://res/a.ttf"));
    }

    #[test]
    fn parse_defaults_params_fragment_and_url_whitespace() {
        // RFC 2397：缺省媒体类型 text/plain；fragment 不属于载荷。
        let plain = parse_data_url("data:,hello%20world#frag").unwrap();
        assert_eq!(plain.media_type, "text/plain");
        assert_eq!(plain.charset, None);
        assert_eq!(plain.decode_text(), "hello world");

        // 媒体类型与参数名大小写不敏感，charset 可加引号；URL 内的 tab / CR / LF 先剥掉。
        let css = parse_data_url(
            "  DATA:TEXT/CSS ; charset=\"UTF-8\" ; base64 ,\tLmF7\r\nd2lkdGg6MTBweH0=#x",
        )
        .unwrap();
        assert_eq!(css.media_type, "text/css");
        assert_eq!(css.charset.as_deref(), Some("utf-8"));
        assert_eq!(css.decode_text(), ".a{width:10px}");

        assert!(parse_data_url("data:text/css").is_err());
        assert!(parse_data_url("https://example.com/a,b").is_err());
    }

    #[test]
    fn percent_and_forgiving_base64_decoding() {
        // 非法或截断的 `%` 序列原样保留。
        assert_eq!(percent_decode_bytes("a%20%2f%ZZ%2"), b"a /%ZZ%2");
        assert_eq!(percent_decode_str("%E4%B8%AD%E6%96%87"), "中文");

        // WHATWG Infra forgiving-base64：省略 `=`、夹杂 ASCII 空白（含换页 0x0C）都可解码。
        let no_pad = parse_data_url("data:text/css;base64, cHt3aWR0aDo0MHB4fQ \x0C").unwrap();
        assert_eq!(no_pad.decode_text(), "p{width:40px}");
        // 长度 mod 4 == 1、非法字符时失败。
        assert!(parse_data_url("data:text/css;base64,ABCDE").is_err());
        assert!(parse_data_url("data:text/css;base64,!!!!").is_err());
    }

    #[test]
    fn latin1_labels_map_to_windows_1252() {
        // Encoding Standard §4.2：iso-8859-1 / latin1 / us-ascii 等都是 windows-1252 的标签，
        // 0x80–0x9F 按 index-windows-1252 解码，而不是 C1 控制字符。
        for cs in [
            "iso-8859-1",
            "ISO-8859-1",
            "latin1",
            "us-ascii",
            "windows-1252",
            " l1 ",
        ] {
            assert_eq!(
                TextEncoding::for_label(cs),
                Some(TextEncoding::Windows1252),
                "{cs}"
            );
            let url = format!("data:text/css;charset=\"{}\",%80%93%94%97%E9%81", cs.trim());
            assert_eq!(
                parse_data_url(&url).unwrap().decode_text(),
                "€\u{201C}\u{201D}—é\u{81}",
                "{cs}"
            );
        }
        // `latin-1` 不是 Encoding Standard 的标签：按 UTF-8 回退，孤立的 0xE9 变成 U+FFFD。
        assert_eq!(TextEncoding::for_label("latin-1"), None);
        let not_label = parse_data_url("data:text/css;charset=latin-1,%E9a").unwrap();
        assert_eq!(not_label.decode_text(), "\u{FFFD}a");
    }

    #[test]
    fn bom_overrides_declared_charset() {
        // 无 charset：剥掉 UTF-8 BOM。
        let utf8_bom = parse_data_url("data:text/css,%EF%BB%BF.a{}").unwrap();
        assert_eq!(utf8_bom.decode_text(), ".a{}");
        // 显式 windows-1252 但以 UTF-8 BOM 开头：BOM 胜出，按 UTF-8 解码。
        let iso_utf8 =
            parse_data_url("data:text/css;charset=iso-8859-1,%EF%BB%BF%E4%B8%AD").unwrap();
        assert_eq!(iso_utf8.decode_text(), "中");
        // 显式 windows-1252 但以 UTF-16LE BOM 开头。
        let le =
            parse_data_url("data:text/css;charset=iso-8859-1,%FF%FE.%00a%00%7B%00%7D%00").unwrap();
        assert_eq!(le.decode_text(), ".a{}");
        // 显式 UTF-8 但以 UTF-16BE BOM 开头。
        let be = parse_data_url("data:text/css;charset=utf-8,%FE%FF%00.%00b%00%7B%00%7D").unwrap();
        assert_eq!(be.decode_text(), ".b{}");
    }

    #[test]
    fn utf16_labels_and_malformed_input() {
        // 没有 BOM 时按标签解码；`utf-16` 标签指 UTF-16LE。
        let le = parse_data_url("data:text/css;charset=utf-16,a%00b%00").unwrap();
        assert_eq!(le.decode_text(), "ab");
        let be = parse_data_url("data:text/css;charset=utf-16be,%00a%30%42").unwrap();
        assert_eq!(be.decode_text(), "aあ");
        // 末尾多出的单字节与孤立代理项都替换为 U+FFFD。
        let odd = parse_data_url("data:text/css;charset=utf-16le,a%00%00%D8b").unwrap();
        assert_eq!(odd.decode_text(), "a\u{FFFD}\u{FFFD}");
        // 未知标签回退 UTF-8。
        let unknown = parse_data_url("data:text/css;charset=x-unknown,%E4%B8%AD").unwrap();
        assert_eq!(unknown.decode_text(), "中");
    }
}
