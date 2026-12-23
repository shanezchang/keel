use anyhow::Result;
use serde::Serialize;

const DEFAULT_BYPASS: &str = "localhost;127.*;10.*;172.16.*;172.17.*;172.18.*;172.19.*;172.20.*;172.21.*;172.22.*;172.23.*;172.24.*;172.25.*;172.26.*;172.27.*;172.28.*;172.29.*;172.30.*;172.31.*;192.168.*;*.local;<local>";

#[derive(Debug, Clone, Serialize)]
pub struct WinInetStatus {
    pub enabled: bool,
    pub server: String,
    pub bypass: String,
}

#[cfg(windows)]
mod imp {
    use super::{DEFAULT_BYPASS, WinInetStatus};
    use anyhow::{Context, Result, bail};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Networking::WinInet::{
        INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED, InternetSetOptionW,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_SZ, RegCloseKey,
        RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };

    const SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

    fn wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn open_inet_key(access: u32) -> Result<HKEY> {
        let subkey_w = wide_null(SUBKEY);
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey_w.as_ptr(), 0, access, &mut hkey) };
        if rc != 0 {
            bail!("RegOpenKeyExW failed with Windows error code {rc}");
        }
        Ok(hkey)
    }

    fn query_dword(hkey: HKEY, name: &str) -> u32 {
        let name_w = wide_null(name);
        let mut val: u32 = 0;
        let mut size: u32 = std::mem::size_of::<u32>() as u32;
        let mut ty: u32 = 0;
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                std::ptr::null_mut(),
                &mut ty,
                (&mut val as *mut u32).cast(),
                &mut size,
            )
        };
        if rc == 0 && ty == REG_DWORD { val } else { 0 }
    }

    fn query_string(hkey: HKEY, name: &str) -> String {
        let name_w = wide_null(name);
        let mut size: u32 = 0;
        let mut ty: u32 = 0;
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                std::ptr::null_mut(),
                &mut ty,
                std::ptr::null_mut(),
                &mut size,
            )
        };
        if rc != 0 || size == 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        let rc2 = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                std::ptr::null_mut(),
                &mut ty,
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if rc2 != 0 {
            return String::new();
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    fn set_dword(hkey: HKEY, name: &str, value: u32) -> Result<()> {
        let name_w = wide_null(name);
        let rc = unsafe {
            RegSetValueExW(
                hkey,
                name_w.as_ptr(),
                0,
                REG_DWORD,
                (&value as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        };
        if rc != 0 {
            bail!("RegSetValueExW({name}) failed with code {rc}");
        }
        Ok(())
    }

    fn set_string(hkey: HKEY, name: &str, value: &str) -> Result<()> {
        let name_w = wide_null(name);
        let val_w = wide_null(value);
        let rc = unsafe {
            RegSetValueExW(
                hkey,
                name_w.as_ptr(),
                0,
                REG_SZ,
                val_w.as_ptr().cast(),
                (val_w.len() * std::mem::size_of::<u16>()) as u32,
            )
        };
        if rc != 0 {
            bail!("RegSetValueExW({name}) failed with code {rc}");
        }
        Ok(())
    }

    fn notify_wininet_refresh() {
        unsafe {
            InternetSetOptionW(
                std::ptr::null_mut(),
                INTERNET_OPTION_SETTINGS_CHANGED,
                std::ptr::null_mut(),
                0,
            );
            InternetSetOptionW(
                std::ptr::null_mut(),
                INTERNET_OPTION_REFRESH,
                std::ptr::null_mut(),
                0,
            );
        }
    }

    pub fn status() -> Result<WinInetStatus> {
        let hkey = open_inet_key(KEY_READ).context("failed to read WinINET registry")?;
        let enabled = query_dword(hkey, "ProxyEnable") != 0;
        let server = query_string(hkey, "ProxyServer");
        let bypass = query_string(hkey, "ProxyOverride");
        unsafe { RegCloseKey(hkey) };
        Ok(WinInetStatus {
            enabled,
            server,
            bypass,
        })
    }

    pub fn enable(mixed_port: u16) -> Result<()> {
        let hkey = open_inet_key(KEY_SET_VALUE).context("failed to open WinINET for writing")?;
        let server = format!("127.0.0.1:{mixed_port}");
        let res = (|| -> Result<()> {
            set_dword(hkey, "ProxyEnable", 1)?;
            set_string(hkey, "ProxyServer", &server)?;
            set_string(hkey, "ProxyOverride", DEFAULT_BYPASS)?;
            Ok(())
        })();
        unsafe { RegCloseKey(hkey) };
        res?;
        notify_wininet_refresh();
        Ok(())
    }

    pub fn disable() -> Result<()> {
        let hkey = open_inet_key(KEY_SET_VALUE).context("failed to open WinINET for writing")?;
        let res = set_dword(hkey, "ProxyEnable", 0);
        unsafe { RegCloseKey(hkey) };
        res?;
        notify_wininet_refresh();
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::WinInetStatus;
    use anyhow::{Result, bail};

    pub fn status() -> Result<WinInetStatus> {
        Ok(WinInetStatus {
            enabled: false,
            server: String::new(),
            bypass: String::new(),
        })
    }

    pub fn enable(_mixed_port: u16) -> Result<()> {
        bail!("WinINET proxy control is only supported on Windows")
    }

    pub fn disable() -> Result<()> {
        bail!("WinINET proxy control is only supported on Windows")
    }
}

pub fn get_status() -> Result<WinInetStatus> {
    imp::status()
}

pub fn enable_proxy(mixed_port: u16) -> Result<()> {
    imp::enable(mixed_port)
}

pub fn disable_proxy() -> Result<()> {
    imp::disable()
}
