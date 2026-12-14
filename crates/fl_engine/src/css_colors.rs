//! CSS Color 常用颜色与 sRGB 表示。解析失败时整条声明失效，不把无效分量静默丢弃。
//! 命名颜色、十六进制与 `rgb()` 走这里的快速路径，其余 CSS Color 4 / 5 语法交给
//! [`super::color_parse`]。

/// 解析一个可直接求值的 `<color>`，量化为直通 RGBA8。含 `currentColor` 的颜色函数要到使用值
/// 阶段才能求值，这里返回 `None`；需要它们的属性改用 `CascadedColor::parse`。
pub(super) fn parse_color(raw: &str) -> Option<[u8; 4]> {
    parse_basic(raw).or_else(|| match super::color_parse::parse(raw)? {
        super::color_parse::Parsed::Color(c) => Some(c.to_rgba8()),
        _ => None,
    })
}

/// 值是否为语法有效的 `<color>`（含 `currentColor` 与依赖它的函数），供 `@supports` 使用。
pub(super) fn is_color(raw: &str) -> bool {
    parse_basic(raw).is_some() || super::color_parse::parse(raw).is_some()
}

/// 命名颜色、`transparent` 与十六进制颜色；不接受函数。
pub(super) fn named_color(name: &str) -> Option<[u8; 4]> {
    if name.contains('(') {
        return None;
    }
    parse_basic(name)
}

