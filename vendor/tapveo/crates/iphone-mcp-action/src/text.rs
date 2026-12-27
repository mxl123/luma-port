//! Text for the HID keyboard.
//!
//! HID sends **key codes, not characters**: what appears depends on the iPhone's active input
//! source. With Chinese Pinyin active, letters go into the candidate bar, Space/digits pick
//! candidates, Return commits the raw letters and capitals may come out full-width. So:
//!
//! * Switch the iPhone to the English (ABC/US) keyboard before typing. With a hardware
//!   keyboard connected, iOS cycles input sources with **Ctrl+Space** (`key ctrl+space`), and,
//!   if *Settings > General > Keyboard > Hardware Keyboard > Switch Languages using Caps Lock*
//!   is on, **Caps Lock** toggles between the CJK keyboard and the last Latin one.
//! * Both are blind toggles (we cannot read which source is active without vision), so the
//!   host does **not** send them automatically. `typing.before_type` in config.toml can add
//!   them if your phone has exactly two sources and you know the state.
//! * Most reliable: remove the Pinyin keyboard while automating, or keep only English for the
//!   hardware keyboard layout.
//! * Non-ASCII text (Chinese, emoji) is rejected. Options for later: Pinyin key sequences +
//!   candidate selection (needs vision), or a clipboard bridge.

use anyhow::{bail, Result};

pub const IME_NOTE: &str = "HID sends key codes; the iPhone must be on the English (ABC) keyboard, otherwise Pinyin swallows spaces/digits/Return. Toggle with key ctrl+space (or Caps Lock if enabled).";

pub fn validate(s: &str) -> Result<()> {
    if s.is_empty() {
        bail!("empty text");
    }
    if let Some((i, c)) = s.char_indices().find(|(_, c)| !(c.is_ascii_graphic() || *c == ' ' || *c == '\n' || *c == '\t')) {
        bail!(
            "unsupported character {c:?} at byte {i}: only printable ASCII, \\n and \\t can be typed over HID (Chinese/emoji are not supported yet; see docs/host.md)"
        );
    }
    Ok(())
}

/// Escape and split into firmware `type` payloads of at most `max` bytes (escapes never split).
pub fn chunks(s: &str, max: usize) -> Vec<String> {
    chunks_with_offsets(s, max).into_iter().map(|(chunk, _)| chunk).collect()
}

// Offsets refer to the original validated input, including escaped backslashes.
pub(crate) fn chunks_with_offsets(s: &str, max: usize) -> Vec<(String,usize)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for (offset, c) in s.char_indices() {
        let e = iphone_mcp_link::client::escape_type_text(&c.to_string());
        if cur.len() + e.len() > max {
            out.push((std::mem::take(&mut cur), offset));
        }
        cur.push_str(&e);
    }
    if !cur.is_empty() {
        out.push((cur, s.len()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_and_chunks() {
        assert!(validate("Hello, World! 123\n\tok").is_ok());
        assert!(validate("你好").is_err());
        assert!(validate("café").is_err());
        assert!(validate("").is_err());
        let c = chunks("ab\\c\nd", 3);
        assert_eq!(c, vec!["ab", "\\\\c", "\\nd"]);
        assert!(chunks(&"x".repeat(1000), 400).iter().all(|c| c.len() <= 400));
    }
}
