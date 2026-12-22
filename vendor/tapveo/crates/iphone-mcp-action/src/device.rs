// Modified by LumaPort: check input pause during drag waits.
//! `MouseIo` on top of the link client.

use anyhow::Result;
use iphone_mcp_link::Client;
use iphone_mcp_motion::MouseIo;

pub struct ClientMouse<'a>(pub &'a mut Client);

impl MouseIo for ClientMouse<'_> {
    fn set_pace(&mut self, step: u8, interval_ms: Option<u16>) -> Result<()> {
        let iv = interval_ms.map(|v| v.to_string()).unwrap_or_else(|| "auto".into());
        match self.0.command(&format!("pace {step} {iv}")) {
            Ok(_) => Ok(()),
            // Firmware < 0.2.2 has no `auto` interval: keep its interval, set the step only.
            Err(e) if interval_ms.is_none() && e.device_code() == Some("usage:") => {
                log::warn!("firmware has no `pace … auto`; setting step only");
                self.0.command(&format!("pace {step}"))?;
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }
    fn move_rel(&mut self, dx: i32, dy: i32) -> Result<()> {
        // Firmware clamps to ±10000 per command; split larger moves.
        let (mut dx, mut dy) = (dx, dy);
        while dx != 0 || dy != 0 {
            let (sx, sy) = (dx.clamp(-10_000, 10_000), dy.clamp(-10_000, 10_000));
            self.0.command(&format!("move {sx} {sy}"))?;
            dx -= sx;
            dy -= sy;
        }
        Ok(())
    }
    fn check_active(&self) -> Result<()> {
        Ok(self.0.check_motion()?)
    }
    fn home(&mut self) -> Result<()> {
        self.0.command("home")?;
        Ok(())
    }
    fn press(&mut self) -> Result<()> {
        // Buttons are only pressed through `Actions`, behind the safety gate and its permit.
        anyhow::bail!("ClientMouse cannot press: button commands go through the gated Actions API")
    }
    fn release(&mut self) -> Result<()> {
        self.0.command("release left")?;
        Ok(())
    }
}
