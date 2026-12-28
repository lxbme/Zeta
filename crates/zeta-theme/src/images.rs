use std::io::Cursor;

use anyhow::{Context, Result, ensure};
use image::{DynamicImage, ImageDecoder, Limits, RgbaImage, codecs::png::PngDecoder};

pub(super) const MAX_RGBA: usize = 16 * 1024 * 1024;

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(MAX_RGBA as u64);
    limits
}

pub(super) fn decode_png(bytes: &[u8], remaining: &mut usize) -> Result<RgbaImage> {
    // The frame decoder can stop after IDAT, before noticing a truncated file.
    ensure!(
        bytes.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82"),
        "PNG 文件不完整"
    );
    let decoder = PngDecoder::with_limits(Cursor::new(bytes), limits())?;
    ensure!(!decoder.is_apng()?, "不支持动态 PNG");
    decode(decoder, remaining)
}

fn decode(mut decoder: impl ImageDecoder, remaining: &mut usize) -> Result<RgbaImage> {
    // Check dimensions and reserve output bytes *before* allocating pixels.
    decoder.set_limits(limits())?;
    let (w, h) = decoder.dimensions();
    *remaining = remaining
        .checked_sub(w as usize * h as usize * 4)
        .context("主题图片解码后合计不可超过 16 MiB")?;
    ensure!(decoder.total_bytes() <= MAX_RGBA as u64, "图片解码占用过大");
    Ok(DynamicImage::from_decoder(decoder)?.into_rgba8())
}

#[cfg(feature = "library")]
pub(super) fn encode_png(image: &RgbaImage) -> Result<Vec<u8>> {
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png)?;
    let bytes = bytes.into_inner();
    ensure!(
        bytes.len() <= super::MAX_PACKAGE,
        "转换后图片不可超过 16 MiB"
    );
    Ok(bytes)
}

#[cfg(feature = "library")]
pub fn normalize_image(bytes: &[u8]) -> Result<Vec<u8>> {
    use image::{
        ImageFormat,
        codecs::{jpeg::JpegDecoder, webp::WebPDecoder},
    };
    ensure!(bytes.len() <= super::MAX_PACKAGE, "图片不可超过 16 MiB");
    let mut remaining = MAX_RGBA;
    let reader = Cursor::new(bytes);
    let image = match image::guess_format(bytes).context("仅支持静态 PNG、JPEG、WebP")? {
        ImageFormat::Png => decode_png(bytes, &mut remaining)?,
        ImageFormat::Jpeg => {
            // Camera JPEGs often encode rotation only in EXIF, which the PNG
            // encoder intentionally discards along with the other metadata.
            let mut decoder = JpegDecoder::new(reader)?;
            let orientation = decoder.orientation()?;
            let mut image = DynamicImage::ImageRgba8(decode(decoder, &mut remaining)?);
            image.apply_orientation(orientation);
            image.into_rgba8()
        }
        ImageFormat::WebP => {
            let decoder = WebPDecoder::new(reader)?;
            ensure!(!decoder.has_animation(), "不支持动态 WebP");
            decode(decoder, &mut remaining)?
        }
        _ => anyhow::bail!("仅支持静态 PNG、JPEG、WebP"),
    };
    encode_png(&image)
}
