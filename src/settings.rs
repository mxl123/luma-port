use crate::{
    i18n::{msg, Language},
    video::Size,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// Only a successful desktop connection opts a board in. An address or a
/// provisioned key alone does not mean the user chose that board for input.
#[derive(Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Reconnect {
    Wifi,
    Usb(crate::board::UsbTarget),
}

#[derive(Deserialize, Serialize, Clone)]
pub struct Settings {
    pub mcp_key: String,
    pub pin: String,
    pub port: u16,
    pub size: Size,
    pub address: String,
    pub board_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconnect: Option<Reconnect>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub language: Language,
    #[serde(default)]
    pub quality: crate::receiver::QualityMode,
    #[serde(default)]
    pub pointer: PointerSettings,
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq)]
#[serde(default)]
pub struct PointerSettings {
    pub scroll_percent: u16,
    pub reverse: bool,
    pub guides: bool,
}

impl Default for PointerSettings {
    fn default() -> Self {
        Self {
            scroll_percent: 100,
            reverse: false,
            guides: false,
        }
    }
}

impl PointerSettings {
    pub fn scroll_factor(self) -> f32 {
        let speed = f32::from(self.scroll_percent.clamp(50, 200)) / 100.;
        if self.reverse {
            -speed
        } else {
            speed
        }
    }
}

pub fn secret() -> String {
    format!("{:032x}", rand::random::<u128>())
}

impl Settings {
    pub fn dir() -> Result<PathBuf> {
        Ok(std::env::home_dir()
            .context(msg::HOME)?
            .join(".config")
            .join("lumaport"))
    }

    /// Lock a stable file, not settings.json (atomically replaced on save).
    /// The OS releases the lock on exit, including abnormal termination.
    pub fn claim(dir: &Path) -> Result<fs::File> {
        fs::create_dir_all(dir)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("desktop.lock"))?;
        file.try_lock()?;
        Ok(file)
    }

    pub fn create(dir: &Path) -> Self {
        Self {
            mcp_key: secret(),
            pin: rand::random_range(1000..=9999).to_string(),
            port: 17861,
            size: crate::control::default_size(dir),
            address: "iphone-mcp.local:7777".into(),
            board_key: String::new(),
            reconnect: None,
            paused: false,
            language: Language::System,
            quality: Default::default(),
            pointer: Default::default(),
        }
    }

    // A second instance cannot take the lock and must never create or repair
    // settings. Read only the preference needed to display startup notices.
    pub fn saved_language(dir: &Path) -> Language {
        #[derive(Deserialize)]
        struct Preference {
            #[serde(default)]
            language: Language,
        }
        fs::read(dir.join("settings.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Preference>(&bytes).ok())
            .map(|p| p.language)
            .unwrap_or_default()
    }

    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join("settings.json");
        if !path.try_exists()? {
            let s = Self::create(dir);
            s.save(dir)?;
            return Ok(s);
        }
        let mut s: Self = serde_json::from_slice(&fs::read(path)?).context(msg::SETTINGS_READ)?;
        ensure!(
            s.mcp_key.len() == 32
                && s.mcp_key.bytes().all(|b| b.is_ascii_hexdigit())
                && s.pin.len() == 4
                && s.pin.bytes().all(|b| b.is_ascii_digit())
                && s.port > 1024
                && (100..=4096).contains(&s.size.0)
                && (s.size.0..=4096).contains(&s.size.1),
            msg::SETTINGS_INVALID
        );
        s.pointer.scroll_percent = s.pointer.scroll_percent.clamp(50, 200);
        Ok(s)
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        atomic_write(dir, "settings.json", &serde_json::to_vec_pretty(self)?)
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp/{}", self.port, self.mcp_key)
    }
}

/// Settings and motion profiles must never be visible half-written.
pub fn atomic_write(dir: &Path, filename: &str, bytes: &[u8]) -> Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.tmp", secret()));
    let mut opts = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.write(true).create_new(true).open(&tmp)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, dir.join(filename))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

/// Serialize saves and drain the queue on exit. Writing the board key and
/// configuring Wi-Fi share this ordering, including on slow disks.
pub struct Writer {
    sender: Option<std::sync::mpsc::Sender<WriteRequest>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct WriteRequest {
    settings: Settings,
    receipt: Option<std::sync::mpsc::Sender<Result<()>>>,
}

impl Writer {
    pub fn start(dir: PathBuf, report: impl Fn(anyhow::Error) + Send + 'static) -> Result<Self> {
        let (sender, receiver) = std::sync::mpsc::channel::<WriteRequest>();
        let thread = std::thread::Builder::new()
            .name("lumaport-settings".into())
            .spawn(move || {
                for request in receiver {
                    let result = request.settings.save(&dir);
                    if let Some(receipt) = request.receipt {
                        let _ = receipt.send(result);
                    } else if let Err(err) = result {
                        report(err);
                    }
                }
            })?;
        Ok(Self {
            sender: Some(sender),
            thread: Some(thread),
        })
    }

