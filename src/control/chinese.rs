//! iOS hardware full Pinyin. Only a visible numbered match can commit a phrase.
use super::*;
use crate::{
    i18n::Message,
    ocr::{self, Word},
};
use image::{Rgb, RgbImage};
use iphone_mcp_vision::Frame;
use pinyin::ToPinyin;
use std::time::SystemTime;

fn literal(c: char) -> Option<char> {
    Some(match c {
        '0'..='9' | ' ' => c,
        '，' => ',',
        '。' => '.',
        '！' => '!',
        '？' => '?',
        '：' => ':',
        '；' => ';',
        '、' => '\\',
        _ => return None,
    })
}

fn han(c: char) -> bool {
    matches!(c,'\u{3400}'..='\u{9fff}'|'\u{20000}'..='\u{2fa1f}')
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct Candidate {
    number: u8,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

fn center(w: &Word) -> u32 {
    w.y + w.h / 2
}

// The hardware IME displays a small, pale number before each larger
// candidate. Windows OCR may return the numbers after the words.
fn candidate(words: &[Word], target: &str) -> Option<Candidate> {
    let mut found = None;
    for marker in words {
        let [number @ b'1'..=b'9'] = marker.text.as_bytes() else {
            continue;
        };
        let mut line: Vec<_> = words
            .iter()
            .filter(|w| {
                w.x >= marker.x + marker.w && center(w).abs_diff(center(marker)) <= marker.h / 2
            })
            .collect();
        line.sort_by_key(|w| w.x);
        let Some(first) = line.first() else { continue };
        if first.h <= marker.h || first.h > marker.h * 3 || first.x - marker.x - marker.w > first.h
        {
            continue;
        }
        let mut item = String::new();
        let mut right = first.x;
        for &w in &line {
            if w.x > right + first.h / 2 || w.h * 3 < first.h * 2 || !w.text.chars().all(han) {
                break;
            }
            item.push_str(&w.text);
            right = w.x + w.w;
        }
        if item != target {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(Candidate {
            number: *number - b'0',
            x: marker.x,
            y: first.y,
            w: right - marker.x,
            h: first.h,
        });
    }
    found
}

impl Candidate {
    fn change(&self, a: &RgbImage, b: &RgbImage) -> f64 {
        let mut n = 0;
        let mut changed = 0;
        for y in self.y..(self.y + self.h).min(a.height()) {
            for x in self.x..(self.x + self.w).min(a.width()) {
                n += 1;
                changed += usize::from(a.get_pixel(x, y)[1].abs_diff(b.get_pixel(x, y)[1]) > 55);
            }
        }
        changed as f64 / n.max(1) as f64
    }

    // Read only next to the popup. Exclude the popup itself and the blue
    // insertion caret. Neither can serve as proof that the text was committed.
    fn committed(&self, frame: &RgbImage, during: &RgbImage, target: &str) -> Result<bool> {
        if self.change(frame, during) < 0.04 {
            return Ok(false);
        }
        let top = self.y.saturating_sub(self.h * 4);
        let bottom = (self.y + self.h * 5).min(frame.height());
        let mut local =
            image::imageops::crop_imm(frame, 0, top, frame.width(), bottom - top).to_image();
        let popup = self.y.saturating_sub(self.h / 5)..self.y + self.h * 6 / 5;
        for (y, row) in local.rows_mut().enumerate() {
            let mask_row = popup.contains(&(y as u32 + top));
            // A blinking caret touching the last glyph can turn a character into another.
            // Mask it with the line background, even on dark keyboards.
            let light = (0..frame.width())
                .step_by(8)
                .filter(|x| frame.get_pixel(*x, y as u32 + top)[1] > 127)
                .count()
                * 16
                >= frame.width() as usize;
            for pixel in row {
                let [r, g, b] = pixel.0;
                if mask_row || r.max(g).max(b) - r.min(g).min(b) > 28 {
                    *pixel = Rgb([if light { 255 } else { 0 }; 3]);
                }
            }
        }
        let words = ocr::recognize(&local)?;
        for start in &words {
            if !target.starts_with(&start.text) {
                continue;
            }
            let mut line: Vec<_> = words
                .iter()
                .filter(|w| w.x >= start.x && center(w).abs_diff(center(start)) <= start.h / 3)
                .collect();
            line.sort_by_key(|w| w.x);
            let mut matched = String::new();
            let mut end = start.x;
            for w in line {
                if w.x > end + start.h / 2 {
                    break;
                }
                matched.push_str(&w.text);
                if !target.starts_with(&matched) {
                    break;
                }
                end = w.x + w.w;
                if matched == target {
                    let actual = Candidate {
                        number: 0,
                        x: start.x,
                        y: top + start.y,
                        w: end - start.x,
                        h: start.h,
                    };
                    let outside = actual.y + actual.h <= self.y || actual.y >= self.y + self.h;
                    if outside && actual.change(frame, during) > 0.04 {
                        return Ok(true);
                    }
                    break;
                }
            }
        }
        Ok(false)
    }
}

fn find_candidate(frame: &RgbImage, before: &RgbImage, phrase: &str) -> Result<Option<Candidate>> {
    // Boost the low-contrast number labels on light and dark keyboards.
    for light in [true, false] {
        let enhanced = RgbImage::from_fn(frame.width(), frame.height(), |x, y| {
            let v = frame.get_pixel(x, y)[1];
            let ink = if light { 255 - v } else { v };
            Rgb([255 - ink.saturating_mul(6); 3])
        });
        if let Some(hit) = candidate(&ocr::recognize(&enhanced)?, phrase) {
            if hit.change(frame, before) > 0.05 {
                return Ok(Some(hit));
            }
        }
    }
    Ok(None)
}

fn observe<T>(
    guard: &Guard,
    seq: u64,
    mut check: impl FnMut(&Frame) -> Result<Option<T>>,
) -> Result<Option<T>> {
    let started = Instant::now();
    let since = SystemTime::now();
    let mut last = seq;
    let mut attempts = 0;
    std::thread::sleep(Duration::from_millis(125));
    while started.elapsed() < Duration::from_millis(1600) && attempts < 4 {
        let frame = guard.verification_frame()?;
        if frame.seq > last && frame.captured >= since && frame.age() <= Duration::from_millis(750)
        {
            last = frame.seq;
            attempts += 1;
            if let Some(result) = check(&frame)? {
                return Ok(Some(result));
            }
        }
        std::thread::sleep(Duration::from_millis(if attempts > 0 { 75 } else { 15 }));
    }
    Ok(None)
}

pub fn validate_text(text: &str) -> Result<()> {
    if text.is_ascii() {
        ensure!(
            text.len() <= 1024
                && text
                    .bytes()
                    .all(|b| b.is_ascii_graphic() || matches!(b, b' ' | b'\t' | b'\n')),
            msg::ASCII_LIMIT
        );
        return Ok(());
    }
    ensure!(text.chars().count() <= 128, msg::HAN_LIMIT);
    ensure!(
        text.chars().next().is_some_and(han)
            && text.chars().all(|c| literal(c).is_some()
                || han(c)
                    && c.to_pinyin()
                        .is_some_and(|p| p.plain().bytes().all(|b| b.is_ascii_lowercase()))),
        msg::HAN_FORMAT
    );
    Ok(())
}

fn part(text: &str) -> (&str, String) {
    let is_han = han(text.chars().next().unwrap());
    let mut end = 0;
    let mut keys = String::new();
    for (i, c) in text.char_indices().take(if is_han { 4 } else { 8 }) {
        if han(c) != is_han {
            break;
        }
        if let Some(key) = literal(c) {
            keys.push(key);
        } else {
            let py = match (c, text[i..].chars().nth(1)) {
                ('重', Some('庆' | '复' | '新')) => "chong",
                ('长', Some('沙' | '江' | '城')) => "chang",
                ('行', _) if text[..i].ends_with('银') => "hang",
                ('乐', _) if text[..i].ends_with('音') => "yue",
                _ => c.to_pinyin().expect("validated Han").plain(),
            };
            keys.push_str(py);
        }
        end = i + c.len_utf8();
    }
    (&text[..end], keys)
}

// The desktop counts verified input locally. Keep the reason separate so it
// can be shown in either language without parsing the progress sent to MCP.
#[derive(Debug)]
pub struct InterruptedInput {
    pub reason: Message,
    pub confirmed: usize,
}

impl std::fmt::Display for InterruptedInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}。已确认 {} 个字符，请勿重复输入",
            self.reason, self.confirmed
        )
    }
}