fn parse_basic(raw: &str) -> Option<[u8; 4]> {
    let lower = raw.trim().to_ascii_lowercase();
    let rgb: u32 = match lower.as_str() {
        "transparent" => return Some([0, 0, 0, 0]),
        // CSS Color 4 §6.1 的 148 个命名 sRGB 颜色，同色别名共用一个值。
        // https://www.w3.org/TR/css-color-4/#named-colors
        "aliceblue" => 0xf0f8ff,
        "antiquewhite" => 0xfaebd7,
        "aqua" | "cyan" => 0x00ffff,
        "aquamarine" => 0x7fffd4,
        "azure" => 0xf0ffff,
        "beige" => 0xf5f5dc,
        "bisque" => 0xffe4c4,
        "black" => 0x000000,
        "blanchedalmond" => 0xffebcd,
        "blue" => 0x0000ff,
        "blueviolet" => 0x8a2be2,
        "brown" => 0xa52a2a,
        "burlywood" => 0xdeb887,
        "cadetblue" => 0x5f9ea0,
        "chartreuse" => 0x7fff00,
        "chocolate" => 0xd2691e,
        "coral" => 0xff7f50,
        "cornflowerblue" => 0x6495ed,
        "cornsilk" => 0xfff8dc,
        "crimson" => 0xdc143c,
        "darkblue" => 0x00008b,
        "darkcyan" => 0x008b8b,
        "darkgoldenrod" => 0xb8860b,
        "darkgray" | "darkgrey" => 0xa9a9a9,
        "darkgreen" => 0x006400,
        "darkkhaki" => 0xbdb76b,
        "darkmagenta" => 0x8b008b,
        "darkolivegreen" => 0x556b2f,
        "darkorange" => 0xff8c00,
        "darkorchid" => 0x9932cc,
        "darkred" => 0x8b0000,
        "darksalmon" => 0xe9967a,
        "darkseagreen" => 0x8fbc8f,
        "darkslateblue" => 0x483d8b,
        "darkslategray" | "darkslategrey" => 0x2f4f4f,
        "darkturquoise" => 0x00ced1,
        "darkviolet" => 0x9400d3,
        "deeppink" => 0xff1493,
        "deepskyblue" => 0x00bfff,
        "dimgray" | "dimgrey" => 0x696969,
        "dodgerblue" => 0x1e90ff,
        "firebrick" => 0xb22222,
        "floralwhite" => 0xfffaf0,
        "forestgreen" => 0x228b22,
        "fuchsia" | "magenta" => 0xff00ff,
        "gainsboro" => 0xdcdcdc,
        "ghostwhite" => 0xf8f8ff,
        "gold" => 0xffd700,
        "goldenrod" => 0xdaa520,
        "gray" | "grey" => 0x808080,
        "green" => 0x008000,
        "greenyellow" => 0xadff2f,
        "honeydew" => 0xf0fff0,
        "hotpink" => 0xff69b4,
        "indianred" => 0xcd5c5c,
        "indigo" => 0x4b0082,
        "ivory" => 0xfffff0,
        "khaki" => 0xf0e68c,
        "lavender" => 0xe6e6fa,
        "lavenderblush" => 0xfff0f5,
        "lawngreen" => 0x7cfc00,
        "lemonchiffon" => 0xfffacd,
        "lightblue" => 0xadd8e6,
        "lightcoral" => 0xf08080,
        "lightcyan" => 0xe0ffff,
        "lightgoldenrodyellow" => 0xfafad2,
        "lightgray" | "lightgrey" => 0xd3d3d3,
        "lightgreen" => 0x90ee90,
        "lightpink" => 0xffb6c1,
        "lightsalmon" => 0xffa07a,
        "lightseagreen" => 0x20b2aa,
        "lightskyblue" => 0x87cefa,
        "lightslategray" | "lightslategrey" => 0x778899,
        "lightsteelblue" => 0xb0c4de,
        "lightyellow" => 0xffffe0,
        "lime" => 0x00ff00,
        "limegreen" => 0x32cd32,
        "linen" => 0xfaf0e6,
        "maroon" => 0x800000,
        "mediumaquamarine" => 0x66cdaa,
        "mediumblue" => 0x0000cd,
        "mediumorchid" => 0xba55d3,
        "mediumpurple" => 0x9370db,
        "mediumseagreen" => 0x3cb371,
        "mediumslateblue" => 0x7b68ee,
        "mediumspringgreen" => 0x00fa9a,
        "mediumturquoise" => 0x48d1cc,
        "mediumvioletred" => 0xc71585,
        "midnightblue" => 0x191970,
        "mintcream" => 0xf5fffa,
        "mistyrose" => 0xffe4e1,
        "moccasin" => 0xffe4b5,
        "navajowhite" => 0xffdead,
        "navy" => 0x000080,
        "oldlace" => 0xfdf5e6,
        "olive" => 0x808000,
        "olivedrab" => 0x6b8e23,
        "orange" => 0xffa500,
        "orangered" => 0xff4500,
        "orchid" => 0xda70d6,
        "palegoldenrod" => 0xeee8aa,
        "palegreen" => 0x98fb98,
        "paleturquoise" => 0xafeeee,
        "palevioletred" => 0xdb7093,
        "papayawhip" => 0xffefd5,
        "peachpuff" => 0xffdab9,
        "peru" => 0xcd853f,
        "pink" => 0xffc0cb,
        "plum" => 0xdda0dd,
        "powderblue" => 0xb0e0e6,
        "purple" => 0x800080,
        "rebeccapurple" => 0x663399,
        "red" => 0xff0000,
        "rosybrown" => 0xbc8f8f,
        "royalblue" => 0x4169e1,
        "saddlebrown" => 0x8b4513,
        "salmon" => 0xfa8072,
        "sandybrown" => 0xf4a460,
        "seagreen" => 0x2e8b57,
        "seashell" => 0xfff5ee,
        "sienna" => 0xa0522d,
        "silver" => 0xc0c0c0,
        "skyblue" => 0x87ceeb,
        "slateblue" => 0x6a5acd,
        "slategray" | "slategrey" => 0x708090,
        "snow" => 0xfffafa,
        "springgreen" => 0x00ff7f,
        "steelblue" => 0x4682b4,
        "tan" => 0xd2b48c,
        "teal" => 0x008080,
        "thistle" => 0xd8bfd8,
        "tomato" => 0xff6347,
        "turquoise" => 0x40e0d0,
        "violet" => 0xee82ee,
        "wheat" => 0xf5deb3,
        "white" => 0xffffff,
        "whitesmoke" => 0xf5f5f5,
        "yellow" => 0xffff00,
        "yellowgreen" => 0x9acd32,
        _ => {
            if let Some(hex) = lower.strip_prefix('#') {
                if !hex.is_ascii() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                let width = match hex.len() {
                    3 | 4 => 1,
                    6 | 8 => 2,
                    _ => return None,
                };
                let mut rgba = [255; 4];
                for (i, v) in rgba.iter_mut().take(hex.len() / width).enumerate() {
                    let byte = u8::from_str_radix(&hex[i * width..(i + 1) * width], 16).ok()?;
                    *v = if width == 1 { byte * 17 } else { byte };
                }
                return Some(rgba);
            }
            let inner = lower
                .strip_prefix("rgb(")
                .or_else(|| lower.strip_prefix("rgba("))?
                .strip_suffix(')')?;
            return rgb_function(inner);
        }
    };
    let [_, r, g, b] = rgb.to_be_bytes();
    Some([r, g, b, 255])
}

