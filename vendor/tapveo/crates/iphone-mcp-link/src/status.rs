//! Typed view of the firmware `status` reply (`key=value` pairs, see docs/protocol.md).

use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub fields: BTreeMap<String, String>,
}

impl Status {
    /// Parse `route=ble target=auto ble=secured …` (the text after `ok `).
    pub fn parse(text: &str) -> Self {
        let fields = text
            .split_whitespace()
            .filter_map(|kv| kv.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
            .collect();
        Self { fields }
    }
    pub fn get(&self, k: &str) -> Option<&str> {
        self.fields.get(k).map(String::as_str)
    }
    /// `ble` / `usb` / `none`.
    pub fn route(&self) -> &str {
        self.get("route").unwrap_or("none")
    }
    pub fn has_route(&self) -> bool {
        matches!(self.route(), "ble" | "usb")
    }
    pub fn ble_secured(&self) -> bool {
        self.get("ble") == Some("secured")
    }
    /// BLE connection interval in ms, if connected.
    pub fn ble_interval_ms(&self) -> Option<f64> {
        self.get("ble_interval_ms")?.parse().ok()
    }
    /// Numeric value of a field such as `kpace=auto(30ms)` → 30, `interval_ms=auto(15)` → 15.
    pub fn number(&self, k: &str) -> Option<f64> {
        let v = self.get(k)?;
        let digits: String = v
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        digits.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_real_status_line() {
        let s = Status::parse("route=ble target=auto ble=secured usb=mounted cdc=open pc_seen=1 usb_out=blocked_pc step=10 interval_ms=8 kpace=auto(30ms) ble_interval_ms=15.00 latency=0 timeout_ms=4000 mtu=256 ble_sent=0 ble_dropped=0");
        assert_eq!(s.route(), "ble");
        assert!(s.has_route() && s.ble_secured());
        assert_eq!(s.ble_interval_ms(), Some(15.0));
        assert_eq!(s.number("kpace"), Some(30.0));
        assert_eq!(s.number("mtu"), Some(256.0));
        let n = Status::parse("route=none ble=advertising ble_interval_ms=-");
        assert!(!n.has_route());
        assert_eq!(n.ble_interval_ms(), None);
    }
}