    pub fn save(&self, settings: &Settings) -> Result<()> {
        self.enqueue(settings, None)
    }

    /// Submit on the desktop thread. Wait for durability on the maintenance
    /// worker before changing the only copy of the key on the board.
    pub fn save_with_receipt(
        &self,
        settings: &Settings,
    ) -> Result<std::sync::mpsc::Receiver<Result<()>>> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.enqueue(settings, Some(tx))?;
        Ok(rx)
    }

    fn enqueue(
        &self,
        settings: &Settings,
        receipt: Option<std::sync::mpsc::Sender<Result<()>>>,
    ) -> Result<()> {
        self.sender
            .as_ref()
            .context(msg::SETTINGS_CLOSED)?
            .send(WriteRequest {
                settings: settings.clone(),
                receipt,
            })
            .map_err(|_| anyhow::anyhow!(msg::SETTINGS_STOPPED))
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::receiver::QualityMode;

    #[test]
    fn failed_replace_leaves_the_destination_untouched_and_reports_the_failure() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("luma-failed-save-{}", secret()));
        fs::create_dir_all(dir.join("settings.json"))?;
        let writer = Writer::start(dir.clone(), |_| panic!("expected receipt"))?;
        let result = writer.save_with_receipt(&Settings::create(&dir))?.recv()?;
        assert!(result.is_err());
        drop(writer);
        assert!(dir.join("settings.json").is_dir());
        assert_eq!(fs::read_dir(&dir)?.count(), 1);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn only_one_desktop_per_settings_directory_even_during_atomic_saves() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("luma-instance-{}", secret()));
        let owner = Settings::claim(&dir)?;
        assert_eq!(Settings::saved_language(&dir), Language::System);
        assert!(!dir.join("settings.json").exists());
        let mut settings = Settings::load(&dir)?;
        settings.quality = QualityMode::High;
        settings.language = Language::Chinese;
        settings.save(&dir)?;
        let conflict = Settings::claim(&dir).unwrap_err();
        assert!(matches!(
            conflict.downcast_ref(),
            Some(fs::TryLockError::WouldBlock)
        ));
        assert_eq!(Settings::saved_language(&dir), Language::Chinese);
        drop(owner);
        let next = Settings::claim(&dir)?;
        assert_eq!(Settings::load(&dir)?.mcp_key, settings.mcp_key);
        drop(next);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn upgrades_preserve_pairing_and_flush_last_selection() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("luma-settings-{}", secret()));
        fs::create_dir_all(&dir)?;
        let path = dir.join("settings.json");
        let created = Settings::create(&dir);
        let mut legacy = serde_json::to_value(&created)?;
        legacy.as_object_mut().unwrap().remove("quality");
        legacy.as_object_mut().unwrap().remove("pointer");
        legacy.as_object_mut().unwrap().remove("language");
        fs::write(&path, serde_json::to_vec(&legacy)?)?;
        let settings = Settings::load(&dir)?;
        assert_eq!(settings.language, Language::System);
        legacy["language"] = serde_json::json!("unknown");
        fs::write(&path, serde_json::to_vec(&legacy)?)?;
        assert_eq!(Settings::load(&dir)?.language, Language::System);
        legacy["language"] = serde_json::json!("en");
        fs::write(&path, serde_json::to_vec(&legacy)?)?;
        let mut settings = Settings::load(&dir)?;
        assert_eq!(settings.language, Language::English);
        assert_eq!(settings.quality, QualityMode::Auto);
        assert_eq!(settings.pointer.scroll_factor(), 1.);
        assert!(!settings.pointer.guides);
        settings.pointer.reverse = true;
        settings.pointer.guides = true;
        settings.pointer.scroll_percent = 150;
        let writer = Writer::start(dir.clone(), |msg| panic!("{msg}"))?;
        settings.quality = QualityMode::High;
        writer.save(&settings)?;
        settings.board_key = secret();
        writer.save_with_receipt(&settings)?.recv()??;
        assert_eq!(Settings::load(&dir)?.board_key, settings.board_key);
        settings.quality = QualityMode::Smooth;
        writer.save(&settings)?;
        drop(writer);
        let saved = Settings::load(&dir)?;
        assert_eq!(serde_json::to_value(&saved)?["language"], "en");
        let mut chinese = saved.clone();
        chinese.language = Language::Chinese;
        chinese.save(&dir)?;
        assert_eq!(Settings::load(&dir)?.language, Language::Chinese);
        assert_eq!(saved.quality, QualityMode::Smooth);
        assert_eq!(saved.pointer.scroll_factor(), -1.5);
        assert!(saved.pointer.guides);
        let mut out_of_range = saved.clone();
        out_of_range.pointer.scroll_percent = 250;
        out_of_range.save(&dir)?;
        assert_eq!(Settings::load(&dir)?.pointer.scroll_percent, 200);
        assert_eq!(saved.pin, created.pin);
        assert_eq!(saved.mcp_key, created.mcp_key);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o077, 0);
        }
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
