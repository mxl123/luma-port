// Modified by LumaPort: discover macOS callout ports.
//! Find the firmware's serial port via Windows COM ports or Linux sysfs.
//!
//! The running firmware enumerates as USB `2886:0056` (Seeed XIAO ESP32-S3, TinyUSB composite
//! HID + CDC). `303a:1001` is the ROM download mode (flashing), not the app.

use std::fs;
use std::path::{Path, PathBuf};

pub const FW_VID: u16 = 0x2886;
pub const FW_PID: u16 = 0x0056;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortInfo {
    pub path: String,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    pub product: Option<String>,
}

impl PortInfo {
    pub fn is_firmware(&self) -> bool {
        self.vid == Some(FW_VID) && self.pid == Some(FW_PID)
    }
}

fn read_hex(p: &Path) -> Option<u16> {
    u16::from_str_radix(fs::read_to_string(p).ok()?.trim(), 16).ok()
}

/// Walk up from `/sys/class/tty/<name>/device` to the USB device dir that has `idVendor`.
fn usb_ids(sys_tty: &Path) -> (Option<u16>, Option<u16>, Option<String>) {
    let Ok(mut dir) = fs::canonicalize(sys_tty.join("device")) else { return (None, None, None) };
    for _ in 0..6 {
        let v = dir.join("idVendor");
        if v.exists() {
            let product = fs::read_to_string(dir.join("product")).ok().map(|s| s.trim().to_string());
            return (read_hex(&v), read_hex(&dir.join("idProduct")), product);
        }
        if !dir.pop() {
            break;
        }
    }
    (None, None, None)
}

/// List USB serial ports (`ttyACM*`, `ttyUSB*`) under a sysfs root (normally `/sys/class/tty`).
pub fn list_ports_in(sys_class_tty: &Path) -> Vec<PortInfo> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(sys_class_tty) else { return out };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("ttyACM") || name.starts_with("ttyUSB")) {
            continue;
        }
        let (vid, pid, product) = usb_ids(&e.path());
        out.push(PortInfo { path: format!("/dev/{name}"), vid, pid, product });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

#[cfg(any(windows, target_os = "macos"))]
pub fn list_ports() -> Vec<PortInfo> {
    let mut ports: Vec<_> = serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|port| {
            #[cfg(target_os = "macos")]
            if !port.port_name.starts_with("/dev/cu.") { return None; }
            let serialport::SerialPortType::UsbPort(usb) = port.port_type else { return None };
            Some(PortInfo {
                path: port.port_name,
                vid: Some(usb.vid),
                pid: Some(usb.pid),
                product: usb.product,
            })
        })
        .collect();
    ports.sort_by(|a, b| a.path.cmp(&b.path));
    ports
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn list_ports() -> Vec<PortInfo> {
    list_ports_in(Path::new("/sys/class/tty"))
}

/// Port to use: `$IPHONE_MCP_PORT` if set, else the first `2886:0056` port.
pub fn find_firmware_port() -> Option<String> {
    if let Some(p) = crate::env_var("IPHONE_MCP_PORT") {
        return Some(p);
    }
    list_ports().into_iter().find(|p| p.is_firmware()).map(|p| p.path)
}

/// Helper for tests: build a fake sysfs tree.
#[doc(hidden)]
pub fn fake_sysfs(root: &Path, name: &str, vid: &str, pid: &str) -> PathBuf {
    let tty = root.join("class").join(name);
    fs::create_dir_all(&tty).unwrap();
    #[cfg(unix)]
    let usbdev = {
        let usbdev = root.join("devices").join(format!("usb-{name}"));
        let intf = usbdev.join("1-1:1.0");
        fs::create_dir_all(&intf).unwrap();
        std::os::unix::fs::symlink(&intf, tty.join("device")).unwrap();
        usbdev
    };
    // No symlink privileges or Unix device names needed on Windows.
    #[cfg(not(unix))]
    let usbdev = {
        fs::create_dir_all(tty.join("device")).unwrap();
        tty
    };
    fs::write(usbdev.join("idVendor"), format!("{vid}\n")).unwrap();
    fs::write(usbdev.join("idProduct"), format!("{pid}\n")).unwrap();
    root.join("class")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_firmware_by_usb_id() {
        // Not /tmp: keep scratch files inside the cargo target dir.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp").join(format!("sysfs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fake_sysfs(&root, "ttyACM0", "303a", "1001");
        let class = fake_sysfs(&root, "ttyACM1", "2886", "0056");
        fs::create_dir_all(class.join("tty0")).unwrap(); // ignored (not ACM/USB)
        let ports = list_ports_in(&class);
        assert_eq!(ports.len(), 2);
        let fw: Vec<_> = ports.iter().filter(|p| p.is_firmware()).collect();
        assert_eq!(fw.len(), 1);
        assert_eq!(fw[0].path, "/dev/ttyACM1");
        let _ = fs::remove_dir_all(&root);
    }
}
