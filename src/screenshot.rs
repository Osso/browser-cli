use crate::{cdp, controls};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageFormat, codecs::jpeg::JpegEncoder};
use serde_json::{Value, json};

const DEFAULT_JPEG_QUALITY: u8 = 15;
const JPEG_QUALITY_RANGE: std::ops::RangeInclusive<i64> = 1..=100;
const PNG_END_CHUNK: &[u8] = b"\0\0\0\0IEND\xAE\x42\x60\x82";

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum ScreenshotFormat {
    Jpeg,
    Png,
}

#[derive(Debug, clap::Args)]
pub(crate) struct ScreenshotArgs {
    /// Output path (defaults to /tmp/claude/screenshot.jpg or .png)
    pub path: Option<String>,
    /// Capture the full page
    #[arg(short, long)]
    pub full: bool,
    /// Capture one CSS, role/name or reference target
    #[arg(long, conflicts_with = "full")]
    pub element: Option<String>,
    /// Label visible controls with their snapshot references
    #[arg(long, conflicts_with_all = ["element", "full"])]
    pub annotate: bool,
    /// Output image format
    #[arg(long, value_enum, default_value = "jpeg")]
    pub format: ScreenshotFormat,
    /// JPEG quality (defaults to 15)
    #[arg(long, value_parser = clap::value_parser!(u8).range(JPEG_QUALITY_RANGE))]
    pub quality: Option<u8>,
}

impl ScreenshotArgs {
    pub fn path(&self) -> &str {
        let default_path = match self.format {
            ScreenshotFormat::Jpeg => "/tmp/claude/screenshot.jpg",
            ScreenshotFormat::Png => "/tmp/claude/screenshot.png",
        };
        self.path.as_deref().unwrap_or(default_path)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !(self.full && self.element.is_some()),
            "--full cannot be used with --element"
        );
        let annotate_conflict = self.full || self.element.is_some();
        ensure!(
            !(self.annotate && annotate_conflict),
            "--annotate cannot be used with --full or --element"
        );
        if let Some(quality) = self.quality {
            ensure!(
                self.format == ScreenshotFormat::Jpeg,
                "--quality requires JPEG format"
            );
            ensure!(
                JPEG_QUALITY_RANGE.contains(&i64::from(quality)),
                "--quality must be between 1 and 100"
            );
        }
        Ok(())
    }

    pub fn save_png(&self, data: &str) -> Result<()> {
        self.save_with_overlay(data, None)
    }

    fn save_with_overlay(&self, data: &str, overlay: Option<&str>) -> Result<()> {
        self.validate()?;
        let bytes = self.encode_output(data, overlay)?;
        let path = self.path();
        std::fs::write(path, bytes)
            .with_context(|| format!("Failed to write screenshot to {path}"))?;
        println!("✓ Screenshot saved to {path}");
        Ok(())
    }

    fn encode_output(&self, data: &str, overlay: Option<&str>) -> Result<Vec<u8>> {
        let png = STANDARD
            .decode(data.trim())
            .context("Invalid base64 screenshot payload")?;
        let mut image = image::load_from_memory_with_format(&png, ImageFormat::Png)
            .context("Failed to decode screenshot PNG")?;
        // The image decoder reads the pixels without validating the end chunk.
        ensure!(
            png.ends_with(PNG_END_CHUNK),
            "Screenshot PNG has no valid end chunk"
        );
        if let Some(data) = overlay {
            let labels =
                image::load_from_memory_with_format(&STANDARD.decode(data)?, ImageFormat::Png)?;
            ensure!(
                image.width() == labels.width() && image.height() == labels.height(),
                "Viewport changed during capture"
            );
            image::imageops::overlay(&mut image, &labels, 0, 0);
            if self.format == ScreenshotFormat::Png {
                let mut encoded = std::io::Cursor::new(Vec::new());
                image.write_to(&mut encoded, ImageFormat::Png)?;
                return Ok(encoded.into_inner());
            }
        } else if self.format == ScreenshotFormat::Png {
            return Ok(png);
        }

        let quality = self.quality.unwrap_or(DEFAULT_JPEG_QUALITY);
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, quality)
            .encode_image(&image.into_rgb8())
            .context("Failed to encode screenshot as JPEG")?;
        Ok(jpeg)
    }
}

