use std::io;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub const SETTLE_TURN: &str = "test/settleTurn";
pub const ASK: &str = "test/ask";
pub const EMIT: &str = "test/emit";

const CONTROL_POLL: Duration = Duration::from_millis(20);

pub struct ControlRequest {
    pub method: &'static str,
    pub params: Value,
}

pub fn settle(method: &str, result: Value, thread_id: Option<&str>) -> ControlRequest {
    let mut params = json!({ "method": method, "result": result });
    if let Some(thread_id) = thread_id {
        params["threadId"] = json!(thread_id);
    }
    ControlRequest {
        method: SETTLE_TURN,
        params,
    }
}

pub fn refuse(method: &str, code: i64, error: &str) -> ControlRequest {
    ControlRequest {
        method: SETTLE_TURN,
        params: json!({ "method": method, "code": code, "error": error }),
    }
}

pub fn settle_start(turn_id: &str, status: &str, thread_id: Option<&str>) -> ControlRequest {
    settle(
        "turn/start",
        json!({ "turn": turn(turn_id, status) }),
        thread_id,
    )
}

pub fn ask(request_id: Option<Value>, method: &str, params: Value) -> ControlRequest {
    let mut ask = json!({ "method": method, "params": params });
    if let Some(request_id) = request_id {
        ask["requestId"] = request_id;
    }
    ControlRequest {
        method: ASK,
        params: ask,
    }
}

pub fn emit(method: &str, params: Value) -> ControlRequest {
    ControlRequest {
        method: EMIT,
        params: json!({ "method": method, "params": params }),
    }
}

pub fn complete(thread_id: &str, turn_id: &str, status: &str) -> ControlRequest {
    emit(
        "turn/completed",
        json!({ "threadId": thread_id, "turn": turn(turn_id, status) }),
    )
}

fn turn(id: &str, status: &str) -> Value {
    json!({ "id": id, "items": [], "status": status })
}

pub fn write_port(control_file: &Path, port: u16) -> io::Result<()> {
    let mut partial = control_file.as_os_str().to_owned();
    partial.push(format!(".{}.partial", std::process::id()));
    std::fs::write(&partial, port.to_string())?;
    std::fs::rename(&partial, control_file)
}

pub fn own_control_file(control_file: &Path) -> std::path::PathBuf {
    let mut own = control_file.as_os_str().to_owned();
    own.push(format!(".{}", std::process::id()));
    own.into()
}

pub fn every_port(control_file: &Path) -> Vec<u16> {
    let (Some(folder), Some(name)) = (control_file.parent(), control_file.file_name()) else {
        return Vec::new();
    };
    let prefix = format!("{}.", name.to_string_lossy());
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.strip_prefix(&prefix)
                .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit()))
        })
        .filter_map(|entry| read_port(&entry.path()).ok())
        .collect()
}

pub fn read_port(control_file: &Path) -> io::Result<u16> {
    let text = std::fs::read_to_string(control_file)?;
    text.trim().parse().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} holds no port: {text:?}", control_file.display()),
        )
    })
}

pub fn wait_for_port(control_file: &Path, within: Duration) -> io::Result<u16> {
    let deadline = Instant::now() + within;
    loop {
        match read_port(control_file) {
            Ok(port) => return Ok(port),
            Err(error) if Instant::now() >= deadline => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "fake-codex wrote no port to {} within {within:?}: {error}",
                        control_file.display()
                    ),
                ));
            }
            Err(_) => thread::sleep(CONTROL_POLL),
        }
    }
}
