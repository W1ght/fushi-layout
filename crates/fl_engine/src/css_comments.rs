/// 剥除 CSS `/* ... */` 注释（跳过引号字符串内部，避免误删 `data:` URL 或 `content` 中的内容）。
pub(super) fn strip_css_comments(css: &str) -> String {
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut i: usize = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                out.push('\\');
                i += 1;
                let ch = css[i..].chars().next().expect("UTF-8 边界");
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
            if b == q {
                quote = None;
            }
            let ch = css[i..].chars().next().expect("UTF-8 边界");
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            out.push(char::from(b));
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < bytes.len() {
                i += 2;
            } else {
                break;
            }
            continue;
        }
        let ch = css[i..].chars().next().expect("UTF-8 边界");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
