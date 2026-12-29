//! The receiver owns a separate lease from the desktop. Only startup and
//! discovery take the short launch lock, never the lifetime of a GUI.
use crate::{i18n::msg, receiver::QualityMode, settings};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, TryLockError},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const ADDRESS: &str = "receiver.json";
const TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(30);

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Endpoint {
    pub port: u16,
    pub pid: u32,
    pub token: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Startup {
    pub dir: PathBuf,
    pub pin: Option<String>,
    pub quality: QualityMode,
}

pub(super) fn bootstrap() -> Result<Startup> {
    // The PIN never enters the process list, environment or discovery file.
    serde_json::from_reader(io::stdin().lock().take(64 * 1024)).context("无法读取接收器启动配置")
}

fn lock_file(dir: &Path, name: &str) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(name))
}

fn launch_lock(dir: &Path) -> Result<File> {
    let gate = lock_file(dir, "receiver-start.lock")?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match gate.try_lock() {
            Ok(()) => return Ok(gate),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => thread::sleep(POLL),
            Err(e) => return Err(e).context(msg::RECEIVER_RETRY),
        }
    }
}

pub(super) struct Owner {
    dir: PathBuf,
    _lease: File,
}

fn clear(dir: &Path) -> io::Result<()> {
    match fs::remove_file(dir.join(ADDRESS)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub(super) fn claim(dir: &Path) -> Result<Owner> {
    let lease = lock_file(dir, "receiver.lock")?;
    lease.try_lock().context("接收器已在运行")?;
    clear(dir)?;
    Ok(Owner {
        dir: dir.to_owned(),
        _lease: lease,
    })
}

impl Owner {
    pub(super) fn publish(&self, ep: &Endpoint) -> Result<()> {
        settings::atomic_write(&self.dir, ADDRESS, &serde_json::to_vec(ep)?)
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        // Remove our own endpoint *before* releasing the lease to a successor.
        let _ = clear(&self.dir);
    }
}

// The caller holds the launch lock. An unlocked lease makes even a valid
// descriptor stale after a crash. Never connect to the recycled port.
fn discover(dir: &Path) -> Result<Option<Endpoint>> {
    let lease = lock_file(dir, "receiver.lock")?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match lease.try_lock() {
            Ok(()) => {
                clear(dir)?;
                return Ok(None);
            }
            Err(TryLockError::WouldBlock) => {}
            Err(e) => return Err(e.into()),
        }
        match fs::read(dir.join(ADDRESS)) {
            Ok(data) => {
                let ep: Endpoint = serde_json::from_slice(&data)?;
                ensure!(
                    ep.port != 0
                        && ep.pid != 0
                        && ep.token.len() == 32
                        && ep.token.bytes().all(|b| b.is_ascii_hexdigit()),
                    msg::RECEIVER_INVALID
                );
                return Ok(Some(ep));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && Instant::now() < deadline => {
                // The previous receiver is between unpublish and unlock.
                thread::sleep(POLL);
            }
            Err(e) => return Err(e).context(msg::RECEIVER_READ),
        }
    }
}

pub(super) fn running(dir: &Path) -> Result<Option<Endpoint>> {
    let _launch = launch_lock(dir)?;
    discover(dir)
}

#[cfg(windows)]
fn executable(dir: &Path) -> Result<PathBuf> {
    // Windows locks the loaded executable. Keep a stable firewall path
    // separate from the desktop binary which cargo and upgrades replace.
    let runtime = dir.join("runtime");
    fs::create_dir_all(&runtime)?;
    let target = runtime.join("LumaPort-Receiver.exe");
    let temp = runtime.join(format!("{}.tmp", settings::secret()));
    let mut src = File::open(std::env::current_exe()?)?;
    let mut dst = File::create_new(&temp)?;
    let result = (|| -> io::Result<()> {
        io::copy(&mut src, &mut dst)?;
        drop(dst);
        // The kernel may still be unmapping the previous instance after
        // its lease was released during an explicit mode change.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match fs::rename(&temp, &target) {
                Err(e)
                    if e.kind() == io::ErrorKind::PermissionDenied && Instant::now() < deadline =>
                {
                    thread::sleep(POLL)
                }
                result => return result,
            }
        }
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result.context(msg::RECEIVER_PREPARE)?;
    Ok(target)
}

#[cfg(not(windows))]
fn executable(_: &Path) -> Result<PathBuf> {
    Ok(std::env::current_exe()?)
}

pub(super) fn ensure_running(start: &Startup) -> Result<Endpoint> {
    let _launch = launch_lock(&start.dir)?;
    if let Some(ep) = discover(&start.dir)? {
        return Ok(ep);
    }
    let mut command = Command::new(executable(&start.dir)?);
    // A smoke receiver must never open the wildcard UDP timing ports.
    // CI already disables mDNS in shairplay. Only the child needs this flag.
    if std::env::var("CI").is_ok() {
        command.env("SHAIRPLAY_NO_PTP", "1");
    }
    #[cfg(windows)]
    {
        use std::os::windows::{io::AsRawHandle, process::CommandExt};
        use windows_sys::Win32::Foundation::{
            SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
        };
        // A launcher can leave its pipes inheritable. Even with Stdio::null
        // those extra handles keep PowerShell waiting for the helper to exit.
        for handle in [
            io::stdin().as_raw_handle(),
            io::stdout().as_raw_handle(),
            io::stderr().as_raw_handle(),
        ] {
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                // SAFETY: only clear the inheritance flag on our own standard
                // handles. No handle is closed or transferred here.
                unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
            }
        }
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .arg("--receiver-service")
        .current_dir(&start.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context(msg::RECEIVER_START)?;
    let result = (|| {
        let pipe = child.stdin.take().context(msg::RECEIVER_INPUT)?;
        serde_json::to_writer(pipe, start)?;
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = child.try_wait()? {
                bail!(msg::receiver_exit(status));
            }
            if start.dir.join(ADDRESS).try_exists()? {
                return discover(&start.dir)?.context(msg::RECEIVER_EXIT);
            }
            ensure!(Instant::now() < deadline, msg::RECEIVER_TIMEOUT);
            thread::sleep(POLL);
        }
    })();
    if result.is_err() {
        // Only the child we just launched, never a discovered PID.
        let _ = child.kill();
    }
    thread::spawn(move || {
        let _ = child.wait();
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_live_owner_can_advertise_a_receiver() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("lumaport-receiver-{}", settings::secret()));
        let ep = Endpoint {
            port: 49000,
            pid: std::process::id(),
            token: settings::secret(),
        };
        settings::atomic_write(&dir, ADDRESS, &serde_json::to_vec(&ep)?)?;
        assert!(running(&dir)?.is_none());
        let owner = claim(&dir)?;
        assert!(!dir.join(ADDRESS).exists());
        owner.publish(&ep)?;
        assert!(claim(&dir).is_err());
        let start = Startup {
            dir: dir.clone(),
            pin: Some("1234".into()),
            quality: QualityMode::High,
        };
        assert!(ensure_running(&start)?.token == ep.token);
        drop(owner);
        assert!(!dir.join(ADDRESS).exists());
        assert!(running(&dir)?.is_none());
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