impl std::error::Error for InterruptedInput {}

impl Control {
    pub(super) fn type_chinese(
        &self,
        text: &str,
        epoch: u64,
        mut confirmed: impl FnMut(usize),
    ) -> Result<Value> {
        validate_text(text)?;
        ensure!(ocr::available(), msg::HAN_OCR);
        let (image, _, _, stream) = (self.latest)().context(msg::HAN_APPROVAL)?;
        let key = InputSession {
            input_epoch: epoch,
            stream,
            dimensions: image.dimensions(),
        };
        let mut state = self.try_lock()?;
        self.refresh_status(&mut state)?;
        let fast = state.fast;
        let session = self.admit(&mut state, epoch, fast)?;
        ensure!(session.route.is_some(), msg::HAN_ROUTE);
        if session
            .guard
            .begin_frames(true, session.actions.motion().cfg.screen)?
        {
            session.reset_pointer(fast);
        }
        ensure!(self.is_current(key), msg::HAN_STREAM);
        let start = Instant::now();
        let mut offset = 0;
        let mut verified = 0;
        let mut commands = 0;
        session.guard.composing(true);
        let result = (|| -> Result<Value> {
            while offset < text.len() {
                let (phrase, keys) = part(&text[offset..]);
                self.recheck(session, key)?;
                let before = session.guard.verification_frame()?;
                let report = session.actions.type_text(&keys)?;
                commands += report.commands;
                if phrase.chars().next().is_some_and(han) {
                    self.select_candidate(session, key, &before, phrase)?;
                    verified += phrase.chars().count();
                    commands += 1;
                }
                offset += phrase.len();
                confirmed(offset);
            }
            Ok(
                json!({"chars":text.chars().count(),"commands":commands,"verified_han":verified,
                "mode":"pinyin","elapsed_ms":start.elapsed().as_millis()}),
            )
        })();
        session.guard.composing(false);
        self.checked(&mut state, result).map_err(|e| {
            anyhow!(InterruptedInput {
                reason: e
                    .downcast_ref::<Message>()
                    .cloned()
                    .unwrap_or(msg::HAN_INTERRUPTED),
                confirmed: text[..offset].chars().count(),
            })
        })
    }

