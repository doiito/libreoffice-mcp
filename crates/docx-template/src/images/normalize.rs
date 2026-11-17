//! Fit pixels inside an unchanged DrawingML frame, with bounded output buffers.
use super::{
    ImageFit, ImageValue,
    value::{MAX_IMAGE_PIXELS, MAX_IMAGE_SIDE, validate_extent},
};
use crate::{Error, model::reject, sha256};
use image::{
    ExtendedColorType, ImageEncoder, RgbaImage,
    imageops::{self, FilterType},
};
use std::io::{self, Write};

pub(super) struct Normalized {
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub width: u32,
    pub height: u32,
}
/// Integer natural canvas, then a bounded downscale. No incoming image is
/// enlarged solely to match a physical EMU size; consumers scale the PNG.
pub(super) fn canvas(value: &ImageValue, extent: (u64, u64)) -> Result<(u32, u32), Error> {
    validate_extent(extent.0, extent.1)?;
    let rgba = value.rgba()?;
    let (w, h) = rgba.dimensions();
    let (w, h) = (u64::from(w), u64::from(h));
    let (ew, eh) = extent;
    let wide = w * eh >= h * ew;
    let (cw, ch) = match (value.fit(), wide) {
        (ImageFit::Contain, true) | (ImageFit::Cover, false) => (w, (w * eh).div_ceil(ew)),
        (ImageFit::Contain, false) | (ImageFit::Cover, true) => ((h * ew).div_ceil(eh), h),
    };
    let scale = (f64::from(MAX_IMAGE_SIDE) / cw as f64)
        .min(f64::from(MAX_IMAGE_SIDE) / ch as f64)
        .min((MAX_IMAGE_PIXELS as f64 / (cw as f64 * ch as f64)).sqrt())
        .min(1.0);
    let mut width = ((cw as f64 * scale).floor() as u32).clamp(1, MAX_IMAGE_SIDE);
    let mut height = ((ch as f64 * scale).floor() as u32).clamp(1, MAX_IMAGE_SIDE);
    while u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        if width >= height {
            width -= 1;
        } else {
            height -= 1;
        }
    }
    Ok((width, height))
}
pub(super) fn normalize(
    value: &ImageValue,
    extent: (u64, u64),
    max_bytes: usize,
) -> Result<Normalized, Error> {
    let (width, height) = canvas(value, extent)?;
    let source = value.rgba()?;
    let (sw, sh) = source.dimensions();
    let scale = match value.fit() {
        ImageFit::Contain => {
            (f64::from(width) / f64::from(sw)).min(f64::from(height) / f64::from(sh))
        }
        ImageFit::Cover => {
            (f64::from(width) / f64::from(sw)).max(f64::from(height) / f64::from(sh))
        }
    }
    .min(1.0);
    let fitted = |size: u32| match value.fit() {
        ImageFit::Contain => (f64::from(size) * scale).floor().max(1.0) as u32,
        ImageFit::Cover => (f64::from(size) * scale).ceil().max(1.0) as u32,
    };
    let (fw, fh) = (fitted(sw), fitted(sh));
    let resized = if (fw, fh) == (sw, sh) {
        None
    } else {
        Some(imageops::resize(
            source.as_ref(),
            fw,
            fh,
            FilterType::Triangle,
        ))
    };
    let pixels = resized.as_ref().unwrap_or(source.as_ref());
    let mut canvas = RgbaImage::new(width, height);
    // Negative offsets implement a centered cover crop without a second full
    // cropped allocation. Transparent contain padding is explicit RGBA zeros.
    let x = (i64::from(width) - i64::from(fw)) / 2;
    let y = (i64::from(height) - i64::from(fh)) / 2;
    imageops::overlay(&mut canvas, pixels, x, y);
    let mut output = BoundedBytes {
        bytes: Vec::new(),
        max_bytes,
    };
    image::codecs::png::PngEncoder::new(&mut output)
        .write_image(canvas.as_raw(), width, height, ExtendedColorType::Rgba8)
        .map_err(|_| {
            reject(
                "OUTPUT_SIZE",
                "normalized PNG exceeds output budget or cannot be encoded",
            )
        })?;
    let sha256 = sha256(&output.bytes);
    Ok(Normalized {
        bytes: output.bytes,
        sha256,
        width,
        height,
    })
}
struct BoundedBytes {
    bytes: Vec<u8>,
    max_bytes: usize,
}
impl Write for BoundedBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.bytes.len().saturating_add(bytes.len()) > self.max_bytes {
            return Err(io::Error::other("image output byte limit"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source(fit: ImageFit) -> ImageValue {
        let pixels = [
            255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 255, 255, 255, 0, 255,
        ];
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&pixels, 4, 1, ExtendedColorType::Rgba8)
            .unwrap();
        ImageValue::from_bytes(bytes, "owned".into(), None, fit).unwrap()
    }
    #[test]
    fn contain_preserves_known_pixels_and_transparent_padding_without_upscaling() {
        let out = normalize(&source(ImageFit::Contain), (914400, 914400), 4096).unwrap();
        let pixels = image::load_from_memory(&out.bytes).unwrap().into_rgba8();
        assert_eq!((out.width, out.height), (4, 4));
        assert_eq!(pixels.get_pixel(0, 0).0, [0, 0, 0, 0]);
        assert_eq!(pixels.get_pixel(0, 1).0, [255, 0, 0, 255]);
        assert_eq!(pixels.get_pixel(1, 1).0, [0, 255, 0, 128]);
        assert_eq!(pixels.get_pixel(3, 1).0, [255, 255, 0, 255]);
        assert_eq!(out.sha256, sha256(&out.bytes));
    }
    #[test]
    fn cover_keeps_the_center_and_preserves_alpha() {
        let out = normalize(&source(ImageFit::Cover), (2, 1), 4096).unwrap();
        let pixels = image::load_from_memory(&out.bytes).unwrap().into_rgba8();
        assert_eq!(pixels.dimensions(), (2, 1));
        assert_eq!(pixels.get_pixel(0, 0).0, [0, 255, 0, 128]);
        assert_eq!(pixels.get_pixel(1, 0).0, [0, 0, 255, 255]);
    }
    #[test]
    fn canvas_and_encoded_output_have_independent_bounds() {
        let v = source(ImageFit::Contain);
        let (w, h) = canvas(&v, (1, 8192)).unwrap();
        assert!(w <= 8192 && h <= 8192 && u64::from(w) * u64::from(h) <= MAX_IMAGE_PIXELS);
        assert!(normalize(&v, (1, 1), 16).is_err());
        assert!(canvas(&v, (0, 1)).is_err());
        assert!(canvas(&v, (1, 100_000_000)).is_err());
    }
}
