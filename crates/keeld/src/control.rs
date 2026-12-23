use crate::watchdog::WatchdogSnapshot;
use anyhow::Result;
use keel_core::config::{KeelConfig, KeelPaths};
use keel_core::ledger::Ledger;
use keel_core::mihomo::MihomoClient;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;
use tracing::{error, info};

const MAX_HEADER_BYTES: usize = 16 * 1024;

pub async fn run_control_server(
    cfg: KeelConfig,
    paths: KeelPaths,
    runtime_path: PathBuf,
    secret: String,
    state: Arc<RwLock<WatchdogSnapshot>>,
) -> Result<()> {
    let listener = TcpListener::bind(&cfg.watchdog.control_addr).await?;
    info!(addr = %cfg.watchdog.control_addr, "control API listening");

    loop {
        let (stream, _) = listener.accept().await?;
        let cfg = cfg.clone();
        let paths = paths.clone();
        let runtime_path = runtime_path.clone();
        let secret = secret.clone();
        let state = Arc::clone(&state);

        tokio::spawn(async move {
            if let Err(e) = handle_connection(stream, cfg, paths, runtime_path, secret, state).await
            {
                error!("control API request error: {e}");
            }
        });
    }
}

async fn read_http_headers(stream: &mut TcpStream) -> Result<Option<String>> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];

    loop {
        let read_res = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut chunk)).await;
        let n = match read_res {
            Ok(Ok(n)) => n,
            Ok(Err(e)) => return Err(e.into()),
            Err(_) => return Ok(None),
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= MAX_HEADER_BYTES {
            break;
        }
    }

    if buf.is_empty() {
        return Ok(None);
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

async fn handle_connection(
    mut stream: TcpStream,
    cfg: KeelConfig,
    paths: KeelPaths,
    runtime_path: PathBuf,
    secret: String,
    state: Arc<RwLock<WatchdogSnapshot>>,
) -> Result<()> {
    let Some(req_text) = read_http_headers(&mut stream).await? else {
        return Ok(());
    };

    let mut lines = req_text.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_path = parts.next().unwrap_or("/");
    let path = raw_path.split('?').next().unwrap_or("/");

    let mut authorized = false;
    let expected_auth = format!("Bearer {secret}");
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("authorization")
            && v.trim() == expected_auth
        {
            authorized = true;
        }
    }

    if !authorized {
        write_json(&mut stream, 401, &json!({ "error": "unauthorized" })).await?;
        return Ok(());
    }

    match (method, path) {
        ("GET", "/health") => {
            write_json(&mut stream, 200, &json!({ "ok": true })).await?;
        }
        ("GET", "/status") => {
            let snap = state.read().await.clone();
            write_json(&mut stream, 200, &snap).await?;
        }
        ("POST", "/reload") => {
            let yaml = std::fs::read_to_string(&runtime_path)?;
            let client = MihomoClient::new(&cfg.core.controller_addr, &secret)?;
            match client.reload_config_payload(&yaml).await {
                Ok(()) => write_json(&mut stream, 200, &json!({ "reloaded": true })).await?,
                Err(e) => {
                    write_json(&mut stream, 500, &json!({ "error": e.to_string() })).await?;
                }
            }
        }
        ("GET", "/events") => {
            let ledger = Ledger::open(&paths.db_file())?;
            let events = ledger.recent(50)?;
            write_json(&mut stream, 200, &events).await?;
        }
        _ => {
            write_json(&mut stream, 404, &json!({ "error": "not found" })).await?;
        }
    }

    Ok(())
}

async fn write_json<T: serde::Serialize>(
    stream: &mut TcpStream,
    status: u16,
    body: &T,
) -> Result<()> {
    let reason = match status {
        200 => "OK",
        401 => "Unauthorized",
        404 => "Not Found",
        _ => "Internal Server Error",
    };
    let payload = serde_json::to_string(body)?;
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        payload.len(),
        payload
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.shutdown().await?;
    Ok(())
}