    fn select_candidate(
        &self,
        session: &mut Session,
        key: InputSession,
        before: &Frame,
        phrase: &str,
    ) -> Result<()> {
        let (candidate, picture) = observe(&session.guard, before.seq, |frame| {
            Ok(find_candidate(&frame.image, &before.image, phrase)?
                .map(|c| (c, frame.image.clone())))
        })?
        .context(msg::HAN_NOT_FOUND)?;
        self.recheck(session, key)?;
        let latest = session.guard.verification_frame()?;
        ensure!(
            latest.age() <= Duration::from_millis(750)
                && candidate.change(&latest.image, &picture) < 0.025,
            msg::HAN_CHANGED
        );
        session.actions.key(&candidate.number.to_string())?;
        observe(&session.guard, latest.seq, |frame| {
            Ok(candidate
                .committed(&frame.image, &picture, phrase)?
                .then_some(()))
        })?
        .context(msg::HAN_UNCONFIRMED)?;
        self.recheck(session, key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compose_by_characters_and_acknowledge_in_original_utf8_bytes() {
        let mut rest = "中文输入测试，123！";
        for (expected, keys) in [
            ("中文输入", "zhongwenshuru"),
            ("测试", "ceshi"),
            ("，123！", ",123!"),
        ] {
            let (phrase, actual) = part(rest);
            assert_eq!(phrase, expected);
            assert_eq!(actual, keys);
            rest = &rest[phrase.len()..];
        }
        assert!(rest.is_empty());
        assert_eq!(part("重庆银行").1, "chongqingyinhang");
        assert!(validate_text(&"汉".repeat(128)).is_ok());
    }

    #[test]
    fn choose_exact_numbered_phrase_not_first_or_prefix() {
        let mut words = vec![];
        for (number, text, x) in [("1", "你好时节", 105), ("2", "你好世界", 303)] {
            words.push(Word {
                text: number.into(),
                x,
                y: 107,
                w: 10,
                h: 16,
            });
            for (i, c) in text.chars().enumerate() {
                words.push(Word {
                    text: c.to_string(),
                    x: x + 19 + i as u32 * 30,
                    y: 101,
                    w: 28,
                    h: 29,
                });
            }
        }
        words.reverse();
        assert_eq!(candidate(&words, "你好世界").unwrap().number, 2);
        assert!(candidate(&words, "你好").is_none());
        // Two entries for the very same phrase are ambiguous.
        let mut duplicate = words.clone();
        for w in &mut duplicate {
            if w.text == "时" {
                w.text = "世".into();
            } else if w.text == "节" {
                w.text = "界".into();
            }
        }
        assert!(candidate(&duplicate, "你好世界").is_none());
        words.retain(|w| w.text != "2");
        assert!(candidate(&words, "你好世界").is_none());
    }
}