fn component(token: &str, max: f64) -> Option<u8> {
    let (raw, scale) = token.strip_suffix('%').map_or((token, max), |v| (v, 100.));
    let value = raw.parse::<f64>().ok().filter(|x| x.is_finite())?;
    Some(((value / scale).clamp(0., 1.) * 255.).round() as u8)
}

fn rgb_function(inner: &str) -> Option<[u8; 4]> {
    let mut rgb = [0, 0, 0, 255];
    let legacy = inner.contains(',');
    let (channels, alpha) = if legacy {
        let mut fields: Vec<_> = inner.split(',').map(str::trim).collect();
        let alpha = if fields.len() == 4 {
            fields.pop()
        } else {
            None
        };
        (fields, alpha)
    } else {
        let (body, alpha) = inner
            .split_once('/')
            .map_or((inner, None), |(v, a)| (v, Some(a.trim())));
        (body.split_ascii_whitespace().collect(), alpha)
    };
    if channels.len() != 3 {
        return None;
    }
    for (i, token) in channels.iter().enumerate() {
        if legacy && token.ends_with('%') != channels[0].ends_with('%') {
            return None;
        }
        rgb[i] = component(token, 255.)?;
    }
    if let Some(a) = alpha {
        rgb[3] = component(a, 1.)?;
    }
    Some(rgb)
}

#[cfg(test)]
mod tests {
    use super::parse_color;
    #[test]
    fn standard_named_colors_and_unknown_values() {
        assert_eq!(parse_color(" PaPaYaWhIp "), Some([255, 239, 213, 255]));
        assert_eq!(
            parse_color("lightgoldenrodyellow"),
            Some([250, 250, 210, 255])
        );
        assert_eq!(parse_color("darkslategrey"), parse_color("darkslategray"));
        assert_eq!(parse_color("cyan"), parse_color("aqua"));
        assert_eq!(parse_color("rebeccapurple"), Some([102, 51, 153, 255]));
        assert_eq!(parse_color("transparent"), Some([0; 4]));
        assert_eq!(parse_color("unknown-color"), None);
        assert_eq!(parse_color("grayish"), None);
        assert_eq!(parse_color("currentColor"), None);
    }

    #[test]
    fn alpha_and_channels() {
        assert_eq!(parse_color("#f0a8"), Some([255, 0, 170, 136]));
        assert_eq!(parse_color("#ff00aa88"), Some([255, 0, 170, 136]));
        assert_eq!(
            parse_color("rgb(100% 50% 0 / 50%)"),
            Some([255, 128, 0, 128])
        );
        assert_eq!(
            parse_color("rgba(200, 128, 0, .5)"),
            Some([200, 128, 0, 128])
        );
        assert_eq!(parse_color("rgb(200, bogus, 128, 0)"), None);
        assert_eq!(parse_color("rgb(10 20 30 40)"), None);
        assert_eq!(parse_color("#0+10"), None);
        assert_eq!(parse_color("rgb(1.3 2 nan)"), None);
    }
}
