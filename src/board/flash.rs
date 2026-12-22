//! Offline Tapveo installation. Only the bundled image, never a downloaded
//! URL or arbitrary serial device, can be supplied to the flasher.

use super::{devices, field, identify, ports, serial, Port};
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
const ENTER_ROM: &str = "未进入下载模式。按住 BOOT，按一下 RESET，松开 BOOT 后刷新串口并重试";

// The release ships as one merged binary. Its NVS (pairing, Wi-Fi) region
// contains erased padding. Keep that sector range untouched on upgrades.
fn segments() -> Result<[Segment<'static>; 2]> {
    ensure!(
        format!("{:x}", Sha256::digest(IMAGE)) == DIGEST,
        "内置固件校验失败，未写入设备。请重新安装 LumaPort"
    );
    Ok([
        Segment::new(0, &IMAGE[..0x9000]),
        Segment::new(0xe000, &IMAGE[0xe000..]),
    ])
}

fn single_port(list: &[Port]) -> Result<&Port> {
    ensure!(!list.is_empty(), "请连接 XIAO ESP32-S3 并刷新串口");
    ensure!(
        list.len() == 1,
        "检测到多个 ESP 设备。请只连接需要更新的 XIAO ESP32-S3"
    );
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
    ensure!(current.name == name, "设备已变更。请刷新串口并确认目标设备");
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
        .context(ENTER_ROM)?;
    drop(client);
    {
        let mut port = serialport::new(name, 1200)
            .open()
            .context("无法打开串口，请关闭其他控制程序")?;
        port.write_request_to_send(true)?;
        port.write_data_terminal_ready(true)?;
        // TinyUSB may disappear immediately on the falling edge.
        let _ = port.write_data_terminal_ready(false);
    }
    Ok((
        wait_for_port(true)?.context(ENTER_ROM)?,
        Some(mac.to_owned()),
    ))
}

fn connect_rom(name: &str, usb: UsbPortInfo, expected_mac: Option<&str>) -> Result<Flasher> {
    let port = serialport::new(name, 115_200)
        .timeout(Duration::from_secs(3))
        .open_native()
        .context("无法打开下载端口，请关闭串口监视器并重新进入下载模式")?;
    let connection = Connection::new(
        port,
        usb,
        ResetAfterOperation::HardReset,
        ResetBeforeOperation::UsbReset,
        115_200,
    );
    // Use the standard compressed stub and verify every segment on the chip.
    let mut flasher = Flasher::connect(connection, true, true, false, Some(Chip::Esp32s3), None)
        .map_err(|e| anyhow::anyhow!("无法连接 ESP32-S3 下载端口。{e}"))?;
    ensure!(
        !flasher.secure_download_mode(),
        "设备处于安全下载模式，未写入设备"
    );
    let security = flasher
        .security_info()
        .context("无法确认设备安全状态，已停止更新")?;
    ensure!(
        security.flags & 1 == 0 && security.flash_crypt_cnt.count_ones().is_multiple_of(2),
        "设备启用了安全启动或闪存加密，已停止更新"
    );
    let info = flasher.device_info().context("读取设备信息失败")?;
    ensure!(
        info.flash_size.size() >= 8 * 1024 * 1024,
        "闪存容量不足 8 MiB，已停止更新"
    );
    if let Some(expected) = expected_mac {
        ensure!(
            info.mac_address
                .as_deref()
                .is_some_and(|mac| mac.eq_ignore_ascii_case(expected)),
            "下载端口与原设备不匹配，未写入设备"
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

pub fn flash(port: &str, progress: impl Fn(u8) + Send + 'static) -> Result<String> {
    let segments = segments()?;
    progress(1);
    let (rom, expected_mac) = enter_rom(port)?;
    let usb = devices()?
        .into_iter()
        .find(|(p, _)| *p == rom)
        .context(ENTER_ROM)?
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
        .map_err(|e| {
            anyhow::anyhow!("更新未完成。请按住 BOOT 并按 RESET，松开 BOOT 后重试。{e}")
        })?;
    drop(flasher);
    progress(97);
    let running = wait_for_port(false)?
        .context("写入校验通过，但未看到固件串口。按 RESET 后刷新并读取版本")?;
    let version = identify(&mut serial(&running.name)?)
        .context("写入校验通过，但固件握手失败。按 RESET 后重新读取版本")?;
    ensure!(
        version == FIRMWARE_VERSION,
        "写入校验通过，但设备报告的版本为 {version}。请检查启动分区"
    );
    progress(100);
    Ok(format!("已更新并验证 Tapveo {version} · {}", running.name))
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
