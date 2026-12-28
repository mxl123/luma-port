//! A COM number is a hint for display, never proof of a board's identity.
use super::{devices, field, identify, Client, Port};
use anyhow::{anyhow, ensure, Context, Result};
use iphone_mcp_link::LinkError;

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UsbTarget {
    pub port: String,
    mac: Option<String>,
    serial: Option<String>,
}

// Ignore empty, placeholder and Windows location-derived serials. Serial
// numbers are only a fallback for firmware that cannot report its own MAC.
fn serial_number(raw: &str) -> Option<String> {
    let s = raw.trim().to_ascii_uppercase();
    if !(4..=128).contains(&s.len())
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
        || s.bytes().all(|b| b == s.as_bytes()[0])
        || matches!(
            s.as_str(),
            "NONE" | "UNKNOWN" | "DEFAULT" | "TINYUSB" | "ESP32" | "0001"
        )
        || "1234567890ABCDEF".starts_with(&s)
        || "0123456789ABCDEF".starts_with(&s)
    {
        return None;
    }
    Some(s)
}

fn mac_address(status: &str) -> Option<String> {
    let mac = field(status, "mac")?;
    (mac.len() == 17
        && mac.bytes().enumerate().all(|(i, b)| {
            if i % 3 == 2 {
                b == b':'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        && !mac.eq_ignore_ascii_case("ff:ff:ff:ff:ff:ff")
        && mac != "00:00:00:00:00:00")
        .then(|| mac.to_ascii_lowercase())
}

type Candidate = (Port, Option<String>);

fn candidates() -> Result<Vec<Candidate>> {
    // devices() filters the supported VID/PIDs and duplicate macOS tty handles.
    Ok(devices()?
        .into_iter()
        .map(|(p, usb)| (p, usb.serial_number.as_deref().and_then(serial_number)))
        .collect())
}

fn select(ports: &[Candidate], port: &str, saved: Option<&UsbTarget>) -> Result<UsbTarget> {
    let mut matching = ports.iter().filter(|(p, serial)| {
        if p.bootloader {
            return false;
        }
        match saved {
            None => port.is_empty() || p.name == port,
            Some(t) => match &t.serial {
                Some(id) => serial.as_ref() == Some(id),
                None => t.mac.is_some(),
            },
        }
    });
    let (p, serial) = matching
        .next()
        .context("未发现运行 Tapveo 固件的 ESP32，请检查 USB 数据线和固件")?;
    ensure!(matching.next().is_none(), "发现多块控制板，请手动选定串口");
    // A manually selected board may share a factory placeholder with a peer.
    let unique = serial.as_ref().filter(|id| {
        !ports
            .iter()
            .any(|(other, s)| !other.bootloader && other != p && s.as_ref() == Some(id))
    });
    Ok(UsbTarget {
        port: p.name.clone(),
        serial: unique.cloned(),
        mac: None,
    })
}

fn verify(
    client: &mut Client,
    mut target: UsbTarget,
    saved: Option<&UsbTarget>,
) -> Result<Option<UsbTarget>> {
    identify(client).map_err(|_| anyhow!("无法识别此固件，请检查数据线，关闭占用串口的程序。"))?;
    target.mac = match client.command("wifi status") {
        Ok(status) => mac_address(&status),
        // A legacy board may not implement this read-only command.
        Err(LinkError::Device { .. }) => None,
        Err(_) => return Err(anyhow!("读取 Wi-Fi 状态失败")),
    };
    if let Some(t) = saved {
        let same = if t.mac.is_some() {
            target.mac == t.mac
        } else {
            t.serial.is_some() && target.serial == t.serial
        };
        ensure!(same, "设备已变更。请刷新串口并确认目标设备");
    }
    Ok((target.mac.is_some() || target.serial.is_some()).then_some(target))
}

pub fn open_usb(port: &str, saved: Option<&UsbTarget>) -> Result<(Client, Option<UsbTarget>)> {
    let target = select(&candidates()?, port, saved)?;
    let mut client = Client::serial(Some(target.port.clone()));
    let identity = verify(&mut client, target, saved)?;
    // The USB descriptor is separate from the open handle. Recheck it if it
    // is our only proof of identity, to catch unplug/replug during startup.
    if let Some(t) = identity
        .as_ref()
        .filter(|t| t.mac.is_none() || saved.is_some_and(|old| old.mac.is_none()))
    {
        let current = select(&candidates()?, "", Some(t))?;
        ensure!(
            current.port == t.port,
            "设备已变更。请刷新串口并确认目标设备"
        );
    }
    Ok((client, identity))
}

#[cfg(test)]
mod tests {
    use super::*;
    use iphone_mcp_link::mock::MockTransport;

    const OK: &str = "ok state=disabled mac=AA:BB:CC:01:02:03";

    fn board(name: &str, serial: &str) -> Candidate {
        (
            Port {
                name: name.into(),
                bootloader: false,
            },
            serial_number(serial),
        )
    }

    fn mock(wifi: &'static str) -> Client {
        let mut steps = Some(
            [
                ("ping", "ok pong"),
                ("ver", "ok fw=iphone-mcp ver=0.4.1"),
                ("wifi status", wifi),
                ("status", "ok route=ble"),
            ]
            .into_iter(),
        );
        Client::new(move || {
            let mut steps = steps.take().unwrap();
            Ok(Box::new(MockTransport::new(move |line| {
                let (expected, response) = steps.next().unwrap();
                assert_eq!(expected, line);
                vec![response.to_owned()]
            })))
        })
    }

    #[test]
    fn mac_follows_a_new_port_but_cannot_fall_back_to_serial() -> Result<()> {
        let t = select(&[board("COM7", "usb-42")], "COM7", None)?;
        let saved = verify(&mut mock(OK), t, None)?.unwrap();
        let ports = [board("COM7", "usb-43"), board("COM9", "USB-42")];
        let target = select(&ports, "COM7", Some(&saved))?;
        assert_eq!(target.port, "COM9");
        for response in ["ok mac=aa:bb:cc:01:02:04", "ok", "err unsupported"] {
            assert!(verify(&mut mock(response), target.clone(), Some(&saved)).is_err());
        }
        let mut client = mock("ok mac=aa:bb:cc:01:02:03");
        let updated = verify(&mut client, target, Some(&saved))?.unwrap();
        assert_eq!(updated.port, "COM9");
        assert_eq!(client.status()?.route(), "ble");
        Ok(())
    }

    #[test]
    fn wrong_firmware_or_failed_probe_does_not_publish_or_echo_replies() -> Result<()> {
        for response in ["ok fw=other ver=private-value", "err private-value"] {
            let mut client = Client::new(move || {
                Ok(Box::new(MockTransport::new(move |line| {
                    vec![match line {
                        "ping" => "ok pong".to_owned(),
                        "ver" => response.to_owned(),
                        _ => panic!("unexpected probe"),
                    }]
                })))
            });
            let t = select(&[board("COM7", "usb-42")], "COM7", None)?;
            let e = verify(&mut client, t, None).err().unwrap();
            assert!(!format!("{e:#}").contains("private-value"));
        }
        Ok(())
    }

    #[test]
    fn reject_rom_ambiguous_and_reassigned_ports() -> Result<()> {
        let mut rom = board("COM2", "usb-42");
        rom.0.bootloader = true;
        assert!(select(&[rom], "COM2", None).is_err());
        let a = board("COM7", "usb-42");
        let b = board("COM8", "usb-42");
        let saved = select(std::slice::from_ref(&a), "COM7", None)?;
        assert!(select(&[board("COM7", "usb-43")], "", Some(&saved)).is_err());
        let ports = [a, b];
        assert!(select(&ports, "", Some(&saved)).is_err());
        assert!(select(&ports, "COM7", None)?.serial.is_none());
        let mac_only = verify(&mut mock(OK), select(&ports, "COM7", None)?, None)?.unwrap();
        assert!(select(&ports, "COM7", Some(&mac_only)).is_err());
        Ok(())
    }

    #[test]
    fn legacy_firmware_needs_a_unique_serial_for_reconnect() -> Result<()> {
        for raw in [" ", "000000", "123456", "5&4567&0&2", "unknown"] {
            assert!(serial_number(raw).is_none());
        }
        for status in ["mac=bad", "mac=00:00:00:00:00:00", "mac=FF:FF:FF:FF:FF:FF"] {
            assert!(mac_address(status).is_none());
        }
        let manual = select(&[board("COM5", "")], "COM5", None)?;
        assert!(verify(&mut mock("err unknown"), manual.clone(), None)?.is_none());
        assert!(select(&[board("COM5", "")], "", Some(&manual)).is_err());
        let old = select(&[board("COM5", "ser-123")], "COM5", None)?;
        let saved = verify(&mut mock("err unknown"), old, None)?.unwrap();
        let current = select(&[board("COM9", "ser-123")], "", Some(&saved))?;
        assert!(verify(&mut mock("ok"), current, Some(&saved))?.is_some());
        Ok(())
    }
}
