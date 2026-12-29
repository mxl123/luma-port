//! USB maintenance for Tapveo boards. All operations block and must run off
//! the UI thread while the regular HID session has released its serial port.

mod flash;
mod usb;
pub use flash::{flash, FIRMWARE_VERSION};
pub use usb::{open_usb, UsbTarget};

use crate::i18n::msg;
use anyhow::{bail, ensure, Context, Result};
use iphone_mcp_link::{
    discover::{FW_PID, FW_VID},
    Client,
};
use serialport::{SerialPortType, UsbPortInfo};
use std::{
    net::Ipv4Addr,
    thread::sleep,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Port {
    pub name: String,
    pub bootloader: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Info {
    pub version: String,
    pub wifi: String,
    pub ip: Option<String>,
    pub tcp: String,
}

fn devices() -> Result<Vec<(Port, UsbPortInfo)>> {
    let mut devices = Vec::new();
    for p in serialport::available_ports().context(msg::PORT_LIST)? {
        // On macOS tty.* and cu.* are two handles for the same device.
        if cfg!(target_os = "macos") && p.port_name.starts_with("/dev/tty.") {
            continue;
        }
        let SerialPortType::UsbPort(usb) = p.port_type else {
            continue;
        };
        let bootloader = match (usb.vid, usb.pid) {
            (FW_VID, FW_PID) => false,
            (0x303a, 0x1001) => true,
            _ => continue,
        };
        devices.push((
            Port {
                name: p.port_name,
                bootloader,
            },
            usb,
        ));
    }
    devices.sort_by(|(a, _), (b, _)| (a.bootloader, &a.name).cmp(&(b.bootloader, &b.name)));
    Ok(devices)
}

pub fn ports() -> Result<Vec<Port>> {
    Ok(devices()?.into_iter().map(|(port, _)| port).collect())
}

fn serial(port: &str) -> Result<Client> {
    ensure!(
        ports()?.iter().any(|p| p.name == port && !p.bootloader),
        msg::TAPVEO_SERIAL
    );
    Ok(Client::serial(Some(port.to_owned())))
}

fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split_ascii_whitespace().find_map(|part| {
        let (name, value) = part.split_once('=')?;
        (name == key).then_some(value)
    })
}

fn identify(client: &mut Client) -> Result<String> {
    let pong = client
        .command("ping")
        .map_err(|_| anyhow::anyhow!(msg::NO_REPLY))?;
    ensure!(pong == "pong", msg::HANDSHAKE);
    let identity = client.version().context(msg::VERSION_READ)?;
    ensure!(
        field(&identity, "fw") == Some("iphone-mcp"),
        msg::UNKNOWN_FIRMWARE
    );
    let version = field(&identity, "ver").context(msg::VERSION_MISSING)?;
    ensure!(!version.is_empty(), msg::VERSION_MISSING);
    Ok(version.to_owned())
}

fn parse_wifi(version: &str, status: &str) -> Result<Info> {
    let wifi = field(status, "state").context(msg::WIFI_MISSING)?;
    let tcp = field(status, "tcp").context(msg::TCP_MISSING)?;
    let ip = field(status, "ip")
        .and_then(|s| s.parse::<Ipv4Addr>().ok())
        .filter(|ip| {
            wifi == "connected"
                && !ip.is_unspecified()
                && !ip.is_loopback()
                && !ip.is_multicast()
                && !ip.is_broadcast()
        })
        .map(|ip| ip.to_string());
    Ok(Info {
        version: version.into(),
        wifi: wifi.into(),
        ip,
        tcp: tcp.into(),
    })
}

pub fn inspect(port: &str) -> Result<Info> {
    let mut client = serial(port)?;
    let version = identify(&mut client)?;
    parse_wifi(
        &version,
        &client.command("wifi status").context(msg::WIFI_READ)?,
    )
}

fn validate(ssid: &str, password: &str, token: &str) -> Result<()> {
    for (name, value, limit) in [
        (msg::NETWORK_NAME, ssid, 32),
        (msg::PASSWORD, password, 64),
        (msg::CONTROL_KEY, token, 128),
    ] {
        ensure!(value.len() <= limit, msg::field_limit(&name, limit));
        ensure!(
            !value.chars().any(char::is_control),
            msg::control_characters(&name)
        );
    }
    ensure!(!ssid.is_empty(), msg::ENTER_NETWORK);
    ensure!(!token.trim().is_empty(), msg::EMPTY_KEY);
    Ok(())
}

pub fn configure_wifi(port: &str, ssid: &str, password: &str, token: &str) -> Result<Info> {
    validate(ssid, password, token)?;
    configure(
        &mut serial(port)?,
        ssid,
        password,
        token,
        Duration::from_secs(32),
    )
}

fn configure(
    client: &mut Client,
    ssid: &str,
    password: &str,
    token: &str,
    timeout: Duration,
) -> Result<Info> {
    let version = identify(client)?;
    // Verify support before the first persistent write. Never show echoed
    // command text or untrusted error details from credential writes.
    let status = client.command("wifi status").context(msg::WIFI_CONFIG)?;
    ensure!(
        field(&status, "config_pending").is_some(),
        msg::UPDATE_FIRST
    );
    for (key, value, label) in [
        ("ssid", ssid, msg::NETWORK_NAME),
        ("pass", password, msg::PASSWORD),
        ("token", token, msg::CONTROL_KEY),
    ] {
        client
            .command(&format!("wifi {key} {value}"))
            .map_err(|_| anyhow::anyhow!(msg::field_failed(&label)))?;
    }
    client.command("wifi on").context(msg::WIFI_ENABLE)?;
    client.command("wifi reconnect").context(msg::WIFI_RETRY)?;

    // The firmware defers the restart by 200 ms. Never report the previous
    // IP or an acknowledgement as a successful connection.
    let deadline = Instant::now() + timeout;
    loop {
        sleep(Duration::from_millis(400));
        let status = client.command("wifi status").context(msg::WIFI_CHECK)?;
        let info = parse_wifi(&version, &status)?;
        if info.ip.is_some()
            && matches!(info.tcp.as_str(), "listening" | "client" | "authenticating")
            && field(&status, "config_pending") == Some("0")
            && field(&status, "token") == Some("set")
        {
            return Ok(info);
        }
        if Instant::now() >= deadline {
            let reason = field(&status, "last_disc_reason").unwrap_or("-");
            bail!(msg::wifi_pending(&info.wifi, &info.tcp, reason));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iphone_mcp_link::mock::MockTransport;

    fn scripted(steps: Vec<(&'static str, &'static str)>) -> Client {
        let mut steps = Some(steps.into_iter());
        Client::new(move || {
            let mut steps = steps.take().unwrap();
            Ok(Box::new(MockTransport::new(move |line| {
                let (expect, response) = steps.next().unwrap();
                assert_eq!(line, expect);
                vec!["# event".into(), response.into()]
            })))
        })
    }

    #[test]
    fn validates_all_fields_before_serial_io() {
        assert!(validate("网络 1", "", "key").is_ok());
        assert!(validate(&"网".repeat(11), "", "key").is_err());
        assert!(validate("a", "pw\nwifi clear", "key").is_err());
        assert!(validate("a", "pw", "k\0ey").is_err());
        assert!(validate("a", &"p".repeat(65), "key").is_err());
        assert!(validate("a", "", &"k".repeat(129)).is_err());
        assert!(validate("a", "", " ").is_err());
    }

    const PING: (&str, &str) = ("ping", "ok pong");
    const VER: (&str, &str) = ("ver", "ok fw=iphone-mcp ver=0.4.1 name=iphone-mcp-test");
    const INITIAL: (&str, &str) = ("wifi status", "ok state=disabled tcp=off config_pending=0");
    const SENT: &str = "ok (reboot or 'wifi reconnect' to apply)";
    const UP: &str = "ok state=connected ip=192.168.1.5 tcp=listening token=set config_pending=0";

    #[test]
    fn preserves_spaces_and_waits_for_pending_changes() {
        let mut client = scripted(vec![
            PING,
            VER,
            INITIAL,
            ("wifi ssid  Home 网络 ", SENT),
            ("wifi pass  pass ", SENT),
            ("wifi token token", SENT),
            ("wifi on", "ok"),
            ("wifi reconnect", "ok"),
            (
                "wifi status",
                "ok state=connected ip=192.168.1.3 tcp=listening token=set config_pending=1",
            ),
            ("wifi status", UP),
        ]);
        let info = configure(
            &mut client,
            " Home 网络 ",
            " pass ",
            "token",
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(info.ip.as_deref(), Some("192.168.1.5"));
        assert_eq!(info.version, "0.4.1");
    }

    #[test]
    fn refuses_incompatible_firmware_before_any_mutation() {
        let mut client = scripted(vec![PING, ("ver", "ok fw=other ver=0.4.1")]);
        assert!(configure(&mut client, "net", "pass", "token", Duration::ZERO).is_err());
    }

    #[test]
    fn fails_closed_without_echoing_secrets() {
        let mut client = scripted(vec![
            PING,
            VER,
            INITIAL,
            ("wifi ssid net", SENT),
            ("wifi pass secret", "err credentials_write_failed secret"),
        ]);
        let err = configure(&mut client, "net", "secret", "token", Duration::ZERO).unwrap_err();
        assert!(!format!("{err:#}").contains("secret"));
        let message = crate::i18n::msg::from_error(&err);
        let english = message.text(crate::i18n::Language::English);
        assert!(english.contains("Password"), "{english}");
        assert!(!english.contains("secret"));
        assert!(message
            .text(crate::i18n::Language::Chinese)
            .contains("密码"));
    }

    #[test]
    fn no_stale_or_malformed_addresses() {
        for status in [
            "state=connecting ip=1.2.3.4 tcp=off",
            "state=connected ip=localhost tcp=listening",
            "state=connected ip=127.0.0.1 tcp=listening",
            "state=connected ip=0.0.0.0 tcp=listening",
        ] {
            assert!(parse_wifi("0.4.1", status).unwrap().ip.is_none());
        }
    }
}
