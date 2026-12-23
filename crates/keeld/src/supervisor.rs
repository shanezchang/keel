use anyhow::{Context, Result};
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use tracing::{info, warn};

#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(windows)]
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
#[cfg(windows)]
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

struct ManagedChild {
    child: Child,
    #[cfg(windows)]
    job_handle: HANDLE,
}

impl ManagedChild {
    fn spawn(binary: &Path, core_dir: &Path, runtime_yaml: &Path, log_path: &Path) -> Result<Self> {
        let (stdout_cfg, stderr_cfg) = open_rotating_log_stdio(log_path);

        let mut cmd = Command::new(binary);
        cmd.arg("-d")
            .arg(core_dir)
            .arg("-f")
            .arg(runtime_yaml)
            .stdout(stdout_cfg)
            .stderr(stderr_cfg);

        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn proxy core {}", binary.display()))?;

        #[cfg(windows)]
        let job_handle = unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(std::io::Error::last_os_error())
                    .context("CreateJobObjectW failed for proxy core");
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                return Err(std::io::Error::last_os_error())
                    .context("SetInformationJobObject failed");
            }

            let proc_handle = child.as_raw_handle() as HANDLE;
            if AssignProcessToJobObject(job, proc_handle) == 0 {
                CloseHandle(job);
                return Err(std::io::Error::last_os_error())
                    .context("AssignProcessToJobObject failed");
            }
            job
        };

        Ok(Self {
            child,
            #[cfg(windows)]
            job_handle,
        })
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    #[cfg(windows)]
    fn working_set_mb(&self) -> Option<u64> {
        unsafe {
            let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            let handle = self.child.as_raw_handle() as HANDLE;
            if K32GetProcessMemoryInfo(handle, &mut counters, counters.cb) != 0 {
                Some((counters.WorkingSetSize as u64) / (1024 * 1024))
            } else {
                None
            }
        }
    }

    #[cfg(not(windows))]
    fn working_set_mb(&self) -> Option<u64> {
        None
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        #[cfg(windows)]
        unsafe {
            if !self.job_handle.is_null() {
                CloseHandle(self.job_handle);
            }
        }
    }
}

fn open_rotating_log_stdio(log_path: &Path) -> (Stdio, Stdio) {
    if let Some(parent) = log_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(log_path)
        && meta.len() >= MAX_LOG_BYTES
    {
        let rotated = log_path.with_extension("log.1");
        let _ = fs::remove_file(&rotated);
        let _ = fs::rename(log_path, &rotated);
    }
    if let Ok(file) = OpenOptions::new().create(true).append(true).open(log_path)
        && let Ok(err_file) = file.try_clone()
    {
        return (Stdio::from(file), Stdio::from(err_file));
    }
    (Stdio::null(), Stdio::null())
}

pub struct CoreSupervisor {
    binary: PathBuf,
    core_dir: PathBuf,
    runtime_yaml: PathBuf,
    log_path: PathBuf,
    current: Option<ManagedChild>,
}

// ManagedChild owns raw HANDLE only accessed behind Tokio Mutex in keeld.
unsafe impl Send for CoreSupervisor {}

impl CoreSupervisor {
    pub fn new(
        binary: PathBuf,
        core_dir: PathBuf,
        runtime_yaml: PathBuf,
        log_path: PathBuf,
    ) -> Self {
        Self {
            binary,
            core_dir,
            runtime_yaml,
            log_path,
            current: None,
        }
    }

    pub fn start(&mut self) -> Result<u32> {
        if let Some(child) = &mut self.current
            && child.is_alive()
        {
            return Ok(child.pid());
        }
        let managed = ManagedChild::spawn(
            &self.binary,
            &self.core_dir,
            &self.runtime_yaml,
            &self.log_path,
        )?;
        let pid = managed.pid();
        info!(
            pid,
            binary = %self.binary.display(),
            log = %self.log_path.display(),
            "spawned supervised proxy core"
        );
        self.current = Some(managed);
        Ok(pid)
    }

    pub fn stop(&mut self) {
        if let Some(child) = self.current.take() {
            info!(pid = child.pid(), "stopping supervised proxy core");
            drop(child);
        }
    }

    pub fn restart(&mut self) -> Result<u32> {
        warn!("restarting supervised proxy core");
        self.stop();
        self.start()
    }

    pub fn is_alive(&mut self) -> bool {
        self.current.as_mut().map(|c| c.is_alive()).unwrap_or(false)
    }

    pub fn pid(&self) -> Option<u32> {
        self.current.as_ref().map(|c| c.pid())
    }

    pub fn memory_mb(&self) -> Option<u64> {
        self.current.as_ref().and_then(|c| c.working_set_mb())
    }
}
