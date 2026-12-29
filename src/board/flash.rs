//! Offline Tapveo installation. Only the bundled image, never a downloaded
//! URL or arbitrary serial device, can be supplied to the flasher.

use super::{devices, field, identify, ports, serial, Port};
use crate::i18n::{msg, Message};
use anyhow::{ensure, Context, Result};
use espflash::{
    connection::{Connection, ResetAfterOperation, ResetBeforeOperation},
    flasher::Flasher,
    image_format::Segment,
    target::{Chip, ProgressCallbacks},
};
use serialport::UsbPortInfo;
use sha2::{Digest, Sha256};
use std::{
    thread::sleep,
    time::{Duration, Instant},
};

pub const FIRMWARE_VERSION: &str = "0.4.1";
const IMAGE: &[u8] = include_bytes!("../../firmware/tapveo-xiao-esp32s3-v0.4.1.bin");
const DIGEST: &str = "e47f1e6d70207537fd312b21a0d06bb24deeddd0d8498f45fdd8902bb41258f9";

// The release ships as one merged binary. Its NVS (pairing, Wi-Fi) region
// contains erased padding. Keep that sector range untouched on upgrades.
fn segments() -> Result<[Segment<'static>; 2]> {
    ensure!(
        format!("{:x}", Sha256::digest(IMAGE)) == DIGEST,
        msg::DAMAGED_FIRMWARE
    );
    Ok([
        Segment::new(0, &IMAGE[..0x9000]),
        Segment::new(0xe000, &IMAGE[0xe000..]),
    ])
}

fn single_port(list: &[Port]) -> Result<&Port> {
    ensure!(!list.is_empty(), msg::XIAO_REQUIRED);
    ensure!(list.len() == 1, msg::ONE_BOARD);
    Ok(&list[0])
}

fn wait_for_port(bootloader: bool) -> Result<Option<Port>> {
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        sleep(Duration::from_millis(250));
        let list = ports()?;
        if list.is_empty() {
            continue;
        }
        let port = single_port(&list)?;
        if port.bootloader == bootloader {
            // VID/PID can appear before the driver is ready to open the handle.
            sleep(Duration::from_millis(600));
            return Ok(Some(port.clone()));
        }
    }
    Ok(None)
}

fn enter_rom(name: &str) -> Result<(Port, Option<String>)> {
    let ports = ports()?;
    let current = single_port(&ports)?;
    ensure!(current.name == name, msg::DEVICE_CHANGED);
    if current.bootloader {
        return Ok((current.clone(), None));
    }
    // Bind the newly enumerated ROM port to the sender of the response,
    // even if the host gives it a different COM number.
    let mut client = serial(name)?;
    identify(&mut client)?;
    let status = client.command("wifi status")?;
    let mac = field(&status, "mac")
        .filter(|s| s.len() == 17)
        .context(msg::ENTER_ROM)?;
    drop(client);
    {
        let mut port = serialport::new(name, 1200).open().context(msg::PORT_OPEN)?;
        port.write_request_to_send(true)?;
        port.write_data_terminal_ready(true)?;
        // TinyUSB may disappear immediately on the falling edge.
        let _ = port.write_data_terminal_ready(false);
    }
    Ok((
        wait_for_port(true)?.context(msg::ENTER_ROM)?,
        Some(mac.to_owned()),
    ))
}

fn connect_rom(name: &str, usb: UsbPortInfo, expected_mac: Option<&str>) -> Result<Flasher> {
    let port = serialport::new(name, 115_200)
        .timeout(Duration::from_secs(3))
        .open_native()
        .context(msg::ROM_OPEN)?;
    let connection = Connection::new(
        port,
        usb,
        ResetAfterOperation::HardReset,
        ResetBeforeOperation::UsbReset,
        115_200,
    );
    // Use the standard compressed stub and verify every segment on the chip.
    let mut flasher = Flasher::connect(connection, true, true, false, Some(Chip::Esp32s3), None)
        .context(msg::ROM_LINK)?;
    ensure!(!flasher.secure_download_mode(), msg::SECURE_MODE);
    let security = flasher.security_info().context(msg::SECURITY_CHECK)?;
    ensure!(
        security.flags & 1 == 0 && security.flash_crypt_cnt.count_ones().is_multiple_of(2),
        msg::SECURE_BOOT
    );
    let info = flasher.device_info().context(msg::DEVICE_INFO)?;
    ensure!(info.flash_size.size() >= 8 * 1024 * 1024, msg::FLASH_SMALL);
    if let Some(expected) = expected_mac {
        ensure!(
            info.mac_address
                .as_deref()
                .is_some_and(|mac| mac.eq_ignore_ascii_case(expected)),
            msg::PORT_CHANGED
        );
    }
    Ok(flasher)
}

