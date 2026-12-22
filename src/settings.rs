use crate::video::Size;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Deserialize, Serialize, Clone)]
pub struct Settings {
    pub mcp_key: String,
    pub pin: String,
    pub port: u16,
    pub size: Size,
    pub address: String,
    pub board_key: String,
}

pub fn secret() -> String {
    format!("{:032x}", rand::random::<u128>())
}

impl Settings {
    pub fn dir() -> PathBuf {
        std::env::home_dir()
            .expect("user profile")
            .join(".config")
            .join("lumaport")
    }

    pub fn create(dir: &Path) -> Self {
        Self {
            mcp_key: secret(),
            pin: rand::random_range(1000..=9999).to_string(),
            port: 17861,
            size: crate::control::default_size(dir),
            address: "iphone-mcp.local:7777".into(),
            board_key: String::new(),
        }
    }

    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join("settings.json");
        if !path.try_exists()? {
            let s = Self::create(dir);
            s.save(dir)?;
            return Ok(s);
        }
        let s: Self = serde_json::from_slice(&fs::read(path)?).context("无法读取 settings.json")?;
        ensure!(
            s.mcp_key.len() == 32
                && s.mcp_key.bytes().all(|b| b.is_ascii_hexdigit())
                && s.port > 1024
                && (100..=4096).contains(&s.size.0)
                && (s.size.0..=4096).contains(&s.size.1),
            "settings.json 配置错误"
        );
        Ok(s)
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        fs::create_dir_all(dir)?;
        let tmp = dir.join(format!(".{}.tmp", secret()));
        let mut opts = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.write(true).create_new(true).open(&tmp)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(tmp, dir.join("settings.json"))?;
        Ok(())
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp/{}", self.port, self.mcp_key)
    }
}
