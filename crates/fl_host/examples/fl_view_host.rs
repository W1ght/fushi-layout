//! 桌面开发预览专用。只读本进程 stdin，资源根由启动方提供。生产 FFI 将复用 Endpoint。
use base64::{engine::general_purpose::STANDARD, Engine};
use fl_host::{
    endpoint::{Endpoint, PROTOCOL},
    Error,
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

fn main() -> io::Result<()> {
    let root = std::env::args_os()
        .nth(1)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let mut host = Endpoint::new(Path::new(&root)).map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        let mut line = Vec::new();
        let n = input
            .by_ref()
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
        serde_json::to_writer(&mut output, &result)?;
        output.write_all(b"\n")?;
        output.flush()?;
        if result["closed"] == true {
            break;
        }
    }
    Ok(())
}
