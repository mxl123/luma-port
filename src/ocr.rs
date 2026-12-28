//! On-device Chinese OCR. Never write phone pixels or recognized text to disk.
use anyhow::Result;
use image::RgbImage;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[cfg(not(windows))]
pub fn available() -> bool {
    false
}

#[cfg(not(windows))]
pub fn recognize(_: &RgbImage) -> Result<Vec<Word>> {
    anyhow::bail!("当前系统不支持本地中文识别")
}

#[cfg(windows)]
pub use native::{available, recognize};

#[cfg(windows)]
mod native {
    use super::*;
    use anyhow::{anyhow, ensure, Context};
    use image::{imageops, GrayImage};
    use std::{
        sync::{
            mpsc::{sync_channel, SyncSender},
            OnceLock,
        },
        time::Duration,
    };
    use windows::{
        core::HSTRING,
        Globalization::Language,
        Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
        Media::Ocr::OcrEngine,
        Security::Cryptography::CryptographicBuffer,
        Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
    };

    struct Request {
        pixels: GrayImage,
        response: SyncSender<Result<Vec<Word>>>,
    }

    // The engine lives on its own WinRT thread even when successive requests
    // arrive from different blocking workers or from an STA desktop thread.
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: only created after a successful RoInitialize on this thread.
            unsafe { RoUninitialize() }
        }
    }

    fn engine() -> windows::core::Result<OcrEngine> {
        let lang = Language::CreateLanguage(&HSTRING::from("zh-Hans"))?;
        OcrEngine::TryCreateFromLanguage(&lang)
    }

    fn worker() -> Option<&'static SyncSender<Request>> {
        static WORKER: OnceLock<Option<SyncSender<Request>>> = OnceLock::new();
        WORKER
            .get_or_init(|| {
                let (tx, rx) = sync_channel::<Request>(1);
                let (ready, init) = sync_channel(1);
                std::thread::Builder::new()
                    .name("lumaport-ocr".into())
                    .spawn(move || {
                        // SAFETY: a fresh OS thread; the guard balances successful initialization.
                        if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                            return;
                        }
                        let _apartment = Apartment;
                        let Ok(engine) = engine() else { return };
                        let Ok(limit) = OcrEngine::MaxImageDimension() else {
                            return;
                        };
                        if ready.send(()).is_err() {
                            return;
                        }
                        for request in rx {
                            let result = read(&engine, limit, &request.pixels);
                            let _ = request.response.send(result);
                        }
                    })
                    .ok()?;
                init.recv_timeout(Duration::from_secs(4)).ok()?;
                Some(tx)
            })
            .as_ref()
    }

    pub fn available() -> bool {
        worker().is_some()
    }

    pub fn recognize(image: &RgbImage) -> Result<Vec<Word>> {
        let tx = worker().context("请先安装 Windows 中文 OCR (zh-CN) 并重启应用")?;
        let (w, h) = image.dimensions();
        ensure!(w > 0 && h > 0 && w.max(h) <= 8192, "画面尺寸不支持文字识别");
        let (response, answer) = sync_channel(1);
        tx.try_send(Request {
            pixels: imageops::grayscale(image),
            response,
        })
        .map_err(|_| anyhow!("文字识别正在执行，请等待完成后再试"))?;
        answer
            .recv_timeout(Duration::from_secs(4))
            .context("本地文字识别超时")?
    }

    fn read(engine: &OcrEngine, limit: u32, source: &GrayImage) -> Result<Vec<Word>> {
        let (w, h) = source.dimensions();
        let edge = w.max(h);
        ensure!(edge <= limit, "画面过大，请选用较小的文字识别区域");
        let scale = if edge <= 1100 && edge * 2 <= limit {
            2
        } else {
            1
        };
        let enlarged;
        let pixels = if scale > 1 {
            enlarged =
                imageops::resize(source, w * scale, h * scale, imageops::FilterType::Triangle);
            &enlarged
        } else {
            source
        };
        let buffer = CryptographicBuffer::CreateFromByteArray(pixels.as_raw())?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &buffer,
            BitmapPixelFormat::Gray8,
            pixels.width() as i32,
            pixels.height() as i32,
        )?;
        let result = engine.RecognizeAsync(&bitmap)?.join()?;
        let scale = scale as f32;
        let mut out = vec![];
        for line in result.Lines()? {
            for word in line.Words()? {
                let b = word.BoundingRect()?;
                let x = (b.X / scale).floor() as u32;
                let y = (b.Y / scale).floor() as u32;
                let right = (((b.X + b.Width) / scale).ceil() as u32).min(w);
                let bottom = (((b.Y + b.Height) / scale).ceil() as u32).min(h);
                let text = word.Text()?.to_string();
                if x < right && y < bottom && !text.trim().is_empty() {
                    out.push(Word {
                        text,
                        x,
                        y,
                        w: right - x,
                        h: bottom - y,
                    });
                }
            }
        }
        Ok(out)
    }
}

#[test]
fn an_empty_or_blank_crop_cannot_supply_a_candidate() {
    assert!(recognize(&RgbImage::new(0, 12)).is_err());
    let blank = RgbImage::new(609, 101);
    if available() {
        assert!(recognize(&blank).unwrap().is_empty());
    } else {
        assert!(recognize(&blank).is_err());
    }
}
