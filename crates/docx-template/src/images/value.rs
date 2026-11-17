//! Immutable binary values. Header inventory precedes aggregate pixel decoding.
use crate::{Error, sha256, xml};
use base64::{Engine, display::Base64Display, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeStruct};
use std::{
    fmt,
    io::Cursor,
    sync::{Arc, OnceLock},
};

pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_IMAGE_SIDE: u32 = 8192;
pub const MAX_IMAGE_PIXELS: u64 = 16_000_000;
pub const MAX_REQUEST_IMAGE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_REQUEST_IMAGE_PIXELS: u64 = 32_000_000;
pub const MAX_IMAGE_VALUES: usize = 256;
pub const MAX_EXTENT_EMU: u64 = 100_000_000;
const MAX_CODEC_ALLOC: u64 = 128 * 1024 * 1024;
const MAX_PNG_CHUNKS: usize = 16_384;
const MAX_EXIF_BYTES: usize = 65_536;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFit {
    #[default]
    Contain,
    Cover,
}
#[derive(Clone)]
pub struct ImageValue(Arc<Input>);
struct Input {
    bytes: Arc<[u8]>,
    decode_bytes: Arc<[u8]>,
    format: ImageFormat,
    width: u32,
    height: u32,
    decoded_bytes: u64,
    license_note: String,
    extent: Option<(u64, u64)>,
    fit: ImageFit,
    sha256: String,
    digest: String,
    decoded: OnceLock<Result<Arc<RgbaImage>, &'static str>>,
}
impl fmt::Debug for ImageValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageValue")
            .field("sha256", &self.0.sha256)
            .field("bytes", &self.0.bytes.len())
            .field("pixels", &(self.0.width, self.0.height))
            .field("extent", &self.0.extent)
            .field("fit", &self.0.fit)
            .finish_non_exhaustive()
    }
}
impl PartialEq for ImageValue {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
            || (self.0.bytes == other.0.bytes
                && self.0.license_note == other.0.license_note
                && self.0.extent == other.0.extent
                && self.0.fit == other.0.fit)
    }
}
impl ImageValue {
    /// Construct without decoding pixels. fill_template_values first inventories
    /// the whole request, including defaults and all nested rows, before decode.
    pub fn from_bytes(
        bytes: Vec<u8>,
        license_note: String,
        extent: Option<(u64, u64)>,
        fit: ImageFit,
    ) -> Result<Self, Error> {
        if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
            return Err(fail("image exceeds encoded byte limit"));
        }
        if license_note.trim().is_empty() || license_note.len() > 2048 {
            return Err(fail(
                "image license_note is required and limited to 2048 bytes",
            ));
        }
        xml::validate_value(&license_note)?;
        if let Some((w, h)) = extent {
            validate_extent(w, h)?;
        }
        let bytes: Arc<[u8]> = Arc::from(bytes);
        let (format, decode_bytes) = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            (ImageFormat::Png, png_pixels_only(&bytes)?)
        } else if bytes.starts_with(b"\xff\xd8") && bytes.ends_with(b"\xff\xd9") {
            jpeg_framing(&bytes)?;
            (ImageFormat::Jpeg, Arc::clone(&bytes))
        } else {
            return Err(fail("image must be a complete static PNG or JPEG"));
        };
        let decoder = reader(&decode_bytes, format)
            .into_decoder()
            .map_err(|_| fail("image header is invalid or exceeds decoder limits"))?;
        let (width, height) = decoder.dimensions();
        let decoded_bytes = decoder.total_bytes();
        drop(decoder);
        if width == 0
            || height == 0
            || width > MAX_IMAGE_SIDE
            || height > MAX_IMAGE_SIDE
            || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
            || decoded_bytes > MAX_CODEC_ALLOC
        {
            return Err(fail(
                "image dimensions, pixels or decoded length exceed limit",
            ));
        }
        let sha256 = sha256(&bytes);
        let digest = crate::sha256(
            &serde_json::to_vec(&("lomcp-image/v1", &sha256, &license_note, extent, fit))
                .map_err(|_| Error::Invariant("image digest serialization".into()))?,
        );
        Ok(Self(Arc::new(Input {
            bytes,
            decode_bytes,
            format,
            width,
            height,
            decoded_bytes,
            license_note,
            extent,
            fit,
            sha256,
            digest,
            decoded: OnceLock::new(),
        })))
    }
    pub fn source_sha256(&self) -> &str {
        &self.0.sha256
    }
    pub fn license_note(&self) -> &str {
        &self.0.license_note
    }
    pub fn extent(&self) -> Option<(u64, u64)> {
        self.0.extent
    }
    pub fn fit(&self) -> ImageFit {
        self.0.fit
    }
    pub fn dimensions(&self) -> (u32, u32) {
        (self.0.width, self.0.height)
    }
    pub fn source_format(&self) -> &'static str {
        match self.0.format {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpeg",
            _ => unreachable!("constructor limits formats"),
        }
    }
    pub(crate) fn bytes_len(&self) -> usize {
        self.0.bytes.len()
    }
    pub(crate) fn pixel_count(&self) -> u64 {
        u64::from(self.0.width) * u64::from(self.0.height)
    }
    pub(crate) fn decoded_bytes(&self) -> u64 {
        self.0.decoded_bytes
    }
    pub(crate) fn digest(&self) -> String {
        self.0.digest.clone()
    }
    pub fn verify_pixels(&self) -> Result<(u32, u32), Error> {
        self.rgba().map(|v| v.dimensions())
    }
    pub(crate) fn rgba(&self) -> Result<Arc<RgbaImage>, Error> {
        self.0
            .decoded
            .get_or_init(|| {
                let mut decoder = reader(&self.0.decode_bytes, self.0.format)
                    .into_decoder()
                    .map_err(|_| "invalid image decoder")?;
                let orientation = decoder
                    .orientation()
                    .map_err(|_| "invalid image orientation metadata")?;
                let mut decoded = DynamicImage::from_decoder(decoder)
                    .map_err(|_| "image pixel stream is invalid or exceeds limits")?;
                decoded.apply_orientation(orientation);
                Ok(Arc::new(decoded.into_rgba8()))
            })
            .as_ref()
            .map(Arc::clone)
            .map_err(|message| fail(message))
    }
}
pub(crate) fn validate_extent(w: u64, h: u64) -> Result<(), Error> {
    if w == 0
        || h == 0
        || w > MAX_EXTENT_EMU
        || h > MAX_EXTENT_EMU
        || w > h.saturating_mul(u64::from(MAX_IMAGE_SIDE))
        || h > w.saturating_mul(u64::from(MAX_IMAGE_SIDE))
    {
        Err(fail(
            "image extent must be positive bounded EMU dimensions with representable aspect ratio",
        ))
    } else {
        Ok(())
    }
}
fn fail(message: &str) -> Error {
    Error::Value(message.into())
}
fn reader(bytes: &[u8], format: ImageFormat) -> ImageReader<Cursor<&[u8]>> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits.max_alloc = Some(MAX_CODEC_ALLOC);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    reader
}
/// Validate every chunk CRC and complete framing, reject animation, and remove
/// ancillary metadata before codec parsing (compressed text/ICC must not inflate
/// during header inventory). Retain transparency and bounded EXIF orientation.
fn png_pixels_only(bytes: &Arc<[u8]>) -> Result<Arc<[u8]>, Error> {
    let mut cursor = 8usize;
    let mut output = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunks = 0;
    let mut ihdr = false;
    let mut ended = false;
    let mut exif = false;
    while cursor < bytes.len() {
        chunks += 1;
        if chunks > MAX_PNG_CHUNKS || bytes.len() - cursor < 12 {
            return Err(fail("PNG chunk framing exceeds limit or is truncated"));
        }
        let length = u32::from_be_bytes(
            bytes[cursor..cursor + 4]
                .try_into()
                .map_err(|_| fail("PNG chunk length"))?,
        ) as usize;
        let end = cursor
            .checked_add(length)
            .and_then(|n| n.checked_add(12))
            .filter(|n| *n <= bytes.len())
            .ok_or_else(|| fail("PNG chunk is truncated"))?;
        let name = &bytes[cursor + 4..cursor + 8];
        if !name.iter().all(u8::is_ascii_alphabetic) || !name[2].is_ascii_uppercase() {
            return Err(fail("invalid PNG chunk type"));
        }
        let expected = u32::from_be_bytes(
            bytes[end - 4..end]
                .try_into()
                .map_err(|_| fail("PNG chunk CRC"))?,
        );
        if crc32fast::hash(&bytes[cursor + 4..end - 4]) != expected {
            return Err(fail("PNG chunk CRC mismatch"));
        }
        if chunks == 1 && (name != b"IHDR" || length != 13) {
            return Err(fail("PNG requires an initial IHDR"));
        }
        if name == b"IHDR" {
            if ihdr {
                return Err(fail("duplicate PNG IHDR"));
            }
            ihdr = true;
        }
        if matches!(name, b"acTL" | b"fcTL" | b"fdAT") {
            return Err(fail("animated PNG is unsupported"));
        }
        if name == b"eXIf" {
            if exif || length > MAX_EXIF_BYTES {
                return Err(fail("PNG EXIF metadata exceeds limit or is duplicated"));
            }
            exif = true;
        }
        if name[0].is_ascii_uppercase() || matches!(name, b"tRNS" | b"eXIf") {
            output.extend_from_slice(&bytes[cursor..end]);
        }
        cursor = end;
        if name == b"IEND" {
            if length != 0 || cursor != bytes.len() {
                return Err(fail("PNG has an invalid end or trailing content"));
            }
            ended = true;
            break;
        }
    }
    if !ended {
        return Err(fail("PNG is missing its end chunk"));
    }
    if output.as_slice() == bytes.as_ref() {
        Ok(Arc::clone(bytes))
    } else {
        Ok(Arc::from(output))
    }
}
impl<'de> Deserialize<'de> for ImageValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            data_base64: String,
            license_note: String,
            #[serde(default, deserialize_with = "optional_dimension")]
            width_emu: Option<u64>,
            #[serde(default, deserialize_with = "optional_dimension")]
            height_emu: Option<u64>,
            #[serde(default)]
            fit: ImageFit,
        }
        let wire = Wire::deserialize(deserializer)?;
        if wire.data_base64.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 {
            return Err(serde::de::Error::custom(
                "image base64 exceeds encoded byte limit",
            ));
        }
        let data = STANDARD.decode(&wire.data_base64).map_err(|_| {
            serde::de::Error::custom("image base64 must be canonical standard encoding")
        })?;
        let extent = match (wire.width_emu, wire.height_emu) {
            (None, None) => None,
            (Some(w), Some(h)) => Some((w, h)),
            _ => {
                return Err(serde::de::Error::custom(
                    "image width_emu and height_emu must be supplied together",
                ));
            }
        };
        Self::from_bytes(data, wire.license_note, extent, wire.fit)
            .map_err(serde::de::Error::custom)
    }
}
impl Serialize for ImageValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        struct Encoded<'a>(&'a [u8]);
        impl Serialize for Encoded<'_> {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(&Base64Display::new(self.0, &STANDARD))
            }
        }
        let mut out = serializer
            .serialize_struct("ImageValue", if self.0.extent.is_some() { 5 } else { 3 })?;
        out.serialize_field("data_base64", &Encoded(&self.0.bytes))?;
        out.serialize_field("license_note", &self.0.license_note)?;
        if let Some((w, h)) = self.0.extent {
            out.serialize_field("width_emu", &w)?;
            out.serialize_field("height_emu", &h)?;
        }
        out.serialize_field("fit", &self.0.fit)?;
        out.end()
    }
}
fn optional_dimension<'de, D: Deserializer<'de>>(decoder: D) -> Result<Option<u64>, D::Error> {
    u64::deserialize(decoder).map(Some)
}

