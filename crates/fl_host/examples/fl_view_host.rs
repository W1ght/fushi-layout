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
struct Package;

impl ResourceProvider for Package {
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
    let mut host = if root == "--card-demo" {
        Endpoint::interactive_card(
            std::sync::Arc::new(Package),
            ["showAnswer".to_owned()].into(),
        )
    } else if root == "--interactive" {
        Endpoint::interactive(std::sync::Arc::new(Package))
    } else if root == "--package" {
        Endpoint::package(std::sync::Arc::new(Package))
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
