//! 桌面开发预览专用。只读本进程 stdin，资源根由启动方提供。生产 FFI 将复用 Endpoint。
use base64::{engine::general_purpose::STANDARD, Engine};
use fl_host::{
    endpoint::{Endpoint, PROTOCOL},
    Error, ResourceKind, ResourceProvider,
};
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, Read, Write},
    path::Path,
};

fn error_code(error: &Error) -> &'static str {
    match error {
        Error::Closed => "closed",
        Error::Empty => "empty",
        Error::Stale => "stale",
        Error::Exhausted => "exhausted",
        Error::InvalidRoot => "invalid_root",
        Error::InvalidPoint => "invalid_point",
        Error::InvalidRange => "invalid_range",
        Error::QueueFull => "queue_full",
        Error::InvalidView => "invalid_view",
        Error::InvalidRequest => "invalid_request",
        Error::UnsupportedVersion => "unsupported_version",
        Error::Render(_) => "render_failed",
    }
}

fn execute(host: &mut Endpoint, line: &[u8]) -> Result<Value, Error> {
    let envelope: Value = serde_json::from_slice(line).map_err(|_| Error::InvalidRequest)?;
    let protocol = envelope["protocol"]
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .ok_or(Error::UnsupportedVersion)?;
    let payload = serde_json::to_vec(&envelope["request"]).map_err(|_| Error::InvalidRequest)?;
    let mut reply = host.dispatch(protocol, &payload)?;
    if !reply.png.is_empty() {
        reply.metadata["png"] = Value::String(STANDARD.encode(reply.png));
    }
    Ok(reply.metadata)
}

// 只在预览进程的单线程串行命令中使用。回调期间没有其它命令在读取 stdin。
struct Package(Vec<fl_engine::fonts::LoadedFont>);