pub async fn capture_chromium(config: &cdp::BrowserConfig, args: ScreenshotArgs) -> Result<()> {
    args.validate()?;
    let mut connection = cdp::connect_selected(config).await?;
    let mut params =
        json!({"format":"png", "captureBeyondViewport":args.full || args.element.is_some()});
    if let Some(target) = &args.element {
        let script = format!("controls.clip({})", json!(target));
        params["clip"] = controls::evaluate(&mut connection, &script, true).await?;
    }
    let overlay = if args.annotate {
        let layer =
            controls::evaluate(&mut connection, include_str!("annotations.js"), true).await?;
        Some(serde_json::from_value::<String>(layer)?)
    } else {
        None
    };
    let result: Value = connection.send("Page.captureScreenshot", params).await?;
    let data = result["data"].as_str().context("No screenshot data")?;
    args.save_with_overlay(data, overlay.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{Parser, error::ErrorKind};
    use image::{DynamicImage, RgbaImage};
    use std::{fs, io::Cursor, path::PathBuf, time::SystemTime};

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(flatten)]
        screenshot: ScreenshotArgs,
    }

    fn parse(args: &[&str]) -> ScreenshotArgs {
        Cli::try_parse_from(std::iter::once("screenshot").chain(args.iter().copied()))
            .unwrap()
            .screenshot
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
            let path = std::env::temp_dir().join(format!(
                "browser-cli-screenshot-{}-{stamp}",
                std::process::id()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            if let Err(error) = fs::remove_dir_all(&self.0) {
                eprintln!("Failed to remove {}: {error}", self.0.display());
            }
        }
    }

    fn png_fixture() -> (DynamicImage, Vec<u8>) {
        let pixels = vec![255, 0, 0, 128, 0, 255, 0, 255];
        let image = DynamicImage::ImageRgba8(RgbaImage::from_raw(2, 1, pixels).unwrap());
        let mut png = Cursor::new(Vec::new());
        image.write_to(&mut png, ImageFormat::Png).unwrap();
        (image, png.into_inner())
    }

    #[test]
    fn parses_default_paths_and_quality_bounds() {
        assert_eq!(parse(&[]).path(), "/tmp/claude/screenshot.jpg");
        assert_eq!(
            parse(&["--format", "png"]).path(),
            "/tmp/claude/screenshot.png"
        );
        for (text, quality) in [("1", 1), ("100", 100)] {
            let args = parse(&["--quality", text]);
            assert_eq!(args.quality, Some(quality));
            assert!(args.validate().is_ok());
        }
        let mut args = parse(&[]);
        for (text, quality) in [("0", 0), ("101", 101)] {
            let error = Cli::try_parse_from(["screenshot", "--quality", text]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::ValueValidation);
            args.quality = Some(quality);
            assert!(args.validate().is_err());
        }
    }

    #[test]
    fn rejects_capture_conflicts_and_png_quality() {
        for flags in [
            &["-f", "--element", "button"][..],
            &["--annotate", "--element", "button"],
            &["--full", "--annotate"],
        ] {
            let command = std::iter::once("screenshot").chain(flags.iter().copied());
            assert_eq!(
                Cli::try_parse_from(command).unwrap_err().kind(),
                ErrorKind::ArgumentConflict
            );
        }
        let args = parse(&["--format", "png", "--quality", "50"]);
        assert!(args.validate().is_err());
    }

    #[test]
    fn writes_original_png_bytes() {
        let dir = TestDir::new();
        let path = dir.0.join("output.png");
        let args = parse(&[path.to_str().unwrap(), "--format", "png"]);
        let (_, png) = png_fixture();
        args.save_png(&STANDARD.encode(&png)).unwrap();
        assert_eq!(fs::read(path).unwrap(), png);
    }

    #[test]
    fn writes_jpeg_at_default_and_requested_quality() {
        let dir = TestDir::new();
        let path = dir.0.join("output.jpg");
        let (image, png) = png_fixture();
        let data = STANDARD.encode(png);
        let mut args = parse(&[path.to_str().unwrap()]);
        for (quality, expected_quality) in [(None, 15), (Some(100), 100)] {
            args.quality = quality;
            args.save_png(&data).unwrap();
            let mut expected = Vec::new();
            JpegEncoder::new_with_quality(&mut expected, expected_quality)
                .encode_image(&image.to_rgb8())
                .unwrap();
            assert_eq!(fs::read(&path).unwrap(), expected);
        }
    }

    #[test]
    fn leaves_existing_file_unchanged_on_invalid_payload_or_flags() {
        let dir = TestDir::new();
        let path = dir.0.join("output.png");
        let existing = b"existing file";
        fs::write(&path, existing).unwrap();
        let mut args = parse(&[path.to_str().unwrap(), "--format", "png"]);
        assert!(args.save_png("!").is_err());
        assert_eq!(fs::read(&path).unwrap(), existing);
        let (_, png) = png_fixture();
        const PNG_SIGNATURE_LEN: usize = 8;
        for incomplete_png in [&png[..PNG_SIGNATURE_LEN], &png[..png.len() - 1]] {
            assert!(args.save_png(&STANDARD.encode(incomplete_png)).is_err());
            assert_eq!(fs::read(&path).unwrap(), existing);
        }

        args.quality = Some(50);
        assert!(args.save_png(&STANDARD.encode(png)).is_err());
        assert_eq!(fs::read(path).unwrap(), existing);
    }
}
