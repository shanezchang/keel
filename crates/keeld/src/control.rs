use crate::watchdog::WatchdogSnapshot;
use anyhow::Result;
use keel_core::config::{KeelConfig, KeelPaths};
use keel_core::ledger::Ledger;
use keel_core::mihomo::MihomoClient;
use serde_json::json;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;
use tracing::{error, info};

pub async fn run_control_server(
    cfg: KeelConfig,
    paths: KeelPaths,
    secret: String,
    state: Arc<RwLock<WatchdogSnapshot>>,
) -> Result<()> {
    let listener = TcpListener::bind(&cfg.watchdog.control_addr).await?;
    info!(addr = %cfg.watchdog.control_addr, "control API listening");

    loop {
        let (stream, _) = listener.accept().await?;
        let cfg = cfg.clone();
        let paths = paths.clone();
        let secret = secret.clone();
        let state = Arc::clone(&state);

        tokio::spawn(async move {
            if let Err(e) = handle_connection(stream, cfg, paths, secret, state).await {
                error!("control API request error: {e}");
            }
        });
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    cfg: KeelConfig,
    paths: KeelPaths,
    secret: String,
    state: Arc<RwLock<WatchdogSnapshot>>,
) -> Result<()> {
    let mut buf = vec![0u8; 4096];
    let n = stream.read(&mut buf).await?;
    if n == 0 {
        return Ok(());
    }
    let req_text = String::from_utf8_lossy(&buf[..n]);
    let mut lines = req_text.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");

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
            let client = MihomoClient::new(&cfg.core.controller_addr, &secret)?;
            match client.reload_config(&paths.runtime_file()).await {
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