// The progress API reports compressed chunks separately for each segment.
// Keep the last 5% for the second on-device verification and boot check.
struct Progress<'a> {
    send: &'a dyn Fn(u8),
    base: usize,
    range: usize,
    chunks: usize,
}

impl ProgressCallbacks for Progress<'_> {
    fn init(&mut self, addr: u32, total: usize) {
        (self.base, self.range) = if addr == 0 { (5, 3) } else { (8, 87) };
        self.chunks = total.max(1);
        self.update(0);
    }
    fn update(&mut self, current: usize) {
        (self.send)((self.base + self.range * current / self.chunks) as u8);
    }
    fn verifying(&mut self) {}
    fn finish(&mut self, _: bool) {}
}

pub fn flash(port: &str, progress: impl Fn(u8) + Send + 'static) -> Result<Message> {
    let segments = segments()?;
    progress(1);
    let (rom, expected_mac) = enter_rom(port)?;
    let usb = devices()?
        .into_iter()
        .find(|(p, _)| *p == rom)
        .context(msg::ENTER_ROM)?
        .1;
    progress(3);
    let mut flasher = connect_rom(&rom.name, usb, expected_mac.as_deref())?;
    let mut callback = Progress {
        send: &progress,
        base: 0,
        range: 0,
        chunks: 1,
    };
    flasher
        .write_bins_to_flash(&segments, &mut callback)
        .context(msg::FLASH_FAILED)?;
    drop(flasher);
    progress(97);
    let running = wait_for_port(false)?.context(msg::NO_FIRMWARE_PORT)?;
    let version = identify(&mut serial(&running.name)?).context(msg::FLASH_HANDSHAKE)?;
    ensure!(version == FIRMWARE_VERSION, msg::version_mismatch(&version));
    progress(100);
    Ok(msg::flashed(&version, &running.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_partition_table_and_preserved_nvs_agree() {
        let [first, second] = segments().unwrap();
        assert_eq!(IMAGE[0], 0xe9);
        assert_eq!(IMAGE[12], 9); // ESP32-S3 boot image
        assert_eq!(&IMAGE[0x8000..0x8004], &[0xaa, 0x50, 1, 2]);
        assert_eq!(&IMAGE[0x800c..0x8010], b"nvs\0");
        let start = u32::from_le_bytes(IMAGE[0x8004..0x8008].try_into().unwrap());
        let len = u32::from_le_bytes(IMAGE[0x8008..0x800c].try_into().unwrap());
        assert_eq!(first.addr, 0);
        assert_eq!(first.data.len(), start as usize);
        assert_eq!(second.addr, start + len);
        assert_eq!(second.addr as usize + second.data.len(), IMAGE.len());
        assert!(IMAGE[start as usize..second.addr as usize]
            .iter()
            .all(|&b| b == 0xff));
    }

    #[test]
    fn ambiguous_selection_aborts() {
        let app = Port {
            name: "app".into(),
            bootloader: false,
        };
        let rom = Port {
            name: "rom".into(),
            bootloader: true,
        };
        assert!(single_port(&[]).is_err());
        assert!(single_port(&[app, rom]).is_err());
    }

    #[test]
    fn progress_never_reports_success_before_reboot() {
        let mut callback = Progress {
            send: &|n| assert!(n < 100),
            base: 0,
            range: 0,
            chunks: 1,
        };
        for addr in [0, 0xe000] {
            callback.init(addr, 11);
            for i in 0..=11 {
                callback.update(i);
            }
            callback.verifying();
            callback.finish(false);
        }
    }
}
