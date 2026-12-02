use crate::config::Config;
use crate::worker::WorkerStatus;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug, Serialize, Deserialize)]
pub enum IpcRequest {
    GetState,
    UpdateConfig { config: Config, save: bool },
    SetPaused(bool),
    Quit,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum IpcResponse {
    State { config: Config, status: WorkerStatus },
    Ok,
    Err(String),
}

pub fn port_file_path() -> PathBuf {
    std::env::temp_dir().join("drp_music_rpc_port.txt")
}

pub fn write_port_file(port: u16) {
    let _ = fs::write(port_file_path(), port.to_string());
}

pub fn remove_port_file() {
    let _ = fs::remove_file(port_file_path());
}

pub fn read_port() -> Option<u16> {
    let raw = fs::read_to_string(port_file_path()).ok()?;
    raw.trim().parse::<u16>().ok()
}

pub fn bind_loopback() -> Result<(TcpListener, u16), String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("IPC bind failed: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("IPC local_addr failed: {e}"))?
        .port();
    Ok((listener, port))
}

pub fn ipc_call(req: &IpcRequest) -> Result<IpcResponse, String> {
    let port = read_port().ok_or_else(|| "Демон не запущен".to_string())?;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(350))
        .map_err(|e| format!("Нет связи с фоновым процессом: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1200)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1200)));

    let line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    stream
        .write_all(format!("{line}\n").as_bytes())
        .map_err(|e| format!("IPC write: {e}"))?;
    let _ = stream.flush();

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    reader
        .read_line(&mut resp_line)
        .map_err(|e| format!("IPC read: {e}"))?;
    serde_json::from_str::<IpcResponse>(resp_line.trim())
        .map_err(|e| format!("IPC parse: {e}"))
}

pub fn wait_for_daemon(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if matches!(ipc_call(&IpcRequest::GetState), Ok(IpcResponse::State { .. })) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    false
}
