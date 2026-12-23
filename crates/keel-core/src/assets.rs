use crate::config::KeelPaths;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;
use std::time::Duration;

const MIHOMO_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/MetaCubeX/mihomo/releases/latest";
const ZASHBOARD_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/Zephyruso/zashboard/releases/latest";

const GEODATA_ASSETS: &[(&str, &str)] = &[
    (
        "Country.mmdb",
        "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/country.mmdb",
    ),
    (
        "geoip.dat",
        "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geoip.dat",
    ),
    (
        "geosite.dat",
        "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geosite.dat",
    ),
];

#[derive(Debug, Clone, Serialize)]
pub struct AssetStatus {
    pub standalone_core_present: bool,
    pub standalone_core_path: String,
    pub country_mmdb_present: bool,
    pub geoip_dat_present: bool,
    pub geosite_dat_present: bool,
    pub zashboard_present: bool,
}

pub fn inspect_assets(paths: &KeelPaths) -> AssetStatus {
    let core_bin = paths.standalone_core_binary();
    let core_dir = paths.core_dir();
    AssetStatus {
        standalone_core_present: core_bin.exists(),
        standalone_core_path: core_bin.display().to_string(),
        country_mmdb_present: core_dir.join("Country.mmdb").exists(),
        geoip_dat_present: core_dir.join("geoip.dat").exists(),
        geosite_dat_present: core_dir.join("geosite.dat").exists(),
        zashboard_present: paths.ui_dir().join("index.html").exists(),
    }
}

pub async fn install_mihomo_and_geodata(
    paths: &KeelPaths,
    proxy_port: Option<u16>,
) -> Result<String> {
    paths.ensure_dirs()?;
    let client = build_http_client(proxy_port)?;

    let release = fetch_json_with_retry(&client, MIHOMO_LATEST_RELEASE_API).await?;
    let tag = release["tag_name"]
        .as_str()
        .unwrap_or("unknown")
        .to_string();
    let assets = release["assets"]
        .as_array()
        .context("release JSON missing `assets` array")?;

    let target_asset = assets
        .iter()
        .find(|a| {
            let name = a["name"].as_str().unwrap_or("");
            name.starts_with("mihomo-windows-amd64-v")
                && name.ends_with(".zip")
                && !name.contains("compatible")
                && !name.contains("go120")
                && !name.contains("go122")
        })
        .or_else(|| {
            assets.iter().find(|a| {
                let name = a["name"].as_str().unwrap_or("");
                name.starts_with("mihomo-windows-amd64-")
                    && name.ends_with(".zip")
                    && !name.contains("compatible")
            })
        })
        .context("could not find Windows amd64 zip asset in latest mihomo release")?;

    let dl_url = target_asset["browser_download_url"]
        .as_str()
        .context("asset missing browser_download_url")?;

    let zip_bytes = download_bytes_with_retry(&client, dl_url).await?;
    extract_single_exe_from_zip(&zip_bytes, &paths.standalone_core_binary())?;

    for (filename, url) in GEODATA_ASSETS {
        let bytes = download_bytes_with_retry(&client, url).await?;
        atomic_write(&paths.core_dir().join(filename), &bytes)?;
    }

    Ok(tag)
}

pub async fn install_zashboard_ui(paths: &KeelPaths, proxy_port: Option<u16>) -> Result<String> {
    paths.ensure_dirs()?;
    let client = build_http_client(proxy_port)?;

    let release = fetch_json_with_retry(&client, ZASHBOARD_LATEST_RELEASE_API).await?;
    let tag = release["tag_name"]
        .as_str()
        .unwrap_or("unknown")
        .to_string();
    let assets = release["assets"]
        .as_array()
        .context("zashboard release JSON missing `assets` array")?;

    let target_asset = assets
        .iter()
        .find(|a| a["name"].as_str() == Some("dist.zip"))
        .or_else(|| {
            assets.iter().find(|a| {
                let n = a["name"].as_str().unwrap_or("");
                n.ends_with(".zip") && n.contains("dist")
            })
        })
        .context("could not find dist.zip in latest zashboard release")?;

    let dl_url = target_asset["browser_download_url"]
        .as_str()
        .context("zashboard asset missing browser_download_url")?;

    let zip_bytes = download_bytes_with_retry(&client, dl_url).await?;
    extract_zip_tree(&zip_bytes, &paths.ui_dir())?;
    Ok(tag)
}

fn build_http_client(proxy_port: Option<u16>) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .user_agent("keel-asset-installer/0.3");
    if let Some(port) = proxy_port {
        let proxy = reqwest::Proxy::all(format!("http://127.0.0.1:{port}"))?;
        builder = builder.proxy(proxy);
    }
    Ok(builder.build()?)
}

async fn fetch_json_with_retry(client: &reqwest::Client, url: &str) -> Result<Value> {
    let mut last_err = String::new();
    for attempt in 1..=3u8 {
        match client.get(url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                Ok(v) => return Ok(v),
                Err(e) => last_err = e.to_string(),
            },
            Ok(resp) => last_err = format!("HTTP {}", resp.status()),
            Err(e) => last_err = e.to_string(),
        }
        if attempt < 3 {
            tokio::time::sleep(Duration::from_secs(u64::from(attempt))).await;
        }
    }
    bail!("failed to query {url} after 3 attempts: {last_err}")
}

async fn download_bytes_with_retry(client: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let mut last_err = String::new();
    for attempt in 1..=3u8 {
        match client.get(url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                Ok(bytes) if !bytes.is_empty() => return Ok(bytes.to_vec()),
                Ok(_) => last_err = "empty payload".to_string(),
                Err(e) => last_err = e.to_string(),
            },
            Ok(resp) => last_err = format!("HTTP {}", resp.status()),
            Err(e) => last_err = e.to_string(),
        }
        if attempt < 3 {
            tokio::time::sleep(Duration::from_secs(u64::from(attempt))).await;
        }
    }
    bail!("failed to download {url} after 3 attempts: {last_err}")
}

fn extract_single_exe_from_zip(zip_bytes: &[u8], dest: &Path) -> Result<()> {
    let reader = Cursor::new(zip_bytes);
    let mut archive = zip::ZipArchive::new(reader).context("failed to open mihomo zip archive")?;
    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx)?;
        if entry.name().ends_with(".exe") {
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf)?;
            atomic_write(dest, &buf)?;
            return Ok(());
        }
    }
    bail!("no .exe binary found inside mihomo archive");
}

fn extract_zip_tree(zip_bytes: &[u8], dest_dir: &Path) -> Result<()> {
    let reader = Cursor::new(zip_bytes);
    let mut archive = zip::ZipArchive::new(reader).context("failed to open UI zip archive")?;
    fs::create_dir_all(dest_dir)?;

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx)?;
        let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        let stripped = rel.strip_prefix("dist").unwrap_or(&rel);
        if stripped.as_os_str().is_empty() {
            continue;
        }
        let target = dest_dir.join(stripped);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf)?;
            fs::write(&target, buf)?;
        }
    }
    Ok(())
}

fn atomic_write(dest: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    if let Err(err) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            bail!(
                "cannot replace {} while it is running; stop `keeld` or `KeelService` first ({err})",
                dest.display()
            );
        }
        return Err(err).with_context(|| format!("failed to replace {}", dest.display()));
    }
    Ok(())
}
