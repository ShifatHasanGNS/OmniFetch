use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use image::ImageFormat;
use image::codecs::jpeg::JpegEncoder;
use omnifetch_core::OmniError;

/// Converts a static image (`png`, `jpg`, `webp`, `bmp`, `tiff`, `ico`, `gif`) in pure Rust.
pub fn convert_image(
    input_path: &Path,
    target_format: &str,
    quality: Option<u8>,
) -> Result<PathBuf, OmniError> {
    let format = parse_image_format(target_format)?;
    let img = image::open(input_path).map_err(|err| OmniError::InvalidInput {
        reason: format!("failed to decode image {}: {err}", input_path.display()),
    })?;

    let ext = format.extensions_str().first().copied().unwrap_or("png");
    let output_path = input_path.with_extension(ext);

    let file = File::create(&output_path)?;
    let mut writer = BufWriter::new(file);

    if format == ImageFormat::Jpeg {
        let q = quality.unwrap_or(90).clamp(1, 100);
        let rgb = img.to_rgb8();
        let encoder = JpegEncoder::new_with_quality(&mut writer, q);
        rgb.write_with_encoder(encoder)
            .map_err(|err| OmniError::Storage(format!("JPEG encode failed: {err}")))?;
    } else {
        img.write_to(&mut writer, format)
            .map_err(|err| OmniError::Storage(format!("image encode failed: {err}")))?;
    }

    Ok(output_path)
}

fn parse_image_format(raw: &str) -> Result<ImageFormat, OmniError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "png" => Ok(ImageFormat::Png),
        "jpg" | "jpeg" => Ok(ImageFormat::Jpeg),
        "webp" => Ok(ImageFormat::WebP),
        "bmp" => Ok(ImageFormat::Bmp),
        "tiff" | "tif" => Ok(ImageFormat::Tiff),
        "ico" => Ok(ImageFormat::Ico),
        "gif" => Ok(ImageFormat::Gif),
        other => Err(OmniError::InvalidInput {
            reason: format!("unsupported target image format: {other}"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use image::{ImageBuffer, Rgb};

    use super::convert_image;

    #[test]
    fn converts_png_to_jpeg_and_webp() {
        let dir = tempfile::tempdir().expect("tempdir");
        let png_path = dir.path().join("sample.png");
        let img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::from_pixel(4, 4, Rgb([255, 128, 0]));
        img.save(&png_path).expect("save png");

        let jpg_path = convert_image(&png_path, "jpg", Some(85)).expect("to jpg");
        assert!(jpg_path.exists());
        assert_eq!(jpg_path.extension().and_then(|e| e.to_str()), Some("jpg"));

        let webp_path = convert_image(&png_path, "webp", None).expect("to webp");
        assert!(webp_path.exists());
    }
}