/// Check one complete marker-framed JPEG, not just a trailing EOI byte pair.
/// Entropy stuffing/restart markers and multiple progressive scans are retained;
/// the codec remains responsible for decoding and validating actual pixels.
fn jpeg_framing(bytes: &[u8]) -> Result<(), Error> {
    let mut cursor = 2;
    let mut markers = 0;
    while cursor < bytes.len() {
        markers += 1;
        if markers > 16_384 || bytes[cursor] != 0xff {
            return Err(fail("invalid or excessive JPEG markers"));
        }
        while bytes.get(cursor) == Some(&0xff) {
            cursor += 1;
        }
        let marker = *bytes
            .get(cursor)
            .ok_or_else(|| fail("truncated JPEG marker"))?;
        cursor += 1;
        match marker {
            0xd9 => {
                return if cursor == bytes.len() {
                    Ok(())
                } else {
                    Err(fail("JPEG has trailing data or multiple images"))
                };
            }
            0x01 => continue,
            0x00 | 0xd8 | 0xd0..=0xd7 => return Err(fail("invalid JPEG marker outside scan")),
            _ => (),
        }
        let length = bytes
            .get(cursor..cursor + 2)
            .ok_or_else(|| fail("truncated JPEG segment"))?;
        let length = u16::from_be_bytes([length[0], length[1]]) as usize;
        if length < 2 || cursor + length > bytes.len() {
            return Err(fail("invalid JPEG segment length"));
        }
        cursor += length;
        if marker == 0xda {
            loop {
                let byte = *bytes
                    .get(cursor)
                    .ok_or_else(|| fail("JPEG scan is missing its end"))?;
                if byte != 0xff {
                    cursor += 1;
                    continue;
                }
                let start = cursor;
                while bytes.get(cursor) == Some(&0xff) {
                    cursor += 1;
                }
                let byte = *bytes
                    .get(cursor)
                    .ok_or_else(|| fail("truncated JPEG entropy marker"))?;
                if byte == 0x00 || (0xd0..=0xd7).contains(&byte) {
                    cursor += 1;
                    continue;
                }
                cursor = start;
                break;
            }
        }
    }
    Err(fail("JPEG is missing its end marker"))
}