// 只在宿主显式启用时读取一次。普通命令和页面资源请求都不能更改字体表。
fn device_fonts(input: &mut impl Read) -> io::Result<Package> {
    fn number(input: &mut impl Read) -> io::Result<u32> {
        let mut bytes = [0; 4];
        input.read_exact(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }
    let count = number(input)?;
    if !(1..=12).contains(&count) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut remaining = 96 * 1024 * 1024;
    let mut fonts = Vec::new();
    for _ in 0..count {
        let index = number(input)?;
        let length = number(input)?;
        if length == 0 || length > 48 * 1024 * 1024 || length > remaining {
            return Err(io::ErrorKind::InvalidData.into());
        }
        remaining -= length;
        let mut bytes = vec![0; length as usize];
        input.read_exact(&mut bytes)?;
        let face = fl_engine::fonts::LoadedFont::device_face(std::sync::Arc::new(bytes), index)
            .map_err(|_| io::ErrorKind::InvalidData)?;
        fonts.push(face);
    }
    Ok(Package(fonts))
}

impl ResourceProvider for Package {
    fn fallback_fonts(&self) -> &[fl_engine::fonts::LoadedFont] {
        &self.0
    }

    fn read(&self, kind: ResourceKind, key: &str, max: u64) -> Option<Vec<u8>> {
        let kind = match kind {
            ResourceKind::Stylesheet => "stylesheet",
            ResourceKind::Font => "font",
            ResourceKind::Image => "image",
            ResourceKind::Frame => "frame",
            ResourceKind::Audio => "audio",
            ResourceKind::Script => "script",
        };
        let request = json!({"protocol":PROTOCOL, "resource":{"kind":kind,"key":key,"limit":max}});
        // 协议失步时不能把二进制内容重新解释为下一条命令。
        match exchange(&request, max) {
            Ok(data) => data,
            Err(_) => std::process::exit(2),
        }
    }
}

fn exchange(request: &Value, max: u64) -> io::Result<Option<Vec<u8>>> {
    let mut output = io::stdout().lock();
    serde_json::to_writer(&mut output, request)?;
    output.write_all(b"\n")?;
    output.flush()?;
    let mut input = io::stdin().lock();
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    let size = u32::from_le_bytes(header);
    if size == u32::MAX {
        return Ok(None);
    }
    if u64::from(size) > max {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; size as usize];
    input.read_exact(&mut bytes)?;
    Ok(Some(bytes))
}

fn main() -> io::Result<()> {
    let root = std::env::args_os()
        .nth(1)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let package = match std::env::args_os().nth(2) {
        None => Package(Vec::new()),
        Some(flag)
            if flag == "--device-fonts"
                && (root == "--package" || root == "--interactive" || root == "--card-demo") =>
        {
            let fonts = device_fonts(&mut io::stdin().lock())?;
            let mut output = io::stdout().lock();
            writeln!(
                output,
                "{}",
                json!({"protocol":PROTOCOL, "fonts":fonts.0.len()})
            )?;
            output.flush()?;
            fonts
        }
        Some(_) => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let mut host = if root == "--card-demo" {
        Endpoint::interactive_card(
            std::sync::Arc::new(package),
            ["showAnswer".to_owned()].into(),
        )
    } else if root == "--interactive" {
        Endpoint::interactive(std::sync::Arc::new(package))
    } else if root == "--package" {
        Endpoint::package(std::sync::Arc::new(package))
    } else {
        Endpoint::new(Path::new(&root)).map_err(|_| io::ErrorKind::InvalidInput)?
    };
    loop {
        let mut line = Vec::new();
        let n = io::stdin()
            .lock()
            .take(1_048_577)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        if n > 1_048_576 || !line.ends_with(b"\n") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut result = match execute(&mut host, &line) {
            Ok(data) => data,
            Err(error) => json!({"error":error_code(&error)}),
        };
        result["protocol"] = json!(PROTOCOL);
        let mut output = io::stdout().lock();
        serde_json::to_writer(&mut output, &result)?;
        output.write_all(b"\n")?;
        output.flush()?;
        if result["closed"] == true {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fl_host::{Session, View};

    #[test]
    fn rejects_invalid_font_headers_without_reading_payloads() {
        for input in [
            vec![0],
            vec![13],
            vec![1, 0, 0],
            vec![1, 0, 48 * 1024 * 1024 + 1],
            vec![1, 0, 4, 0],
        ] {
            let data: Vec<u8> = input.into_iter().flat_map(u32::to_le_bytes).collect();
            assert_eq!(
                device_fonts(&mut data.as_slice()).err().unwrap().kind(),
                io::ErrorKind::InvalidData
            );
        }
        let mut short = &[1, 0, 0, 0, 1][..];
        assert_eq!(
            device_fonts(&mut short).err().unwrap().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    #[ignore = "需要本地提供 FL_DEVICE_FONTS JSON，设备字体不参与对照"]
    fn unstyled_multilingual_pages_use_real_device_fonts() {
        let entries: Vec<(String, u32)> =
            serde_json::from_str(&std::env::var("FL_DEVICE_FONTS").unwrap()).unwrap();
        let mut wire = (entries.len() as u32).to_le_bytes().to_vec();
        for (path, index) in entries {
            let bytes = std::fs::read(path).unwrap();
            wire.extend(index.to_le_bytes());
            wire.extend((bytes.len() as u32).to_le_bytes());
            wire.extend(bytes);
        }
        let fonts = std::sync::Arc::new(device_fonts(&mut wire.as_slice()).unwrap());
        drop(wire);
        let mut session = Session::default();
        for text in [
            "春の朝に駅で会う",
            "江边的清晨",
            "العربية",
            "河岸の駅 العربية",
        ] {
            let v = session
                .load_package(
                    &format!("<!doctype html><body>{text}"),
                    fonts.clone(),
                    View::default(),
                )
                .unwrap();
            let page = session.snapshot(v).unwrap();
            assert_eq!(page.text.body.value.trim(), text);
            let mut count = 0;
            for cmd in &page.frame.commands {
                if let fl_engine::frame::Command::GlyphRun { glyphs, .. } = cmd {
                    count += glyphs.len();
                    assert!(glyphs.iter().all(|g| g.glyph_id != 0));
                }
            }
            assert!(count > 0);
            let image = fl_engine::rasterize(&page.frame, &page.fonts).unwrap();
            assert!(image
                .data()
                .chunks_exact(4)
                .any(|p| p != &image.data()[..4]));
            println!("字形数 {count}，缺字 0");
        }
    }
}
